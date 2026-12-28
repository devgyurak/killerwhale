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
    use std::collections::HashSet;
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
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

    /// How often the permission is looked up while macOS asks for it.
    const LOOK_AGAIN: Duration = Duration::from_secs(10);

    /// What the worker has not taken yet.
    #[derive(Default)]
    struct Mail {
        /// Only the newest for each tag, so that there are never more than there are agents and questions.
        notices: Vec<Notice>,
        /// macOS has these now.
        arrived: Vec<SharedString>,
        /// The user has said whether we may show notifications.
        is_answered: bool,
    }

    impl Mail {
        fn add(&mut self, notice: Notice) {
            self.notices.retain(|other| tag(other) != tag(&notice));
            self.notices.push(notice);
        }

        fn is_empty(&self) -> bool {
            self.notices.is_empty() && self.arrived.is_empty() && !self.is_answered
        }
    }

    fn tag(notice: &Notice) -> &SharedString {
        match notice {
            Notice::Show(notification) => &notification.tag,
            Notice::TakeBack(tag) => tag,
        }
    }

    /// Nobody who puts something in waits for the worker, and nothing gets lost.
    #[derive(Default)]
    struct Letterbox {
        mail: Mutex<Mail>,
        bell: Condvar,
    }

    impl Letterbox {
        fn put(&self, change: impl FnOnce(&mut Mail)) {
            change(&mut self.mail.lock().unwrap_or_else(PoisonError::into_inner));
            self.bell.notify_one();
        }

        /// Waits until there is something, or for `longest`. Then it is empty.
        fn take(&self, longest: Option<Duration>) -> Mail {
            let mail = self.mail.lock().unwrap_or_else(PoisonError::into_inner);
            let is_waiting = |mail: &mut Mail| mail.is_empty();
            let mut mail = match longest {
                Some(longest) => {
                    let waited = self.bell.wait_timeout_while(mail, longest, is_waiting);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.bell.wait_while(mail, is_waiting).unwrap_or_else(PoisonError::into_inner),
            };
            std::mem::take(&mut mail)
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Deed {
        Ask,
        Show(SystemNotification),
        Remove(SharedString),
    }

    /// Whether we may show notifications. macOS drops what comes before the user has said so, and that waits here. It
    /// answers at once when they have said so earlier.
    #[derive(Default)]
    enum Permit {
        #[default]
        Unasked,
        Asking(Vec<SystemNotification>),
        Settled,
    }

    /// Decides what macOS is told.
    #[derive(Default)]
    struct Clerk {
        permit: Permit,
        /// The tags that nobody has taken back.
        wanted: HashSet<SharedString>,
    }

    impl Clerk {
        fn is_asking(&self) -> bool {
            matches!(self.permit, Permit::Asking(_))
        }

        /// `look` finds out whether the user has put the question away and said so in the settings of the system.
        fn work(&mut self, mail: Mail, look: impl Fn() -> Permission) -> Vec<Deed> {
            let mut deeds = Vec::new();
            for notice in mail.notices {
                match notice {
                    Notice::Show(notification) => deeds.extend(self.show(notification)),
                    Notice::TakeBack(tag) => {
                        self.wanted.remove(&tag);
                        if let Permit::Asking(held) = &mut self.permit {
                            held.retain(|notification| notification.tag != tag);
                        }
                        deeds.push(Deed::Remove(tag));
                    }
                }
            }
            // It was taken back while macOS was about to show it, which does not find it then.
            deeds.extend(mail.arrived.into_iter().filter(|tag| !self.wanted.contains(tag)).map(Deed::Remove));
            // After the news, because what waits can have been taken back in the same mail.
            if self.is_asking() && (mail.is_answered || matches!(look(), Permission::Allowed | Permission::Refused)) {
                deeds.extend(self.settle());
            }
            deeds
        }

        fn show(&mut self, notification: SystemNotification) -> Option<Deed> {
            self.wanted.insert(notification.tag.clone());
            match &mut self.permit {
                Permit::Unasked => {
                    self.permit = Permit::Asking(vec![notification]);
                    Some(Deed::Ask)
                }
                Permit::Asking(held) => {
                    held.retain(|other| other.tag != notification.tag);
                    held.push(notification);
                    None
                }
                Permit::Settled => Some(Deed::Show(notification)),
            }
        }

        /// Shows what has waited.
        fn settle(&mut self) -> Vec<Deed> {
            match std::mem::replace(&mut self.permit, Permit::Settled) {
                Permit::Asking(held) => held.into_iter().map(Deed::Show).collect(),
                Permit::Unasked | Permit::Settled => Vec::new(),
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
        letterbox: Arc<Letterbox>,
        /// The center does not keep it.
        _listener: Retained<Listener>,
    }

    impl Poster {
        /// None where macOS has no notifications for us.
        pub(super) fn new(clicked: async_channel::Sender<String>) -> Option<Self> {
            // The framework ends a process that is not in an application.
            NSBundle::mainBundle().bundleIdentifier()?;
            let letterbox = Arc::new(Letterbox::default());
            let theirs = letterbox.clone();
            // One thread for all, because macOS can take long. It ends with the application.
            let worker = std::thread::Builder::new().name("notifications".into()).spawn(move || work(&theirs));
            if let Err(error) = worker {
                log::error!("cannot start the thread for notifications: {error}");
                return None;
            }
            let listener = Listener::new(clicked);
            autoreleasepool(|_| {
                UNUserNotificationCenter::currentNotificationCenter()
                    .setDelegate(Some(ProtocolObject::from_ref(&*listener)));
            });
            Some(Self { letterbox, _listener: listener })
        }

        /// Does not wait for the system.
        pub(super) fn post(&self, notice: Notice) {
            self.letterbox.put(|mail| mail.add(notice));
        }
    }

    fn work(letterbox: &Arc<Letterbox>) -> ! {
        let center = autoreleasepool(|_| UNUserNotificationCenter::currentNotificationCenter());
        let mut clerk = Clerk::default();
        loop {
            let mail = letterbox.take(clerk.is_asking().then_some(LOOK_AGAIN));
            for deed in clerk.work(mail, look) {
                autoreleasepool(|_| match deed {
                    Deed::Ask => ask(&center, letterbox.clone()),
                    Deed::Show(notification) => show(&center, &notification, letterbox.clone()),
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
    fn ask(center: &UNUserNotificationCenter, letterbox: Arc<Letterbox>) {
        let answered = RcBlock::new(move |_: Bool, error: *mut NSError| {
            warn("may not show notifications", error);
            letterbox.put(|mail| mail.is_answered = true);
        });
        let wish = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
        center.requestAuthorizationWithOptions_completionHandler(wish, &answered);
    }

    fn show(center: &UNUserNotificationCenter, notification: &SystemNotification, letterbox: Arc<Letterbox>) {
        // Without a trigger it is shown at once. One with the same tag is replaced.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&notification.tag),
            &content(notification),
            None,
        );
        let tag = notification.tag.clone();
        let shown = RcBlock::new(move |error: *mut NSError| {
            warn("cannot show a notification", error);
            letterbox.put(|mail| mail.arrived.push(tag.clone()));
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&shown));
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

        fn ask(tag: &'static str) -> Notice {
            Notice::Show(news(tag, "asks"))
        }

        fn mail(notices: impl IntoIterator<Item = Notice>) -> Mail {
            let mut mail = Mail::default();
            notices.into_iter().for_each(|notice| mail.add(notice));
            mail
        }

        /// macOS asks the user, and `ag_1` waits for the answer.
        fn asking() -> Clerk {
            let mut clerk = Clerk::default();
            assert_eq!(clerk.work(mail([ask("ag_1")]), || Permission::NotAsked), [Deed::Ask]);
            clerk
        }

        fn settled() -> Clerk {
            Clerk { permit: Permit::Settled, ..Clerk::default() }
        }

        #[rstest]
        #[case::still_open(Permission::NotAsked)]
        #[case::nobody_knows(Permission::Unknown)]
        fn given_open_question_when_more_news_come_then_they_are_held(#[case] permission: Permission) {
            // Given
            let mut clerk = asking();

            // When
            let deeds = clerk.work(mail([ask("ag_2")]), || permission);

            // Then
            assert_eq!(deeds, []);
        }

        #[test]
        fn given_news_that_wait_for_the_answer_when_it_comes_then_only_what_still_matters_is_shown() {
            // Given
            let mut clerk = asking();
            let later = [ask("ag_2"), Notice::Show(news("ag_1", "is done"))];
            clerk.work(mail(later), || Permission::NotAsked);
            let taken_back = clerk.work(mail([Notice::TakeBack("ag_2".into())]), || Permission::NotAsked);

            // When
            let deeds = clerk.work(Mail { is_answered: true, ..Mail::default() }, || Permission::Allowed);

            // Then
            assert_eq!(taken_back, [Deed::Remove("ag_2".into())]);
            assert_eq!(deeds, [Deed::Show(news("ag_1", "is done"))]);
        }

        #[test]
        fn given_news_that_wait_when_they_are_taken_back_together_with_the_answer_then_they_are_not_shown() {
            // Given
            let mut clerk = asking();
            let notices = vec![Notice::TakeBack("ag_1".into()), ask("ag_2")];

            // When
            let deeds = clerk.work(Mail { notices, is_answered: true, ..Mail::default() }, || Permission::Allowed);

            // Then
            assert_eq!(deeds, [Deed::Remove("ag_1".into()), Deed::Show(news("ag_2", "asks"))]);
        }

        #[rstest]
        #[case::allowed(Permission::Allowed)]
        #[case::refused(Permission::Refused)]
        fn given_question_that_was_put_away_when_the_settings_answer_it_then_what_waits_is_shown_without_more_news(
            #[case] permission: Permission,
        ) {
            // Given
            let mut clerk = asking();

            // When
            let deeds = clerk.work(Mail::default(), || permission);

            // Then
            assert_eq!((deeds, clerk.is_asking()), (vec![Deed::Show(news("ag_1", "asks"))], false));
        }

        #[test]
        fn given_answer_when_more_news_come_then_they_are_shown_at_once() {
            // Given
            let mut clerk = settled();

            // When
            let deeds = clerk.work(mail([ask("ag_2")]), || Permission::Allowed);

            // Then
            assert_eq!(deeds, [Deed::Show(news("ag_2", "asks"))]);
        }

        #[test]
        fn given_notification_taken_back_before_macos_had_it_when_it_arrives_then_it_is_removed_again() {
            // Given
            let mut clerk = settled();
            clerk.work(mail([ask("ag_1"), ask("ag_2")]), || Permission::Allowed);
            clerk.work(mail([Notice::TakeBack("ag_1".into())]), || Permission::Allowed);

            // When
            let arrived = vec!["ag_1".into(), "ag_2".into()];
            let deeds = clerk.work(Mail { arrived, ..Mail::default() }, || Permission::Allowed);

            // Then
            assert_eq!(deeds, [Deed::Remove("ag_1".into())]);
        }

        #[test]
        fn given_worker_that_is_busy_when_a_thousand_changes_come_then_the_newest_of_each_agent_is_left() {
            // Given
            let letterbox = Letterbox::default();

            // When
            (0..500).flat_map(|_| [ask("ag_1"), Notice::TakeBack("ag_1".into())]).for_each(|notice| {
                letterbox.put(|mail| mail.add(notice));
            });
            letterbox.put(|mail| mail.add(ask("ag_2")));

            // Then
            assert_eq!(letterbox.take(None).notices, [Notice::TakeBack("ag_1".into()), ask("ag_2")]);
        }

        #[test]
        fn given_empty_letterbox_when_waiting_long_enough_then_there_is_no_mail() {
            // Given
            let letterbox = Letterbox::default();

            // When
            let mail = letterbox.take(Some(Duration::from_millis(1)));

            // Then
            assert!(mail.is_empty());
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
