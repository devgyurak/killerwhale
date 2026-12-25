//! Applications nobody operates for the user, and text nobody reads out.

use super::keys::Platform;
use super::{Code, Refusal};

const BLOCKED_IDS: &[&str] = &[
    "com.1password.1password",
    "com.1password.safari",
    "com.bitwarden.desktop",
    "com.dashlane.dashlanephonefinal",
    "com.lastpass.lastpass",
    "com.nordsec.nordpass",
    "me.proton.pass.electron",
    "me.proton.pass.catalyst",
];
const BLOCKED_NAMES: &[&str] = &["1password", "bitwarden", "dashlane", "lastpass", "nordpass", "proton pass"];
const SECRET: &[&str] =
    &["secure", "password", "passcode", "passwort", "secret", "verification code", "one-time code", "one time code"];

/// Refuses password managers. Linux knows no identifiers, so names and titles of windows have to do there.
pub fn check_app<'a>(
    id: Option<&str>,
    name: &'a str,
    titles: impl IntoIterator<Item = &'a str>,
    platform: Platform,
) -> Result<(), Refusal> {
    let is_blocked = match platform {
        Platform::MacOs => id.is_some_and(|id| BLOCKED_IDS.contains(&id.to_lowercase().as_str())),
        Platform::Linux => std::iter::once(name).chain(titles).any(|text| {
            let text = text.to_lowercase();
            BLOCKED_NAMES.iter().any(|blocked| text.contains(blocked))
        }),
    };
    if is_blocked {
        return Err(Refusal::new(
            Code::AppBlocked,
            format!("computer use does not operate {}, which keeps secrets", super::plain(name)),
        ));
    }
    Ok(())
}

/// Whether a text field is for something secret, by what it says about itself.
#[must_use]
pub fn is_secret<'a>(about: impl IntoIterator<Item = &'a str>) -> bool {
    about.into_iter().any(|text| {
        let text = text.to_lowercase();
        SECRET.iter().any(|word| text.contains(word))
            || text.split(|char: char| !char.is_alphanumeric()).any(|word| word == "pin")
    })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::by_id(Platform::MacOs, Some("com.1password.1password"), "1Password", "", true)]
    #[case::other_case(Platform::MacOs, Some("com.lastpass.LastPass"), "LastPass", "", true)]
    #[case::page_on_macos(Platform::MacOs, Some("com.apple.Safari"), "Safari", "Bitwarden help", false)]
    #[case::by_name(Platform::Linux, None, "Bitwarden", "", true)]
    #[case::by_title(Platform::Linux, None, "Firefox", "My vault - Proton Pass", true)]
    #[case::editor(Platform::Linux, None, "gedit", "notes.txt", false)]
    fn given_application_when_checked_then_password_managers_are_refused(
        #[case] platform: Platform,
        #[case] id: Option<&str>,
        #[case] name: &str,
        #[case] title: &str,
        #[case] is_blocked: bool,
    ) {
        // Given
        let titles = [title];
        // When
        let checked = check_app(id, name, titles, platform);
        // Then
        assert_eq!(checked.err().map(|why| why.code), is_blocked.then_some(Code::AppBlocked));
    }

    #[rstest]
    #[case::role("secure text field", true)]
    #[case::label("Current Password", true)]
    #[case::pin("Card PIN", true)]
    #[case::part_of_a_word("Shipping address", false)]
    #[case::name("Name", false)]
    fn given_field_when_it_says_what_it_is_for_then_secrets_are_known(#[case] about: &str, #[case] expected: bool) {
        // Given
        let about = ["text field", about];
        // When
        let secret = is_secret(about);
        // Then
        assert_eq!(secret, expected);
    }
}
