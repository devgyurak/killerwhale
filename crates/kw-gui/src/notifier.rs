//! Hands notifications to the system, which plays its sound for them. gpui can show some, too, but only without a sound.

#![cfg_attr(target_os = "macos", allow(unsafe_code, reason = "UserNotifications of macOS"))]

use std::rc::Rc;

use gpui::App;

use crate::household;
use crate::news::Herald;

/// More clicks than anybody makes before the first is answered.
const CLICKS: usize = 16;

/// Tells the system from now on, and follows clicks on what it shows. macOS tells only one listener about clicks, and
/// `gpui_component::init` sets that of gpui, so this has to come after it.
pub(crate) fn install(cx: &mut App) {
    let (clicked, clicks) = async_channel::bounded::<String>(CLICKS);
    let Some(poster) = system::Poster::new(clicked) else { return };
    cx.set_global(Herald(Rc::new(move |notice, _| poster.post(notice))));
    // Ends with the poster, which has the other end.
    cx.spawn(async move |cx| {
        while let Ok(tag) = clicks.recv().await {
            cx.update(|cx| household::answer_notification(&tag, cx));
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
mod system {
    use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
    use std::time::Duration;

    use block2::{DynBlock, RcBlock};
    use gpui::{SharedString, SystemNotification};
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{Bool, ProtocolObject};
    use objc2::{AnyThread, DefinedClass, define_class, msg_send};
    use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions,
        UNNotificationRequest, UNNotificationResponse, UNNotificationSound, UNUserNotificationCenter,
        UNUserNotificationCenterDelegate,
    };

    use crate::news::Notice;
    use crate::notices::{Permission, look};

    /// Only a service that does not answer lets so many wait.
    const WAITING: usize = 256;

    const LONGEST_SHOW: Duration = Duration::from_secs(5);

    enum Word {
        Notice(Notice),
        /// The user has said whether we may show notifications.
        Answered,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Deed {
        Ask,
        Show(SystemNotification),
        Remove(SharedString),
    }

    /// Whether we may show notifications. macOS drops what comes before the user has said so, and that waits here. It
    /// answers at once when they have said so earlier.
    enum Permit {
        Unasked,
        Asking(Vec<SystemNotification>),
        Settled,
    }

    impl Permit {
        /// The user can put the question away and say so in the settings of the system later, so `look` asks for that.
        fn follow(&mut self, word: Word, look: impl Fn() -> Permission) -> Vec<Deed> {
            match (word, &mut *self) {
                (Word::Notice(Notice::Show(notification)), Self::Unasked) => {
                    *self = Self::Asking(vec![notification]);
                    vec![Deed::Ask]
                }
                (Word::Notice(Notice::Show(notification)), Self::Asking(held)) => {
                    held.retain(|other| other.tag != notification.tag);
                    held.push(notification);
                    if matches!(look(), Permission::Allowed | Permission::Refused) { self.settle() } else { Vec::new() }
                }
                (Word::Notice(Notice::Show(notification)), Self::Settled) => vec![Deed::Show(notification)],
                (Word::Notice(Notice::TakeBack(tag)), permit) => {
                    if let Self::Asking(held) = permit {
                        held.retain(|notification| notification.tag != tag);
                    }
                    vec![Deed::Remove(tag)]
                }
                (Word::Answered, permit) => permit.settle(),
            }
        }

        /// Shows what has waited.
        fn settle(&mut self) -> Vec<Deed> {
            match std::mem::replace(self, Self::Settled) {
                Self::Asking(held) => held.into_iter().map(Deed::Show).collect(),
                Self::Unasked | Self::Settled => Vec::new(),
            }
        }
    }

    define_class!(
        // SAFETY: `NSObject` has no requirements for subclasses, and `Listener` does not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[ivars = async_channel::Sender<String>]
        struct Listener;

        // SAFETY: `NSObject` has all that this protocol wants.
        unsafe impl NSObjectProtocol for Listener {}

        // SAFETY: both methods have the arguments that the protocol gives them.
        unsafe impl UNUserNotificationCenterDelegate for Listener {
            /// Only for clicks: ours have no buttons, and nobody asked to hear when one is put away.
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn clicked(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                done: &DynBlock<dyn Fn()>,
            ) {
                let tag = response.notification().request().identifier().to_string();
                // It has room for several clicks, and after the end of the application nobody follows one.
                let _ = self.ivars().try_send(tag);
                done.call(());
            }

            /// macOS asks while the application is in front, which it also is after its window was closed.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                show: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                show.call((in_front(),));
            }
        }
    );

    /// The same as when another application is in front.
    fn in_front() -> UNNotificationPresentationOptions {
        UNNotificationPresentationOptions::Banner
            | UNNotificationPresentationOptions::List
            | UNNotificationPresentationOptions::Sound
    }

    impl Listener {
        fn new(clicked: async_channel::Sender<String>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(clicked);
            // SAFETY: `init` of `NSObject` takes nothing and returns the object.
            unsafe { msg_send![super(this), init] }
        }
    }

    pub(super) struct Poster {
        words: SyncSender<Word>,
        /// The center does not keep it.
        _listener: Retained<Listener>,
    }

    impl Poster {
        /// None where macOS has no notifications for us.
        pub(super) fn new(clicked: async_channel::Sender<String>) -> Option<Self> {
            // The framework ends a process that is not in an application.
            NSBundle::mainBundle().bundleIdentifier()?;
            let (words, pending) = sync_channel(WAITING);
            let answered = words.clone();
            // One thread for all, so that nothing is taken back before it is shown. It ends with the application.
            let worker =
                std::thread::Builder::new().name("notifications".into()).spawn(move || work(&pending, &answered));
            if let Err(error) = worker {
                log::error!("cannot start the thread for notifications: {error}");
                return None;
            }
            let listener = Listener::new(clicked);
            autoreleasepool(|_| {
                UNUserNotificationCenter::currentNotificationCenter()
                    .setDelegate(Some(ProtocolObject::from_ref(&*listener)));
            });
            Some(Self { words, _listener: listener })
        }

        /// Does not wait for the system, which can take long.
        pub(super) fn post(&self, notice: Notice) {
            if self.words.try_send(Word::Notice(notice)).is_err() {
                log::warn!("a notification is left out, because the system takes none");
            }
        }
    }

    fn work(pending: &Receiver<Word>, answered: &SyncSender<Word>) {
        let center = autoreleasepool(|_| UNUserNotificationCenter::currentNotificationCenter());
        let mut permit = Permit::Unasked;
        for word in pending {
            for deed in permit.follow(word, look) {
                autoreleasepool(|_| match deed {
                    Deed::Ask => ask(&center, answered.clone()),
                    Deed::Show(notification) => show(&center, &notification),
                    Deed::Remove(tag) => remove(&center, &tag),
                });
            }
        }
    }

    fn remove(center: &UNUserNotificationCenter, tag: &str) {
        let tags = NSArray::from_retained_slice(&[NSString::from_str(tag)]);
        center.removePendingNotificationRequestsWithIdentifiers(&tags);
        center.removeDeliveredNotificationsWithIdentifiers(&tags);
    }

    /// macOS asks the user only the first time, and answers at once after that.
    fn ask(center: &UNUserNotificationCenter, answered: SyncSender<Word>) {
        let answered = RcBlock::new(move |_: Bool, error: *mut NSError| {
            warn("may not show notifications", error);
            // Must not get lost, or nothing is ever shown. The worker always takes what comes, so this hardly waits. At the
            // end of the application nobody needs it.
            let _ = answered.send(Word::Answered);
        });
        let wish = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
        center.requestAuthorizationWithOptions_completionHandler(wish, &answered);
    }

    fn show(center: &UNUserNotificationCenter, notification: &SystemNotification) {
        // Without a trigger it is shown at once. One with the same tag is replaced.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&notification.tag),
            &content(notification),
            None,
        );
        let (tell, told) = channel();
        let shown = RcBlock::new(move |error: *mut NSError| {
            warn("cannot show a notification", error);
            // Nobody waits for it any more.
            let _ = tell.send(());
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&shown));
        // What is taken back before that would be shown after all. A service that does not answer must not stop the rest.
        let _ = told.recv_timeout(LONGEST_SHOW);
    }

    fn content(notification: &SystemNotification) -> Retained<UNMutableNotificationContent> {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notification.title));
        content.setBody(&NSString::from_str(&notification.body));
        // macOS is silent without this, whatever the user has switched on.
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        content
    }

    fn warn(what: &str, error: *mut NSError) {
        // SAFETY: the framework hands over null or an error that lives as long as this call.
        if let Some(error) = unsafe { error.as_ref() } {
            log::warn!("{what}: {}", error.localizedDescription());
        }
    }

    #[cfg(test)]
    mod tests {
        use rstest::rstest;

        use super::*;

        fn news(tag: &'static str, title: &'static str) -> SystemNotification {
            SystemNotification { tag: tag.into(), title: title.into(), body: "web / main".into(), actions: Vec::new() }
        }

        fn told(permit: &mut Permit, words: impl IntoIterator<Item = Word>) -> Vec<Deed> {
            words.into_iter().flat_map(|word| permit.follow(word, || Permission::NotAsked)).collect()
        }

        fn tell(tag: &'static str, title: &'static str) -> Word {
            Word::Notice(Notice::Show(news(tag, title)))
        }

        #[test]
        fn given_first_news_when_macos_has_not_answered_then_it_is_asked_once_and_nothing_is_shown() {
            // Given
            let mut permit = Permit::Unasked;

            // When
            let deeds = told(&mut permit, [tell("ag_1", "asks"), tell("ag_2", "asks")]);

            // Then
            assert_eq!(deeds, [Deed::Ask]);
        }

        #[test]
        fn given_news_that_wait_for_the_answer_when_it_comes_then_only_what_still_matters_is_shown() {
            // Given
            let mut permit = Permit::Unasked;
            told(&mut permit, [tell("ag_1", "asks"), tell("ag_2", "asks"), tell("ag_1", "is done")]);

            // When
            let deeds = told(&mut permit, [Word::Notice(Notice::TakeBack("ag_2".into())), Word::Answered]);

            // Then
            assert_eq!(deeds, [Deed::Remove("ag_2".into()), Deed::Show(news("ag_1", "is done"))]);
        }

        #[rstest]
        #[case::allowed(Permission::Allowed)]
        #[case::refused(Permission::Refused)]
        fn given_question_that_was_put_away_when_the_settings_answer_it_then_nothing_is_held_any_more(
            #[case] permission: Permission,
        ) {
            // Given
            let mut permit = Permit::Unasked;
            told(&mut permit, [tell("ag_1", "asks")]);

            // When
            let deeds = permit.follow(tell("ag_2", "asks"), || permission);

            // Then
            assert_eq!(deeds, [Deed::Show(news("ag_1", "asks")), Deed::Show(news("ag_2", "asks"))]);
        }

        #[rstest]
        #[case::still_open(Permission::NotAsked)]
        #[case::nobody_knows(Permission::Unknown)]
        fn given_open_question_when_more_news_come_then_they_are_held(#[case] permission: Permission) {
            // Given
            let mut permit = Permit::Unasked;
            told(&mut permit, [tell("ag_1", "asks")]);

            // When
            let deeds = permit.follow(tell("ag_2", "asks"), || permission);

            // Then
            assert_eq!(deeds, []);
        }

        #[test]
        fn given_answer_when_more_news_come_then_they_are_shown_at_once() {
            // Given
            let mut permit = Permit::Unasked;
            told(&mut permit, [tell("ag_1", "asks"), Word::Answered]);

            // When
            let deeds = told(&mut permit, [tell("ag_2", "asks")]);

            // Then
            assert_eq!(deeds, [Deed::Show(news("ag_2", "asks"))]);
        }

        #[test]
        fn given_news_when_making_a_notification_for_macos_then_it_has_the_sound_of_the_system() {
            // Given
            let news = news("ag_1", "Claude Code is done");

            // When
            let content = content(&news);

            // Then
            assert_eq!(content.sound(), Some(UNNotificationSound::defaultSound()));
            assert_eq!(content.title().to_string(), "Claude Code is done");
            assert_eq!(content.body().to_string(), "web / main");
        }

        #[test]
        fn given_application_in_front_when_macos_asks_how_to_show_a_notification_then_it_also_sounds() {
            // Given
            let sound = UNNotificationPresentationOptions::Sound;

            // When
            let options = in_front();

            // Then
            assert!(options.contains(sound), "{options:?}");
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use gpui::SystemNotification;
    use notify_rust::Notification;

    use crate::news::Notice;

    /// A click on the notification itself.
    const CLICK: &str = "default";

    pub(super) struct Poster {
        clicked: async_channel::Sender<String>,
    }

    impl Poster {
        #[expect(clippy::unnecessary_wraps, reason = "macOS has no notifications for some")]
        pub(super) fn new(clicked: async_channel::Sender<String>) -> Option<Self> {
            Some(Self { clicked })
        }

        pub(super) fn post(&self, notice: Notice) {
            // Only whoever waits for a click could take one back. Those that are over go away by themselves.
            let Notice::Show(news) = notice else { return };
            let (clicked, notification) = (self.clicked.clone(), notification(&news));
            // Waits until the notification is gone.
            let waiter = std::thread::Builder::new().name("notification".into()).spawn(move || {
                match notification.show() {
                    Ok(shown) => shown.wait_for_action(|action| {
                        if action == CLICK {
                            // It has room for several clicks, and after the end of the application nobody follows one.
                            let _ = clicked.try_send(news.tag.to_string());
                        }
                    }),
                    Err(error) => log::warn!("cannot show a notification: {error}"),
                }
            });
            if let Err(error) = waiter {
                log::warn!("cannot start the thread for a notification: {error}");
            }
        }
    }

    fn notification(news: &SystemNotification) -> Notification {
        Notification::new()
            .appname("killerwhale")
            .summary(&news.title)
            .body(&news.body)
            .action(CLICK, CLICK)
            // From the names that all sound themes share. Many desktops are silent without one.
            .sound_name("message-new-instant")
            .finalize()
    }

    #[cfg(test)]
    mod tests {
        use notify_rust::Hint;

        use super::*;

        #[test]
        fn given_news_when_making_a_notification_for_linux_then_it_names_a_sound() {
            // Given
            let (title, body) = ("Claude Code is done".into(), "web / main".into());
            let news = SystemNotification { tag: "ag_1".into(), title, body, actions: Vec::new() };

            // When
            let notification = notification(&news);

            // Then
            assert!(notification.hints.contains(&Hint::SoundName("message-new-instant".to_owned())));
            assert_eq!(notification.summary, "Claude Code is done");
            assert_eq!(notification.body, "web / main");
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod system {
    use crate::news::Notice;

    pub(super) struct Poster;

    impl Poster {
        pub(super) fn new(_clicked: async_channel::Sender<String>) -> Option<Self> {
            None
        }

        pub(super) fn post(&self, _notice: Notice) {}
    }
}
