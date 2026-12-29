//! Whether the system shows what killerwhale has to tell.

#![cfg_attr(target_os = "macos", allow(unsafe_code, reason = "UserNotifications of macOS"))]

use std::sync::Arc;

use gpui::{App, Context, Div, Global, ParentElement, Window};
use kw_core::graph::NodeState;

use crate::link::off_thread;
use crate::shell::Shell;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Permission {
    /// Nobody could be asked, for example because this is not a packaged application.
    #[default]
    Unknown,
    /// The system asks the user when the first notification comes.
    NotAsked,
    Allowed,
    Refused,
    /// Nothing on this desktop shows notifications.
    NoService,
}

type Look = dyn Fn() -> Permission + Send + Sync;

/// Asks the system, without bringing up its question. Blocks. Without one of these, as in tests, nobody is asked.
#[derive(Clone)]
pub struct Permissions(pub Arc<Look>);

impl Global for Permissions {}

pub fn of_system() -> Permissions {
    Permissions(Arc::new(look))
}

/// Where the user can change it.
const SETTINGS: &str = "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=dev.killerwhale";

#[cfg(target_os = "macos")]
pub(crate) fn look() -> Permission {
    use std::ptr::NonNull;
    use std::time::Duration;

    use objc2::rc::autoreleasepool;
    use objc2_foundation::NSBundle;
    use objc2_user_notifications::{UNAuthorizationStatus, UNNotificationSettings, UNUserNotificationCenter};

    // The framework ends a process that is not in an application.
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return Permission::Unknown;
    }
    let (told, answer) = std::sync::mpsc::channel();
    autoreleasepool(|_| {
        let hear = block2::RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: the framework hands over an object that lives as long as this call.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            // Nobody waits for it any more.
            let _ = told.send(status);
        });
        UNUserNotificationCenter::currentNotificationCenter().getNotificationSettingsWithCompletionHandler(&hear);
    });
    match answer.recv_timeout(Duration::from_secs(5)) {
        Ok(UNAuthorizationStatus::NotDetermined) => Permission::NotAsked,
        Ok(UNAuthorizationStatus::Denied) => Permission::Refused,
        Ok(UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional) => Permission::Allowed,
        _ => Permission::Unknown,
    }
}

#[cfg(target_os = "linux")]
fn look() -> Permission {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    // The library waits for as long as the service takes, which may be forever.
    static IS_WAITING: AtomicBool = AtomicBool::new(false);
    if IS_WAITING.swap(true, Ordering::SeqCst) {
        return Permission::Unknown;
    }
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The service starts with the first call where the desktop has one.
        let permission = match notify_rust::get_capabilities() {
            Ok(_) => Permission::Allowed,
            Err(e) => of_error(&e.to_string()),
        };
        IS_WAITING.store(false, Ordering::SeqCst);
        // Nobody waits for it any more.
        let _ = tell.send(permission);
    });
    told.recv_timeout(Duration::from_secs(5)).unwrap_or_default()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn look() -> Permission {
    Permission::Unknown
}

/// The bus says by name that nobody shows notifications. Everything else, such as no bus at all, says nothing about it.
#[cfg(any(target_os = "linux", test))]
fn of_error(error: &str) -> Permission {
    if error.contains("org.freedesktop.DBus.Error.ServiceUnknown") {
        Permission::NoService
    } else {
        Permission::Unknown
    }
}

impl Shell {
    /// At the start, and when the user comes back, maybe from the settings of the system.
    pub fn look_at_notices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(permissions) = cx.try_global::<Permissions>().cloned() else { return };
        let look = off_thread(move || (permissions.0)());
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(permission) = look.recv().await else { return };
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| shell.learn_permission(permission, cx));
        })
        .detach();
    }

    fn learn_permission(&mut self, permission: Permission, cx: &mut Context<Self>) {
        self.permission = permission;
        self.store.update(cx, |store, cx| {
            // Whoever allows them and takes that back later hears about it again.
            if permission == Permission::Allowed && std::mem::take(&mut store.ui.knows_silence) {
                store.save(cx);
            }
        });
        cx.notify();
    }

    /// Does the system show nothing, and the user does not know?
    pub fn lacks_notices(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let is_silent = matches!(self.permission, Permission::Refused | Permission::NoService);
        // Whoever wants none misses nothing.
        is_silent && store.is_ready() && !store.ui.knows_silence && store.settings.notifications.has_any()
    }

    /// Why the system shows none, when it does not.
    pub(crate) fn silence_text(&self) -> Option<&'static str> {
        match self.permission {
            Permission::Refused => Some(t!(
                "macOS does not show notifications of killerwhale, so nothing tells you that an agent needs you while you do something else."
            )),
            Permission::NoService => Some(t!(
                "Nothing on this desktop shows notifications, so nothing tells you that an agent needs you while you do something else."
            )),
            Permission::Unknown | Permission::NotAsked | Permission::Allowed => None,
        }
    }

    /// Without this the user would wait for a word that never comes.
    pub(crate) fn silence(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.lacks_notices(cx) {
            return None;
        }
        let text = self.silence_text()?;
        let known = Self::answer("silence-known", t!("Leave it"), cx, |shell, _, cx| {
            shell.store.update(cx, |store, cx| {
                store.ui.knows_silence = true;
                store.save(cx);
            });
        });
        let settings = (self.permission == Permission::Refused).then(|| {
            Self::answer("silence-settings", t!("Open System Settings"), cx, |_, _, cx| cx.open_url(SETTINGS))
        });
        Some(Self::strip(NodeState::Unknown, text.into(), cx).child(known).children(settings))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::nobody("org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable", Permission::NoService)]
    #[case::slow("org.freedesktop.DBus.Error.TimedOut: Failed to activate service", Permission::Unknown)]
    #[case::no_bus("I/O error: No such file or directory (os error 2)", Permission::Unknown)]
    fn given_error_of_the_bus_when_looking_for_notifications_then_only_a_missing_service_counts(
        #[case] error: &str,
        #[case] expected: Permission,
    ) {
        // Given
        let error = error.to_owned();

        // When
        let permission = of_error(&error);

        // Then
        assert_eq!(permission, expected);
    }
}
