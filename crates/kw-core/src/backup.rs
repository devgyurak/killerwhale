//! Encrypted copies of the settings in a git repository of the user.

use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::project::Millis;
use crate::settings::Difference;

/// In bytes. `kw` reads it from a terminal, where somebody may have pasted a file.
pub const LONGEST_PASSWORD: usize = 1024;

/// Shares no history with the code that may be in the same repository.
pub const BRANCH: &str = "killerwhale/settings";
/// The length of what is encrypted can be seen, so it is always a multiple of this.
const BLOCK: usize = 4096;

/// A password on its way. It is shown nowhere, and taken out of memory when it is dropped.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// How a password becomes a key. None of it is secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Recipe {
    pub memory_kib: u32,
    pub passes: u32,
    pub lanes: u32,
    pub salt: [u8; 16],
}

/// What a password became.
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    pub recipe: Recipe,
    pub bytes: [u8; 32],
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key").field("recipe", &self.recipe).finish_non_exhaustive()
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

/// What is encrypted: the file to the letter, and what only its owner needs to know about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    pub made_at: Millis,
    pub computer: String,
    /// `macos` or `linux`.
    pub system: String,
    pub settings: String,
}

impl Backup {
    pub fn to_text(&self) -> String {
        // Strings and numbers always become JSON.
        let mut text = serde_json::to_string(self).unwrap_or_default();
        let room = text.len().next_multiple_of(BLOCK) - text.len();
        text.extend(std::iter::repeat_n(' ', room));
        text
    }

    pub fn read(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// A backup that the user can go back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub id: String,
    pub made_at: Millis,
    pub computer: String,
    pub system: String,
    /// What would change here.
    pub changes: Vec<Difference>,
    /// Remarks, or entries that this version does not know, are different as well.
    pub differs_elsewhere: bool,
    /// Otherwise it is of a version that writes them in another way, and cannot be restored.
    pub is_readable: bool,
}

impl Kept {
    pub fn is_different(&self) -> bool {
        self.differs_elsewhere || !self.changes.is_empty()
    }

    pub fn summary(&self) -> String {
        match self.changes.len() {
            _ if !self.is_readable => t!("from a newer killerwhale").to_owned(),
            0 if self.differs_elsewhere => t!("differs only in remarks or entries that are not known here").to_owned(),
            0 => t!("as it is now").to_owned(),
            count if self.differs_elsewhere => tn!(
                count,
                "{count} setting is different, and remarks or entries that are not known here",
                "{count} settings are different, and remarks or entries that are not known here"
            ),
            count => tn!(count, "{count} setting is different", "{count} settings are different"),
        }
    }

    /// What somebody has to know before they take it on a computer with this system.
    pub fn remark(&self, system: &str) -> Option<&'static str> {
        let has_keys = self.changes.iter().any(|change| change.name.starts_with("keys."));
        let is_other = self.system != system;
        (is_other && has_keys)
            .then_some(t!("It is from another system. Look through the shortcuts: they may be taken here."))
    }
}

/// All that a password opens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shelf {
    /// The newest one first.
    pub kept: Vec<Kept>,
    /// Those that it does not open, as after the password was changed.
    pub closed: usize,
}

/// How it stands with the backups of this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupView {
    /// None while they are not set up.
    pub repository: Option<String>,
    pub is_automatic: bool,
    pub last: Option<Millis>,
    /// The file has changed since the last one.
    pub is_behind: bool,
    /// Why the last one that ran by itself has failed.
    pub trouble: Option<String>,
    /// That does not pass by itself, unlike a network that is not there.
    pub needs_user: bool,
    /// Settings from before the last time that others were restored.
    pub can_undo: bool,
}

/// Where a project comes from. Its owner can put the backups there as well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub project: String,
    pub address: String,
}

/// `2026-12-28 14:05 UTC`: the same on every computer.
pub fn date(at: Millis) -> String {
    let minutes = at / 60_000;
    let (days, minutes) = (minutes / 1440, minutes % 1440);
    // The calendar repeats after 400 years, which begin with a March here so that leap days are at the end of a year.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = era * 400 + year + u64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {:02}:{:02} UTC", minutes / 60, minutes % 60)
}

/// Who can read a repository.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readers {
    Everybody,
    Company,
    Invited,
    #[default]
    Unknown,
}

impl Readers {
    pub fn text(self) -> &'static str {
        match self {
            Self::Everybody => {
                t!(
                    "Everybody can read this repository and try passwords as often as they like. A private one is better."
                )
            }
            Self::Company => t!("Everybody in the company can read this repository."),
            Self::Invited => t!("It is private: only those with access to it can read it."),
            Self::Unknown => t!("killerwhale cannot tell who else can read this repository."),
        }
    }
}

const SECRET: &str = later!("leave the password out of the address: git takes it from where you keep it");

/// Where the backups go, as git gets it. Never with a password: it would be seen among the running programs.
pub fn address(text: &str) -> Result<String, String> {
    let text = text.trim();
    let wrong = |why: &str| Err(why.to_owned());
    if text.is_empty() {
        return wrong(t!("name a repository, such as git@github.com:you/settings.git"));
    }
    if text.starts_with('-') || text.contains(char::is_control) {
        return wrong(t!("this is no address of a repository"));
    }
    if let Some((scheme, rest)) = text.split_once("://") {
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        // A slash in a password, or a token behind the path.
        let has_secret = if scheme == "file" { host.contains('@') } else { path.contains(['@', '?', '#']) };
        if has_secret {
            return wrong(crate::words::text(SECRET));
        }
        let (user, host) = host.rsplit_once('@').map_or((None, host), |(user, host)| (Some(user), host));
        return match scheme {
            // A name can be a token as well. Whoever keeps it for git gives it again.
            "https" | "http" if !host.is_empty() => Ok(format!("{scheme}://{host}/{path}")),
            "ssh" | "git" if !host.is_empty() => {
                let user = user.map(|user| user.split(':').next().unwrap_or_default());
                Ok(format!("{scheme}://{}{host}/{path}", user.map(|user| format!("{user}@")).unwrap_or_default()))
            }
            "file" => Ok(text.to_owned()),
            _ => wrong(t!("the address must begin with https://, http://, ssh://, git://, or file://")),
        };
    }
    let is_folder = text.starts_with('/');
    // `you:password@host:path`
    let has_secret = |(_, path): (&str, &str)| path.split('/').next().is_some_and(|first| first.contains('@'));
    if !is_folder && text.split_once(':').is_some_and(has_secret) {
        return wrong(crate::words::text(SECRET));
    }
    // `ext::` and the like run programs.
    let is_short = !text.contains("::")
        && text
            .split_once(':')
            .is_some_and(|(host, path)| !host.is_empty() && !host.contains(['/', ' ']) && !path.is_empty());
    if is_folder || is_short {
        Ok(text.to_owned())
    } else {
        wrong(t!("this is no address of a repository; a folder begins with a slash"))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::web("https://github.com/you/settings.git", "https://github.com/you/settings.git")]
    #[case::with_a_password("https://you:token@github.com/you/settings.git", "https://github.com/you/settings.git")]
    #[case::with_a_token_as_name("https://ghp_abc@github.com/you/settings", "https://github.com/you/settings")]
    #[case::ssh("ssh://git@host:22/you/settings.git", "ssh://git@host:22/you/settings.git")]
    #[case::ssh_with_a_password("ssh://git:secret@host/settings", "ssh://git@host/settings")]
    #[case::short("  git@github.com:you/settings.git\n", "git@github.com:you/settings.git")]
    #[case::own_name_for_ssh("work:settings.git", "work:settings.git")]
    #[case::folder("/srv/git/settings.git", "/srv/git/settings.git")]
    #[case::folder_as_address("file:///srv/git/settings.git", "file:///srv/git/settings.git")]
    #[case::folder_with_a_sign("file:///srv/@git/settings.git", "file:///srv/@git/settings.git")]
    fn given_address_when_reading_it_then_git_gets_it_without_a_password(#[case] typed: &str, #[case] expected: &str) {
        // Given
        let typed = typed.to_owned();

        // When
        let address = address(&typed);

        // Then
        assert_eq!(address, Ok(expected.to_owned()));
    }

    #[rstest]
    #[case::nothing(" ")]
    #[case::option("--upload-pack=touch /tmp/x")]
    #[case::program("ext::sh -c id")]
    #[case::helper("foo::https://host/a")]
    #[case::folder_beside("settings.git")]
    #[case::other_scheme("ftp://host/a")]
    #[case::without_a_host("https:///a")]
    #[case::two_lines("https://host/a\nb")]
    #[case::short_with_a_password("git:secret@github.com:you/settings.git")]
    #[case::folder_with_a_password("file://you:secret@host/settings.git")]
    #[case::password_with_a_slash("https://you:pa/ss@host/settings.git")]
    #[case::token_behind_it("https://host/settings.git?token=abc")]
    fn given_something_else_when_reading_it_as_an_address_then_it_is_refused(#[case] typed: &str) {
        // Given
        let typed = typed.to_owned();

        // When
        let address = address(&typed);

        // Then
        assert!(address.is_err(), "{address:?}");
    }

    #[rstest]
    #[case::nothing(0, false, "as it is now")]
    #[case::only_remarks(0, true, "differs only in remarks or entries that are not known here")]
    #[case::one(1, false, "1 setting is different")]
    #[case::both(2, true, "2 settings are different, and remarks or entries that are not known here")]
    fn given_differences_when_summing_them_up_then_none_is_left_out(
        #[case] count: usize,
        #[case] differs_elsewhere: bool,
        #[case] expected: &str,
    ) {
        // Given
        let change = Difference { name: "text_size".into(), from: None, to: None };
        let (id, computer, system) = ("a".into(), "desk".into(), "linux".into());
        let changes = vec![change; count];
        let kept = Kept { id, made_at: 1, computer, system, changes, differs_elsewhere, is_readable: true };

        // When
        let summary = kept.summary();

        // Then
        assert_eq!(summary, expected);
    }

    #[rstest]
    #[case::beginning(0, "1970-01-01 00:00 UTC")]
    #[case::leap_day(1_709_251_199_000, "2024-02-29 23:59 UTC")]
    #[case::day_after(1_709_251_200_000, "2024-03-01 00:00 UTC")]
    #[case::end_of_a_year(1_798_761_599_999, "2026-12-31 23:59 UTC")]
    #[case::century_without_a_leap_day(4_107_542_400_000, "2100-03-01 00:00 UTC")]
    fn given_time_when_writing_it_then_it_is_a_date(#[case] at: Millis, #[case] expected: &str) {
        // Given
        let made = Backup { made_at: at, computer: "desk".into(), system: "linux".into(), settings: String::new() };

        // When
        let written = date(made.made_at);

        // Then
        assert_eq!(written, expected);
    }

    #[test]
    fn given_backups_of_different_length_when_writing_them_then_nobody_sees_the_difference() {
        // Given
        let backup = |settings: &str| Backup {
            made_at: 1,
            computer: "desk".into(),
            system: "linux".into(),
            settings: settings.into(),
        };

        // When
        let texts = [backup("a = 1"), backup("a = 1\n# much more")].map(|backup| backup.to_text());

        // Then
        assert_eq!(texts.clone().map(|text| text.len()), [BLOCK, BLOCK]);
        assert_eq!(texts.map(|text| Backup::read(&text).unwrap().settings), ["a = 1", "a = 1\n# much more"]);
    }

    #[test]
    fn given_secrets_when_printing_them_for_a_log_then_nothing_of_them_is_there() {
        // Given
        let recipe = Recipe { memory_kib: 1, passes: 1, lanes: 1, salt: [0; 16] };

        // When
        let text = format!("{:?} {:?}", Secret::new("hunter2".into()), Key { recipe, bytes: [77; 32] });

        // Then
        assert!(!text.contains("hunter2") && !text.contains("77"), "{text}");
    }
}
