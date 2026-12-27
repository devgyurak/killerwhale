//! Whether somebody can see the screen: it may be locked, or show its saver.

use std::collections::BTreeSet;

use gpui::{App, Entity};
use kw_core::absence::Sign;

use crate::store::{Store, now};

/// One of these is enough. Both are told by themselves, and in any order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "only Linux has a session that knows by itself"))]
enum Cover {
    Lock,
    Saver,
    Session,
}

type News = (Cover, bool);

/// More than that nobody locks and unlocks before the first is heard.
const MOST_NEWS: usize = 64;

#[derive(Default)]
struct Covers(BTreeSet<Cover>);

impl Covers {
    fn note(&mut self, (cover, is_there): News) -> Option<Sign> {
        let was_covered = !self.0.is_empty();
        if is_there {
            self.0.insert(cover)
        } else {
            self.0.remove(&cover)
        };
        match (was_covered, !self.0.is_empty()) {
            (false, true) => Some(Sign::Locked),
            (true, false) => Some(Sign::Unlocked),
            _ => None,
        }
    }
}

/// Listens to the system from now on. Where it tells nothing, ten minutes without input count.
pub fn follow(store: Entity<Store>, cx: &mut App) {
    let (tell, heard) = async_channel::bounded(MOST_NEWS);
    system::listen(tell, cx);
    cx.spawn(async move |cx| {
        let mut covers = Covers::default();
        while let Ok(news) = heard.recv().await {
            if let Some(sign) = covers.note(news) {
                store.update(cx, |store, cx| store.note(sign, now(), cx));
            }
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code, reason = "Foundation")]
mod system {
    use async_channel::Sender;
    use gpui::{App, Global};
    use objc2::rc::Retained;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_foundation::{
        NSDistributedNotificationCenter, NSNotification, NSNotificationSuspensionBehavior, NSObject, NSString,
    };

    use super::{Cover, News};

    /// macOS tells every application about these. They are written down nowhere, but have been the same for many years.
    const NEWS: [(&str, News); 4] = [
        ("com.apple.screenIsLocked", (Cover::Lock, true)),
        ("com.apple.screenIsUnlocked", (Cover::Lock, false)),
        ("com.apple.screensaver.didstart", (Cover::Saver, true)),
        ("com.apple.screensaver.didstop", (Cover::Saver, false)),
    ];

    define_class!(
        // SAFETY: `NSObject` has no requirements for subclasses, and `Listener` does not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Sender<News>]
        struct Listener;

        impl Listener {
            #[unsafe(method(hear:))]
            fn hear(&self, notification: &NSNotification) {
                let name = notification.name().to_string();
                if let Some((_, news)) = NEWS.iter().find(|(known, _)| *known == name) {
                    // Full only when the application hangs, and gone when it ends.
                    let _ = self.ivars().try_send(*news);
                }
            }
        }
    );

    /// It listens as long as the application is there.
    struct Listening(#[expect(dead_code, reason = "kept, because the center does not do so")] Retained<Listener>);

    impl Global for Listening {}

    pub(super) fn listen(tell: Sender<News>, cx: &mut App) {
        let Some(thread) = MainThreadMarker::new() else { return };
        let this = Listener::alloc(thread).set_ivars(tell);
        // SAFETY: `init` of `NSObject` takes nothing and returns the object.
        let listener: Retained<Listener> = unsafe { msg_send![super(this), init] };
        let center = NSDistributedNotificationCenter::defaultCenter();
        for (name, _) in NEWS {
            // An application behind others would otherwise hear of it only when it comes to the front.
            let now = NSNotificationSuspensionBehavior::DeliverImmediately;
            let name = NSString::from_str(name);
            // SAFETY: `hear:` is a method of `Listener` that takes the notification, and `Listening` keeps the object as long
            // as the application is there.
            unsafe {
                center.addObserver_selector_name_object_suspensionBehavior(
                    &listener,
                    sel!(hear:),
                    Some(&name),
                    None,
                    now,
                );
            }
        }
        cx.set_global(Listening(listener));
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::collections::HashMap;

    use async_channel::Sender;
    use gpui::App;
    use serde::Serialize;
    use zbus::blocking::{Connection, MessageIterator};
    use zbus::message::Type;
    use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue};
    use zbus::{MatchRule, Message};

    use super::{Cover, News};

    const LOGIN: &str = "org.freedesktop.login1";
    const SESSION: &str = "org.freedesktop.login1.Session";
    /// For messages of one kind that are rare.
    const MOST_QUEUED: usize = 16;

    /// Each thread ends with its connection, or when nobody listens any more.
    pub(super) fn listen(tell: Sender<News>, _: &mut App) {
        for (name, cover) in [("org.freedesktop.ScreenSaver", Cover::Saver), ("org.gnome.ScreenSaver", Cover::Lock)] {
            let tell = tell.clone();
            // Without a bus the ten minutes count.
            std::thread::spawn(move || drop(hear_saver(name, cover, &tell)));
        }
        std::thread::spawn(move || drop(hear_session(&tell)));
    }

    fn tell_each(
        rule: MatchRule<'_>,
        connection: &Connection,
        tell: &Sender<News>,
        first: impl FnOnce() -> Option<News>,
        read: impl Fn(&Message) -> Option<News>,
    ) -> zbus::Result<()> {
        let news = MessageIterator::for_match_rule(rule, connection, Some(MOST_QUEUED))?;
        // Only now, so that no change is missed in between.
        if let Some(news) = first()
            && tell.send_blocking(news).is_err()
        {
            return Ok(());
        }
        for message in news {
            if let Some(news) = read(&message?)
                && tell.send_blocking(news).is_err()
            {
                break;
            }
        }
        Ok(())
    }

    fn hear_saver(name: &'static str, cover: Cover, tell: &Sender<News>) -> zbus::Result<()> {
        let rule = MatchRule::builder().msg_type(Type::Signal).interface(name)?.member("ActiveChanged")?.build();
        let read = |message: &Message| message.body().deserialize::<bool>().ok().map(|is_there| (cover, is_there));
        tell_each(rule, &Connection::session()?, tell, || None, read)
    }

    fn find_session<B: Serialize + DynamicType>(bus: &Connection, how: &str, of: &B) -> zbus::Result<OwnedObjectPath> {
        let manager = Some("org.freedesktop.login1.Manager");
        bus.call_method(Some(LOGIN), "/org/freedesktop/login1", manager, how, of)?.body().deserialize()
    }

    /// Of the session this runs in, as the system manages it.
    fn hear_session(tell: &Sender<News>) -> zbus::Result<()> {
        let bus = Connection::system()?;
        let by_id = std::env::var("XDG_SESSION_ID").ok().map(|id| find_session(&bus, "GetSession", &(id.as_str(),)));
        let by_process = || find_session(&bus, "GetSessionByPID", &(std::process::id(),));
        let path = by_id.and_then(Result::ok).map_or_else(by_process, Ok)?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(LOGIN)?
            .path(path.clone())?
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .build();
        let read = |message: &Message| {
            let body = message.body();
            let (_, changed, _) = body.deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>().ok()?;
            let hint = changed.get("LockedHint")?;
            bool::try_from(hint).ok().map(|is_locked| (Cover::Session, is_locked))
        };
        // It can be locked already, and then the first news would be that it is no longer.
        let first = || {
            let (properties, what) = (Some("org.freedesktop.DBus.Properties"), (SESSION, "LockedHint"));
            let hint = bus.call_method(Some(LOGIN), &path, properties, "Get", &what).ok()?;
            let hint = hint.body().deserialize::<OwnedValue>().ok()?;
            bool::try_from(&hint).ok().filter(|is_locked| *is_locked).map(|is_locked| (Cover::Session, is_locked))
        };
        tell_each(rule, &bus, tell, first, read)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod system {
    use async_channel::Sender;
    use gpui::App;

    use super::News;

    pub(super) fn listen(_: Sender<News>, _: &mut App) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_saver_and_lock_when_both_come_and_go_then_the_screen_is_covered_from_the_first_to_the_last() {
        // Given
        let mut covers = Covers::default();
        let news = [(Cover::Saver, true), (Cover::Lock, true), (Cover::Saver, false), (Cover::Lock, false)];

        // When
        let signs = news.map(|news| covers.note(news));

        // Then
        assert_eq!(signs, [Some(Sign::Locked), None, None, Some(Sign::Unlocked)]);
    }
}
