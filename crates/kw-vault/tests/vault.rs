//! Sealed settings, and a keychain that is not the one of whoever runs the tests.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use kw_app::ports::{Keychain, Unsealed, Vault};
use kw_core::backup::{Key, Recipe, Secret};
use kw_vault::{PasswordVault, SystemKeychain};
use rstest::rstest;

const TEXT: &str = "text_size = 115\n# \u{d55c}\n"; // lang-ok

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

fn key(vault: &PasswordVault, password: &str) -> Key {
    vault.key(&secret(password), &vault.new_recipe().unwrap()).unwrap()
}

#[test]
fn given_sealed_settings_when_opening_them_with_the_password_alone_then_they_are_the_same_to_the_letter() {
    // Given
    let vault = PasswordVault::default();
    let sealed = vault.seal(&key(&vault, "blue otter plays chess"), TEXT).unwrap();

    // When
    let again = vault.key(&secret("blue otter plays chess"), &vault.recipe(&sealed).unwrap()).unwrap();
    let text = vault.open(&again, &sealed);

    // Then
    assert_eq!(text.unwrap().as_str(), TEXT);
    assert!(!sealed.contains("text_size") && !sealed.contains("otter"));
}

/// Made by the first version. It has to open for as long as anybody has such a file.
#[test]
fn given_file_of_the_first_version_when_opening_it_then_it_opens() {
    // Given
    let vault = PasswordVault::default();
    let sealed = include_str!("fixtures/first.sealed");

    // When
    let key = vault.key(&secret("blue otter plays chess"), &vault.recipe(sealed).unwrap()).unwrap();

    // Then
    assert_eq!(vault.open(&key, sealed).unwrap().as_str(), TEXT);
}

#[test]
fn given_the_same_settings_when_sealing_them_twice_then_nothing_shows_that_they_are_the_same() {
    // Given
    let vault = PasswordVault::cheap();
    let key = key(&vault, "blue otter plays chess");

    // When
    let sealed = [vault.seal(&key, TEXT).unwrap(), vault.seal(&key, TEXT).unwrap()];

    // Then
    let lines = sealed.each_ref().map(|sealed| sealed.lines().collect::<Vec<_>>());
    assert_ne!(lines[0][0], lines[1][0]);
    assert_ne!(lines[0][1], lines[1][1]);
}

#[rstest]
#[case::text("\n", "\nAAAA")]
#[case::end("=\n", "\n")]
#[case::costs("\"passes\":1", "\"passes\":2")]
#[case::white_space_in_the_header("\"passes\":1", "\"passes\": 1")]
fn given_file_that_somebody_has_changed_when_opening_it_with_the_right_key_then_it_stays_closed(
    #[case] from: &str,
    #[case] to: &str,
) {
    // Given
    let vault = PasswordVault::cheap();
    let key = key(&vault, "blue otter plays chess");
    let sealed = vault.seal(&key, TEXT).unwrap();
    let changed = sealed.replacen(from, to, 1);

    // When
    let opened = vault.open(&key, &changed);

    // Then
    assert_ne!(changed, sealed);
    assert_eq!(opened, Err(Unsealed::Closed));
}

#[test]
fn given_another_password_when_opening_then_it_says_the_same_as_for_a_changed_file() {
    // Given
    let vault = PasswordVault::cheap();
    let sealed = vault.seal(&key(&vault, "blue otter plays chess"), TEXT).unwrap();

    // When
    let other = vault.key(&secret("blue otter plays chests"), &vault.recipe(&sealed).unwrap()).unwrap();

    // Then
    assert_eq!(vault.open(&other, &sealed), Err(Unsealed::Closed));
}

#[rstest]
#[case::something_else("hello\n", Unsealed::Foreign)]
#[case::nothing("", Unsealed::Foreign)]
#[case::newer("{\"format\":\"killerwhale settings\",\"version\":2,\"kdf\":\"other\"}\nabc\n", Unsealed::Newer)]
#[case::memory_that_nobody_has(
    "{\"format\":\"killerwhale settings\",\"version\":1,\"kdf\":\"argon2id\",\"memory_kib\":4294967295,\"passes\":3,\"lanes\":4,\"salt\":\"AAAAAAAAAAAAAAAAAAAAAA==\",\"nonce\":\"AAAAAAAAAAAAAAAA\"}\nabc\n",
    Unsealed::Foreign
)]
#[case::time_that_nobody_has(
    "{\"format\":\"killerwhale settings\",\"version\":1,\"kdf\":\"argon2id\",\"memory_kib\":65536,\"passes\":4000000000,\"lanes\":4,\"salt\":\"AAAAAAAAAAAAAAAAAAAAAA==\",\"nonce\":\"AAAAAAAAAAAAAAAA\"}\nabc\n",
    Unsealed::Foreign
)]
fn given_file_we_cannot_read_when_looking_for_the_recipe_then_it_says_why(
    #[case] sealed: &str,
    #[case] expected: Unsealed,
) {
    // Given
    let vault = PasswordVault::default();

    // When
    let recipe = vault.recipe(sealed);

    // Then
    assert_eq!(recipe, Err(expected));
}

#[rstest]
#[case::nothing("", true)]
#[case::well_known("Password123!", true)]
#[case::our_name("seiren", true)]
#[case::our_old_name("killerwhale", true)]
#[case::row_of_keys("qwertyuiop", true)]
#[case::words("blue otter plays chess", false)]
#[case::random("k3$Vq9!xTz2#", false)]
fn given_password_when_asking_whether_it_is_weak_then_the_easy_ones_are_named(
    #[case] password: &str,
    #[case] expected: bool,
) {
    // Given
    let vault = PasswordVault::default();

    // When
    let why = vault.weakness(&secret(password));

    // Then
    assert_eq!(why.is_some(), expected, "{why:?}");
}

#[test]
fn given_very_long_password_when_asking_whether_it_is_weak_then_only_its_beginning_is_looked_at() {
    // Given
    let password = format!("{}{}", "\u{00e9}".repeat(100), "blue otter plays chess".repeat(20_000));

    // When
    let why = PasswordVault::default().weakness(&secret(&password));

    // Then
    assert!(why.is_some_and(|why| why.contains("Repeats")));
}

fn some_key(byte: u8) -> Key {
    Key { recipe: Recipe { memory_kib: 8, passes: 1, lanes: 1, salt: [7; 16] }, bytes: [byte; 32] }
}

#[test]
fn given_no_keychain_when_keeping_a_key_then_it_is_refused() {
    // Given
    let folder = tempfile::tempdir().unwrap();
    let keychain = SystemKeychain::new(folder.path(), |_| None, Some("none"));

    // When
    let kept = keychain.keep(&[some_key(1)]);

    // Then
    assert!(kept.is_err());
    assert_eq!(keychain.forget(), Ok(()));
}

#[cfg(target_os = "macos")]
#[test]
fn given_keychain_when_keeping_keys_of_two_data_folders_then_each_has_its_own_and_can_forget_it() {
    use security_framework::os::macos::keychain::CreateOptions;

    // Given
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("test.keychain");
    let _open = CreateOptions::new().password("test").create(&file).unwrap();
    let of = |home: &str| SystemKeychain::new(&folder.path().join(home), |_| None, file.to_str());
    let (one, other) = (of("one"), of("other"));

    // When
    one.keep(&[some_key(1)]).unwrap();
    one.keep(&[some_key(2), some_key(1)]).unwrap();
    other.keep(&[some_key(3)]).unwrap();
    let kept = (one.keys(), other.keys());
    one.forget().unwrap();

    // Then
    assert_eq!(kept, (Ok(vec![some_key(2), some_key(1)]), Ok(vec![some_key(3)])));
    assert_eq!((one.keys(), other.keys()), (Ok(vec![]), Ok(vec![some_key(3)])));
}

#[cfg(target_os = "macos")]
#[test]
fn given_key_of_the_old_data_folder_when_that_was_moved_then_it_is_found_until_another_one_takes_its_place() {
    use security_framework::os::macos::keychain::CreateOptions;

    // Given
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("test.keychain");
    let _open = CreateOptions::new().password("test").create(&file).unwrap();
    let of = |home: &str| SystemKeychain::new(&folder.path().join(home), |_| None, file.to_str());
    let old = of(".killerwhale");
    let before = |home: &std::path::Path| Some(home.with_file_name(".killerwhale"));
    let new = SystemKeychain::new(&folder.path().join(".seiren"), before, file.to_str());
    old.keep(&[some_key(1)]).unwrap();

    // When
    let after_the_move = new.keys();
    of(".seiren").keep(&[some_key(3)]).unwrap();
    let with_one_left_there = new.keys();
    new.keep(&[some_key(2)]).unwrap();
    let after_a_change = (old.keys(), new.keys());
    old.keep(&[some_key(1)]).unwrap();
    new.forget().unwrap();

    // Then
    assert_eq!(after_the_move, Ok(vec![some_key(1)]));
    assert_eq!(with_one_left_there, Ok(vec![some_key(3), some_key(1)]));
    assert_eq!(after_a_change, (Ok(vec![]), Ok(vec![some_key(2)])));
    assert_eq!((old.keys(), new.keys()), (Ok(vec![]), Ok(vec![])));
}

#[test]
fn given_password_with_an_accent_when_another_system_writes_it_in_two_signs_then_the_key_is_the_same() {
    // Given
    let vault = PasswordVault::cheap();
    let recipe = vault.new_recipe().unwrap();

    // When
    let keys = ["caf\u{e9} \u{ac00}", "cafe\u{301} \u{1100}\u{1161}"].map(|text| vault.key(&secret(text), &recipe));

    // Then
    assert_eq!(keys[0], keys[1]);
}
