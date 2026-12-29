//! Versions of killerwhale that have been released, and which of them a user should hear about.

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::project::Millis;

/// What GitHub says about one. The rest of it is not read.
#[derive(Debug, Clone, Deserialize)]
pub struct Released {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
}

/// Letters of a tag. A longer one is none of ours.
const LONGEST_TAG: usize = 64;

impl Released {
    fn version(&self) -> Option<Version> {
        let tag = Some(&self.tag_name).filter(|tag| tag.len() <= LONGEST_TAG)?;
        let version = Version::parse(tag.strip_prefix('v')?).ok()?;
        // Somebody may have forgotten to mark it.
        (!self.draft && self.prerelease != version.pre.is_empty()).then_some(version)
    }
}

/// Reads the list of GitHub. None when it is something else, such as a refusal.
pub fn read(answer: &[u8]) -> Option<Vec<Released>> {
    serde_json::from_slice(answer).ok()
}

/// Whether GitHub's answer says that its limit of requests was reached, not merely that something was refused.
pub fn limited_in_body(answer: &[u8]) -> bool {
    let message = serde_json::from_slice::<serde_json::Value>(answer)
        .ok()
        .and_then(|value| value.get("message")?.as_str().map(str::to_owned));
    message.is_some_and(|message| {
        let bytes = message.to_ascii_lowercase().into_bytes();
        bytes.windows(10).any(|window| {
            window[0] == b'r'
                && window[1] == b'a'
                && window[2] == b't'
                && window[3] == b'e'
                && window[4] == b' '
                && window[5] == b'l'
                && window[6] == b'i'
                && window[7] == b'm'
                && window[8] == b'i'
                && window[9] == b't'
        })
    })
}

/// The newest version after this one. Versions such as `1.0.0-rc.1` count only for those who run one.
pub fn newest(own: &str, released: &[Released]) -> Option<String> {
    let own = Version::parse(own).ok()?;
    let versions = released.iter().filter_map(Released::version);
    let wanted = versions.filter(|version| version.pre.is_empty() || !own.pre.is_empty());
    wanted.filter(|version| version.cmp_precedence(&own).is_gt()).max().map(|version| version.to_string())
}

/// Is this one after that one? Not when one of them is no version.
pub fn is_after(version: &str, own: &str) -> bool {
    let versions = Version::parse(version).ok().zip(Version::parse(own).ok());
    versions.is_some_and(|(version, own)| version.cmp_precedence(&own).is_gt())
}

/// What has put killerwhale on this computer, and brings its next version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Homebrew,
    Apt,
    Dnf,
    Zypper,
    Aur,
}

impl Source {
    /// Tells about a newer one, and from where to take it.
    pub fn told(self, version: &str) -> String {
        match self {
            Self::Homebrew => t!("Version {version} is out. Update with brew", version = version),
            Self::Apt => t!("Version {version} is out. Update with apt", version = version),
            Self::Dnf => t!("Version {version} is out. Update with dnf", version = version),
            Self::Zypper => t!("Version {version} is out. Update with zypper", version = version),
            Self::Aur => t!("Version {version} is out. Update from the AUR", version = version),
        }
    }

    pub const fn command(self) -> &'static str {
        match self {
            Self::Homebrew => "brew upgrade --cask killerwhale",
            Self::Apt => "sudo apt update && sudo apt install killerwhale",
            Self::Dnf => "sudo dnf upgrade --refresh killerwhale",
            Self::Zypper => "sudo zypper update killerwhale",
            Self::Aur => "yay -S killerwhale-bin",
        }
    }
}

/// What is known about new versions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Versions {
    /// When GitHub has answered last.
    pub asked_at: Millis,
    pub newest: Option<String>,
    /// The user does not want to hear about it again.
    pub dismissed: Option<String>,
    /// When GitHub was asked last, also when there was no answer.
    pub tried_at: Millis,
    /// Until when GitHub takes no more requests from this address.
    pub limited_until: Millis,
    /// The build that asked GitHub last, so an answer is not reused after an update.
    pub checked_by: Option<String>,
    /// Whether the last try brought a complete list of releases, not a failure or a limit.
    pub last_was_answer: bool,
}

/// At a start, a few hours since the last answer are enough to ask again.
const START: Millis = 4 * 60 * 60 * 1000;
const DAY: Millis = 24 * 60 * 60 * 1000;
/// The longest a limit of GitHub may hold the question back, and still be told apart from a clock that was far ahead.
pub const LONGEST_LIMIT: Millis = 60 * 60 * 1000;
/// Room for a clock that has moved by a little since the limit was stored.
const CLOCK_SLACK: Millis = 60 * 1000;

impl Versions {
    /// While the window runs, an automatic question waits a day after the last answer, and a few hours after a failed
    /// try. A failed try during this run is retried after an hour through its own backoff before that. A clock that was
    /// wrong does not stop it for longer than that.
    pub fn is_due(&self, now: Millis) -> bool {
        now.abs_diff(self.asked_at) >= DAY && now.abs_diff(self.tried_at) >= START
    }

    /// At the start, a few hours since the last answer and the last try are enough to ask again. A failed try is not
    /// repeated after every start.
    pub fn is_due_at_start(&self, now: Millis) -> bool {
        now.abs_diff(self.asked_at) >= START && now.abs_diff(self.tried_at) >= START
    }

    /// Whether GitHub has not told us to wait before another request. A time far beyond any limit of GitHub is a clock
    /// that was wrong, and does not hold the question back.
    pub fn is_allowed(&self, now: Millis) -> bool {
        let wait = self.limited_until.saturating_sub(now);
        wait == 0 || wait > LONGEST_LIMIT + CLOCK_SLACK
    }

    /// When it was asked last, whether or not there was an answer.
    pub fn last_asked(&self) -> Millis {
        if self.tried_at > 0 { self.tried_at } else { self.asked_at }
    }

    /// The version to tell about.
    pub fn news(&self, own: &str) -> Option<&str> {
        let is_news = |version: &&String| is_after(version, own) && self.dismissed.as_ref() != Some(version);
        self.newest.as_ref().filter(is_news).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn released(tags: &[&str]) -> Vec<Released> {
        let one = |tag: &&str| Released { tag_name: (*tag).to_owned(), draft: false, prerelease: tag.contains('-') };
        tags.iter().map(one).collect()
    }

    #[rstest]
    #[case::next("0.1.1", &["v0.1.2", "v0.1.1"], Some("0.1.2"))]
    #[case::numbers_and_not_letters("0.1.9", &["v0.1.9", "v0.1.10"], Some("0.1.10"))]
    #[case::fix_of_an_older_one_came_last("0.2.0", &["v0.1.5", "v0.2.0"], None)]
    #[case::candidate_is_not_for_all("0.1.1", &["v0.2.0-rc.1"], None)]
    #[case::candidate_for_who_runs_one("0.2.0-rc.1", &["v0.2.0-rc.2"], Some("0.2.0-rc.2"))]
    #[case::finished_one_after_its_candidate("0.2.0-rc.2", &["v0.2.0", "v0.2.0-rc.2"], Some("0.2.0"))]
    #[case::other_tags("0.1.1", &["nightly", "0.3.0", "v1"], None)]
    #[case::same_with_other_build("0.1.1", &["v0.1.1+2"], None)]
    #[case::endless("0.1.1", &["v0.1.2+aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], None)]
    fn given_versions_that_were_released_when_looking_for_a_newer_one_then_only_a_fitting_one_is_told(
        #[case] own: &str,
        #[case] tags: &[&str],
        #[case] expected: Option<&str>,
    ) {
        // Given
        let released = released(tags);

        // When
        let newest = newest(own, &released);

        // Then
        assert_eq!(newest.as_deref(), expected);
    }

    #[test]
    fn given_answers_of_github_when_reading_them_then_a_refusal_is_no_list() {
        // Given
        let list = br#"[{"tag_name": "v0.1.2", "draft": false, "prerelease": false, "assets": []}]"#;
        let refusal = br#"{"message": "API rate limit exceeded"}"#;

        // When
        let read = [read(list), read(refusal)].map(|released| released.and_then(|all| newest("0.1.1", &all)));

        // Then
        assert_eq!(read, [Some("0.1.2".to_owned()), None]);
    }

    #[rstest]
    #[case::draft(true, false)]
    #[case::marked_as_not_finished(false, true)]
    fn given_version_that_is_not_for_everybody_yet_when_looking_then_it_is_left_out(
        #[case] draft: bool,
        #[case] prerelease: bool,
    ) {
        // Given
        let released = [Released { tag_name: "v0.2.0".into(), draft, prerelease }];

        // When
        let newest = newest("0.1.1", &released);

        // Then
        assert_eq!(newest, None);
    }

    #[rstest]
    #[case::new(None, "0.1.1", Some("0.1.2"))]
    #[case::dismissed(Some("0.1.2"), "0.1.1", None)]
    #[case::one_before_was_dismissed(Some("0.1.1"), "0.1.0", Some("0.1.2"))]
    #[case::installed_meanwhile(None, "0.1.2", None)]
    fn given_newer_version_when_asking_what_to_tell_then_it_is_told_until_it_is_dismissed_or_there(
        #[case] dismissed: Option<&str>,
        #[case] own: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let dismissed = dismissed.map(str::to_owned);
        let versions = Versions { asked_at: 0, newest: Some("0.1.2".into()), dismissed, ..Versions::default() };

        // When
        let news = versions.news(own);

        // Then
        assert_eq!(news, expected);
    }

    #[rstest]
    #[case::never(0, true)]
    #[case::an_hour_ago(1_800_000_000_000 - 3_600_000, false)]
    #[case::a_day_ago(1_800_000_000_000 - 86_400_000, true)]
    #[case::clock_was_far_ahead(1_900_000_000_000, true)]
    fn given_last_answer_when_asking_whether_it_is_time_then_a_day_has_to_pass(
        #[case] asked_at: Millis,
        #[case] expected: bool,
    ) {
        // Given
        let versions = Versions { asked_at, ..Versions::default() };

        // When
        let is_due = versions.is_due(1_800_000_000_000);

        // Then
        assert_eq!(is_due, expected);
    }

    #[test]
    fn given_a_failed_try_a_few_minutes_ago_when_asking_whether_it_is_time_then_a_few_hours_have_to_pass() {
        // Given
        let now = 1_800_000_000_000;
        let versions = Versions { asked_at: now - DAY, tried_at: now - 600_000, ..Versions::default() };

        // When
        let is_due = versions.is_due(now);

        // Then
        assert!(!is_due);
    }

    #[rstest]
    #[case::no_limit(0, true)]
    #[case::half_an_hour_ahead(1_800_000_000_000 + 1_800_000, false)]
    #[case::an_hour_ahead(1_800_000_000_000 + 3_600_000, false)]
    #[case::clock_was_far_ahead(1_900_000_000_000, true)]
    #[case::an_hour_and_two_minutes_ahead(1_800_000_000_000 + 3_720_000, true)]
    fn given_last_limit_when_asking_whether_github_allows_then_a_plausible_limit_is_kept(
        #[case] limited_until: Millis,
        #[case] expected: bool,
    ) {
        // Given
        let versions = Versions { limited_until, ..Versions::default() };

        // When
        let is_allowed = versions.is_allowed(1_800_000_000_000);

        // Then
        assert_eq!(is_allowed, expected);
    }

    #[rstest]
    #[case::never(0, 0, true)]
    #[case::three_hours_ago(1_800_000_000_000 - 3 * 3_600_000, 1_800_000_000_000 - 3 * 3_600_000, false)]
    #[case::five_hours_ago(1_800_000_000_000 - 5 * 3_600_000, 1_800_000_000_000 - 5 * 3_600_000, true)]
    #[case::a_day_ago(1_800_000_000_000 - 86_400_000, 1_800_000_000_000 - 86_400_000, true)]
    #[case::failed_recently(1_800_000_000_000 - 86_400_000, 1_800_000_000_000 - 1_800_000, false)]
    fn given_last_try_when_asking_whether_to_ask_at_a_start_then_a_few_hours_have_to_pass(
        #[case] asked_at: Millis,
        #[case] tried_at: Millis,
        #[case] expected: bool,
    ) {
        // Given
        let versions = Versions { asked_at, tried_at, ..Versions::default() };

        // When
        let is_due = versions.is_due_at_start(1_800_000_000_000);

        // Then
        assert_eq!(is_due, expected);
    }

    #[test]
    fn given_a_proxy_page_with_the_letters_when_reading_then_it_is_not_a_limit() {
        // Given
        let body = br#"{"message": "Corporate policy limits access"}"#;

        // When
        let says = limited_in_body(body);

        // Then
        assert!(!says);
    }

    #[test]
    fn given_a_secondary_limit_message_when_reading_then_it_says_so() {
        // Given
        let body = br#"{"message": "You have exceeded a secondary rate limit"}"#;

        // When
        let says = limited_in_body(body);

        // Then
        assert!(says);
    }
}
