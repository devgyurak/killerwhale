//! The language of the user, for programs in terminals and for the window.

use std::path::Path;

use kw_core::environment;

#[cfg(target_os = "macos")]
fn region() -> Option<String> {
    Some(objc2_foundation::NSLocale::currentLocale().localeIdentifier().to_string())
}

/// Desktops on Linux set `LANG` for every application.
#[cfg(not(target_os = "macos"))]
fn region() -> Option<String> {
    None
}

/// The languages that the user wants to read, the best one first.
#[cfg(target_os = "macos")]
pub fn wanted_languages() -> Vec<String> {
    objc2_foundation::NSLocale::preferredLanguages().iter().map(|tag| tag.to_string()).collect()
}

#[cfg(not(target_os = "macos"))]
pub fn wanted_languages() -> Vec<String> {
    environment::wanted_languages(|name| std::env::var(name).ok())
}

/// `LANG` for our children when this process has got no language.
pub fn missing_language() -> Option<String> {
    let is_there = |name: &str| Path::new("/usr/share/locale").join(name).is_dir();
    environment::missing_language(std::env::vars_os(), region().as_deref(), is_there)
}
