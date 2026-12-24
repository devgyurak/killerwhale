//! What the user has to allow in the settings of macOS.

#![allow(unsafe_code, reason = "these questions are functions of C libraries")]

use kw_core::computer::{Code, Grant, Permission, Permissions, Refusal};
use objc2_application_services::{AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CFType};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    safe fn CGPreflightScreenCaptureAccess() -> bool;
    safe fn CGRequestScreenCaptureAccess() -> bool;
    fn CGSessionCopyCurrentDictionary() -> *const CFDictionary;
}

fn has_accessibility() -> bool {
    // SAFETY: only asks, and shows nothing.
    unsafe { AXIsProcessTrusted() }
}

pub(super) fn has_screenshots() -> bool {
    CGPreflightScreenCaptureAccess()
}

fn is_locked() -> bool {
    // SAFETY: the function gives us its reference, or null without a session on the screen.
    let session = unsafe { super::ax::owned(CGSessionCopyCurrentDictionary()) };
    let Some(session) = session else { return true };
    // SAFETY: the keys of this dictionary are strings, and its values are Core Foundation objects.
    let session: CFRetained<CFDictionary<CFString, CFType>> = unsafe { CFRetained::cast_unchecked(session) };
    let value = session.get(&CFString::from_static_str("CGSSessionScreenIsLocked"));
    value.is_some_and(|value| value.downcast_ref::<CFBoolean>().is_some_and(CFBoolean::as_bool))
}

/// Behind the lock screen everything looks as if it were not allowed, although the user has nothing to do in the settings.
pub(super) fn missing_accessibility() -> Refusal {
    if is_locked() {
        return Refusal::new(Code::ScreenLocked, "the screen is locked, so windows cannot be seen or used");
    }
    Refusal::new(Code::PermissionDenied, "macOS does not allow killerwhale to use accessibility yet")
}

pub(super) fn check() -> Result<(), Refusal> {
    if has_accessibility() { Ok(()) } else { Err(missing_accessibility()) }
}

pub(super) fn all() -> Permissions {
    let grant = |has: bool| if has { Grant::Granted } else { Grant::NotGranted };
    Permissions {
        accessibility: grant(has_accessibility()),
        screenshots: grant(has_screenshots()),
        program: std::env::current_exe().ok(),
    }
}

/// macOS shows a dialog that leads to the settings.
pub(super) fn request(permission: Permission) {
    match permission {
        Permission::Screenshots => {
            // The answer comes later, and is asked for with `all`.
            let _ = CGRequestScreenCaptureAccess();
        }
        Permission::Accessibility => {
            // SAFETY: a constant of the library.
            let prompt = unsafe { kAXTrustedCheckOptionPrompt };
            let options = CFDictionary::from_slices(&[prompt], &[CFBoolean::new(true)]);
            // SAFETY: the option has the type its documentation asks for.
            let _ = unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) };
        }
    }
}
