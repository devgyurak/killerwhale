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

/// `LANG` for somebody whose desktop sets none. macOS sets it for no application, and without it programs in a terminal
/// take every letter outside of ASCII apart. None when the user has chosen a language, whatever it is.
///
/// `region` is what the system calls the language and country of the user, like `ko_KR`. Not every pair is there for
/// programs (`is_there`): with English in Korea it is `en_KR`.
pub fn missing_language(
    mut ours: impl Iterator<Item = (OsString, OsString)>,
    region: Option<&str>,
    is_there: impl Fn(&str) -> bool,
) -> Option<String> {
    let is_chosen = |name: &OsString| ["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|known| name == known);
    if ours.any(|(name, value)| is_chosen(&name) && !value.is_empty()) {
        return None;
    }
    let of_the_user = region.map(|region| format!("{}.UTF-8", region.split('@').next().unwrap_or(region)));
    let known = [of_the_user, Some("en_US.UTF-8".to_owned())].into_iter().flatten().find(|name| is_there(name));
    Some(known.unwrap_or_else(|| "C.UTF-8".to_owned()))
}

/// The languages somebody on Linux wants to read, the best one first. `LANGUAGE` is a list, and counts unless the locale is
/// the plain one for programs.
pub fn wanted_languages(value: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let value = |name: &str| value(name).filter(|value| !value.is_empty());
    let Some(locale) = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(value) else { return Vec::new() };
    if matches!(locale.split('.').next(), Some("C" | "POSIX")) {
        return Vec::new();
    }
    let list = value("LANGUAGE").unwrap_or_default();
    list.split(':').filter(|one| !one.is_empty()).map(str::to_owned).chain([locale.clone()]).collect()
}

/// `PATH` without the folders Orca adds for its own terminals.
pub fn own_path(path: &str) -> String {
    let foreign = |dir: &&str| dir.split('/').any(|part| matches!(part, ".orca" | "Orca.app"));
    path.split(':').filter(|dir| !foreign(dir)).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::locale(&[("LANG", "ko_KR.UTF-8")], &["ko_KR.UTF-8"])]
    #[case::list_first(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "ko:en")], &["ko", "en", "en_US.UTF-8"])]
    #[case::messages_before_the_rest(&[("LANG", "en_US.UTF-8"), ("LC_MESSAGES", "ko_KR.UTF-8")], &["ko_KR.UTF-8"])]
    #[case::all_before_everything(&[("LC_ALL", "de_DE"), ("LC_MESSAGES", "ko_KR"), ("LANG", "fr_FR")], &["de_DE"])]
    #[case::empty_is_none(&[("LC_ALL", ""), ("LANG", "ko_KR")], &["ko_KR"])]
    #[case::for_programs(&[("LC_ALL", "C.UTF-8"), ("LANGUAGE", "ko")], &[])]
    #[case::nothing(&[("LANGUAGE", "ko")], &[])]
    fn given_variables_of_a_desktop_when_looking_for_the_languages_then_the_most_wanted_one_is_first(
        #[case] ours: &[(&str, &str)],
        #[case] expected: &[&str],
    ) {
        // Given
        let value = |name: &str| ours.iter().find(|(own, _)| *own == name).map(|(_, value)| (*value).to_owned());

        // When
        let found = wanted_languages(value);

        // Then
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case::of_the_user(Some("ko_KR"), "ko_KR.UTF-8")]
    #[case::with_a_calendar(Some("ko_KR@calendar=buddhist"), "ko_KR.UTF-8")]
    #[case::no_such_pair(Some("en_KR"), "en_US.UTF-8")]
    #[case::nothing_known(None, "en_US.UTF-8")]
    fn given_no_language_when_one_is_looked_for_then_it_is_one_programs_have(
        #[case] region: Option<&str>,
        #[case] expected: &str,
    ) {
        // Given
        let ours = [("HOME".into(), "/home/a".into()), ("LANG".into(), "".into())];

        // When
        let found = missing_language(ours.into_iter(), region, |name| ["ko_KR.UTF-8", "en_US.UTF-8"].contains(&name));

        // Then
        assert_eq!(found.as_deref(), Some(expected));
    }

    #[test]
    fn given_computer_without_languages_when_one_is_looked_for_then_letters_still_work() {
        // Given
        let ours = std::iter::empty();

        // When
        let found = missing_language(ours, None, |_| false);

        // Then
        assert_eq!(found.as_deref(), Some("C.UTF-8"));
    }

    #[rstest]
    #[case::language("LANG", "C")]
    #[case::letters("LC_CTYPE", "de_DE.UTF-8")]
    #[case::everything("LC_ALL", "POSIX")]
    fn given_chosen_language_when_one_is_looked_for_then_it_stays(#[case] name: &str, #[case] value: &str) {
        // Given
        let ours = [(name.into(), value.into())];

        // When
        let found = missing_language(ours.into_iter(), Some("ko_KR"), |_| true);

        // Then
        assert_eq!(found, None);
    }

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
            "SEIREN_HOME",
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
