//! Which environment variables a program in one of our terminals starts with.

use std::ffi::OsString;

/// Variables that describe the user and the computer, as a desktop gives them to every application. Everything else comes
/// from the login shell. The daemon may have been started inside another terminal application, a managed agent or a
/// script, and what those set (`CODEX_HOME` of Orca, for example) must not reach programs that have nothing to do with it.
const BASIC: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "LANG",
    "LANGUAGE",
    "TZ",
    "TMPDIR",
    "SSH_AUTH_SOCK",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "DESKTOP_SESSION",
    "LOCALE_ARCHIVE",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NIX_SSL_CERT_FILE",
    "NIX_PROFILES",
    "NIX_PATH",
    "__CF_USER_TEXT_ENCODING",
];
const PROXIES: &[&str] = &["http_proxy", "https_proxy", "all_proxy", "no_proxy", "ftp_proxy"];

/// What git may inherit: authentication and configuration. A leftover `GIT_DIR` could change another repository.
pub fn is_for_git(name: &str) -> bool {
    const KEPT: &[&str] =
        &["GIT_ASKPASS", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_EXEC_PATH", "GIT_SSH", "GIT_SSH_COMMAND"];
    KEPT.contains(&name)
}

pub fn is_basic(name: &str) -> bool {
    BASIC.contains(&name)
        || PROXIES.contains(&name.to_lowercase().as_str())
        || name.starts_with("XDG_")
        // Terminals put their own name in here, unlike the locale.
        || (name.starts_with("LC_") && !name.starts_with("LC_TERMINAL"))
}

/// The variables a program gets from ours, with a `PATH` of its own. A value may be anything, but not a name we know.
pub fn inherited(
    ours: impl Iterator<Item = (OsString, OsString)>,
    wanted: impl Fn(&str) -> bool,
) -> impl Iterator<Item = (OsString, OsString)> {
    ours.filter(move |(name, _)| name.to_str().is_some_and(&wanted)).map(|(name, value)| {
        let path = value.to_str().filter(|_| name == "PATH").map(own_path);
        (name, path.map_or(value, OsString::from))
    })
}

/// `PATH` without the folders Orca adds for its own terminals.
pub fn own_path(path: &str) -> String {
    let foreign = |dir: &&str| dir.split('/').any(|part| matches!(part, ".orca" | "Orca.app"));
    path.split(':').filter(|dir| !foreign(dir)).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_values_that_are_not_unicode_when_inheriting_then_they_are_passed_on_as_they_are() {
        // Given
        use std::os::unix::ffi::OsStringExt;
        let odd = || OsString::from_vec(b"caf\xe9".to_vec());
        let ours = [
            ("HOME".into(), odd()),
            (odd(), "x".into()),
            ("TITLE".into(), odd()),
            ("PATH".into(), "/a/.orca:/b".into()),
        ];

        // When
        let kept: Vec<(OsString, OsString)> = inherited(ours.into_iter(), is_basic).collect();

        // Then
        assert_eq!(kept, [("HOME".into(), odd()), ("PATH".into(), "/b".into())]);
    }

    #[test]
    fn given_variables_of_other_apps_when_filtering_then_only_the_users_remain() {
        // Given
        let names = [
            "ORCA_PANE_KEY",
            "CODEX_HOME",
            "TMUX_PANE",
            "TERM_PROGRAM",
            "CLAUDECODE",
            "LC_TERMINAL",
            "KILLERWHALE_HOME",
            "PATH",
            "LC_ALL",
            "XDG_CONFIG_HOME",
            "HTTPS_PROXY",
        ];

        // When
        let kept: Vec<_> = names.into_iter().filter(|name| is_basic(name)).collect();

        // Then
        assert_eq!(kept, ["PATH", "LC_ALL", "XDG_CONFIG_HOME", "HTTPS_PROXY"]);
    }

    #[test]
    fn given_path_from_an_orca_terminal_when_cleaning_then_its_folders_are_gone() {
        // Given
        let path = "/Users/a/.orca/bin:/usr/bin:/Applications/Orca.app/Contents/Resources/bin:/Users/a/orca-tools/bin";

        // When / Then
        assert_eq!(own_path(path), "/usr/bin:/Users/a/orca-tools/bin");
    }
}
