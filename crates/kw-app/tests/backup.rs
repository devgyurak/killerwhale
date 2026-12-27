//! Backups of the settings of two computers in one repository.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]
#![allow(dead_code, reason = "shared fakes")]

mod support;

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use kw_app::api::{Failure, FailureKind};
use kw_app::backup::{BackUp, BackupPorts, Backups};
use kw_app::ports::{Audience, BackupPlace, Keychain, PlaceError, SealedVersion, SettingsFile, Store};
use kw_app::settings::Preferences;
use kw_core::backup::{BackupView, Key, Readers, Secret};
use kw_vault::PasswordVault;
use rstest::rstest;
use support::{MemoryStore, SetClock};

const REPOSITORY: &str = "/srv/settings.git";
const PASSWORD: &str = "blue otter plays chess";
const OTHER: &str = "green lamp sings opera";

#[derive(Default)]
struct File(Mutex<Option<String>>);

impl SettingsFile for File {
    fn path(&self) -> &Path {
        Path::new("/data/settings.toml")
    }

    fn read(&self) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn write(&self, before: Option<&str>, new: &str) -> Result<(), String> {
        let mut text = self.0.lock().unwrap();
        if text.as_deref() != before {
            return Err("changed".into());
        }
        *text = Some(new.to_owned());
        Ok(())
    }
}

/// The newest version is the last one here.
#[derive(Default)]
struct Repository {
    versions: Mutex<Vec<String>>,
    trouble: Mutex<Option<PlaceError>>,
    /// What another computer adds right before our next one.
    meanwhile: Mutex<Vec<String>>,
}

impl Repository {
    fn count(&self) -> usize {
        self.versions.lock().unwrap().len()
    }

    fn fail(&self, trouble: Option<PlaceError>) {
        *self.trouble.lock().unwrap() = trouble;
    }
}

impl BackupPlace for Repository {
    fn fetch(&self, _: &str) -> Result<Vec<SealedVersion>, PlaceError> {
        self.trouble.lock().unwrap().clone().map_or(Ok(()), Err)?;
        let all = self.versions.lock().unwrap();
        let all = all.iter().enumerate().rev();
        Ok(all.map(|(at, sealed)| SealedVersion { id: format!("v{at}"), sealed: sealed.clone() }).collect())
    }

    fn add(&self, _: &str, after: Option<&str>, sealed: &str) -> Result<(), PlaceError> {
        let mut all = self.versions.lock().unwrap();
        all.extend(self.meanwhile.lock().unwrap().pop());
        let newest = all.len().checked_sub(1).map(|at| format!("v{at}"));
        if newest.as_deref() != after {
            return Err(PlaceError::Faster);
        }
        all.push(sealed.to_owned());
        Ok(())
    }
}

#[derive(Default)]
struct Keys {
    key: Mutex<Option<Key>>,
    is_missing: bool,
}

impl Keychain for Keys {
    fn keep(&self, key: &Key) -> Result<(), String> {
        if self.is_missing {
            return Err("there is no keychain".into());
        }
        *self.key.lock().unwrap() = Some(key.clone());
        Ok(())
    }

    fn key(&self) -> Result<Option<Key>, String> {
        if self.is_missing { Err("there is no keychain".into()) } else { Ok(self.key.lock().unwrap().clone()) }
    }

    fn forget(&self) -> Result<(), String> {
        *self.key.lock().unwrap() = None;
        Ok(())
    }
}

struct Nobody;

impl Audience for Nobody {
    fn readers(&self, _: &str) -> Readers {
        Readers::Unknown
    }
}

struct Computer {
    file: Arc<File>,
    store: Arc<MemoryStore>,
    clock: Arc<SetClock>,
    keys: Arc<Keys>,
    preferences: Preferences,
    backups: Backups,
}

fn computer_with(name: &str, repository: &Arc<Repository>, text: Option<&str>, keys: Keys) -> Computer {
    let file = Arc::new(File(Mutex::new(text.map(str::to_owned))));
    let (store, clock, keys) = (Arc::new(MemoryStore::default()), Arc::new(SetClock::default()), Arc::new(keys));
    clock.0.store(1_000_000, Ordering::Relaxed);
    let ports = BackupPorts {
        store: store.clone(),
        clock: clock.clone(),
        vault: Arc::new(PasswordVault::cheap()),
        keychain: keys.clone(),
        place: repository.clone(),
        audience: Arc::new(Nobody),
        computer: name.to_owned(),
        system: "linux".to_owned(),
    };
    let preferences = Preferences::open(file.clone(), store.as_ref());
    Computer { file, store, clock, keys, preferences, backups: Backups::open(ports).unwrap() }
}

fn computer(name: &str, repository: &Arc<Repository>, text: &str) -> Computer {
    computer_with(name, repository, Some(text), Keys::default())
}

fn secret(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

fn with(password: &str) -> BackUp {
    BackUp { repository: Some(REPOSITORY.into()), password: Some(secret(password)), ..BackUp::default() }
}

fn automatic(password: &str) -> BackUp {
    BackUp { is_automatic: Some(true), ..with(password) }
}

impl Computer {
    fn back_up(&self, ask: &BackUp) -> Result<(), Failure> {
        self.backups.back_up(ask, &self.preferences)
    }

    /// As an editor does it. The daemon looks every few seconds.
    fn edit(&self, text: &str) {
        *self.file.0.lock().unwrap() = Some(text.to_owned());
        self.preferences.look();
    }

    fn text(&self) -> String {
        self.file.0.lock().unwrap().clone().unwrap_or_default()
    }

    fn after(&self, seconds: u64) -> bool {
        self.clock.0.fetch_add(seconds * 1000, Ordering::Relaxed);
        self.backups.follow(&self.preferences)
    }

    fn view(&self) -> BackupView {
        self.backups.view(&self.preferences)
    }

    fn ids(&self, password: &str) -> Vec<(String, String)> {
        let shelf = self.backups.shelf(Some(REPOSITORY), &secret(password), &self.preferences).unwrap();
        shelf.kept.into_iter().map(|kept| (kept.id, kept.computer)).collect()
    }

    fn restore(&self, id: &str) -> Result<(), Failure> {
        self.backups.restore(Some(REPOSITORY), &secret(PASSWORD), id, &self.preferences)
    }
}

const MINE: &str = "# mine\ntext_size = 115\nfrom_the_future = 7\n\n[keys]\nsplit_right = \"cmd+shift+r\"\n";

#[test]
fn given_backup_of_one_computer_when_restoring_on_another_then_the_file_is_the_same_to_the_letter() {
    // Given
    let repository = Arc::new(Repository::default());
    computer("desk", &repository, MINE).back_up(&with(PASSWORD)).unwrap();
    let other = computer("laptop", &repository, "text_size = 150\n");

    // When
    let shelf = other.backups.shelf(Some(REPOSITORY), &secret(PASSWORD), &other.preferences).unwrap();
    other.restore("v0").unwrap();

    // Then
    let changes: Vec<_> = shelf.kept[0].changes.iter().map(|it| (it.name.as_str(), it.to.as_deref())).collect();
    assert_eq!(changes, [("text_size", Some("115")), ("keys.split_right", Some("cmd+shift+r"))]);
    assert_eq!(other.text(), MINE);
    assert_eq!(other.preferences.view().settings.text, Some(115));
    assert_eq!((other.view().is_automatic, other.view().is_behind, other.view().can_undo), (false, false, true));
}

#[test]
fn given_restored_settings_when_undoing_twice_then_the_old_ones_and_then_the_restored_ones_are_there() {
    // Given
    let repository = Arc::new(Repository::default());
    computer("desk", &repository, MINE).back_up(&with(PASSWORD)).unwrap();
    let other = computer("laptop", &repository, "# old\ntext_size = 150\n");
    other.restore("v0").unwrap();

    // When
    other.backups.undo(&other.preferences).unwrap();
    let once = other.text();
    other.backups.undo(&other.preferences).unwrap();

    // Then
    assert_eq!((once.as_str(), other.text().as_str()), ("# old\ntext_size = 150\n", MINE));
}

#[rstest]
#[case::another_password(OTHER, "", "")]
#[case::changed_file(PASSWORD, "\n", "\nAAAA")]
fn given_password_that_opens_nothing_when_restoring_or_backing_up_then_nothing_changes_and_both_sound_the_same(
    #[case] password: &str,
    #[case] from: &str,
    #[case] to: &str,
) {
    // Given
    let repository = Arc::new(Repository::default());
    computer("desk", &repository, MINE).back_up(&with(PASSWORD)).unwrap();
    let changed = repository.versions.lock().unwrap()[0].replacen(from, to, 1);
    *repository.versions.lock().unwrap() = vec![changed];
    let other = computer("laptop", &repository, "text_size = 150\n");

    // When
    let restored = other.backups.restore(Some(REPOSITORY), &secret(password), "v0", &other.preferences);
    let backed_up = other.back_up(&with(password));

    // Then
    let why = "the password does not open the backups there, or they were changed since";
    assert_eq!(restored.unwrap_err().message, why);
    assert_eq!(backed_up.unwrap_err().message, why);
    assert_eq!((other.text().as_str(), repository.count()), ("text_size = 150\n", 1));
    assert_eq!(other.view(), BackupView::default());
}

#[test]
fn given_other_computer_that_is_faster_when_backing_up_then_both_versions_are_there() {
    // Given
    let repository = Arc::new(Repository::default());
    let (desk, laptop) = (computer("desk", &repository, "text_size = 85\n"), computer("laptop", &repository, MINE));
    desk.back_up(&with(PASSWORD)).unwrap();
    desk.edit("text_size = 130\n");
    desk.back_up(&with(PASSWORD)).unwrap();
    let theirs = repository.versions.lock().unwrap().pop().unwrap();
    repository.meanwhile.lock().unwrap().push(theirs);

    // When
    laptop.back_up(&with(PASSWORD)).unwrap();

    // Then
    let expected = [("v2", "laptop"), ("v1", "desk"), ("v0", "desk")];
    assert_eq!(laptop.ids(PASSWORD), expected.map(|(id, name)| (id.to_owned(), name.to_owned())));
}

#[test]
fn given_settings_that_are_there_already_when_backing_up_then_there_is_no_new_version() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&with(PASSWORD)).unwrap();

    // When
    desk.back_up(&with(PASSWORD)).unwrap();

    // Then
    assert_eq!(repository.count(), 1);
}

#[test]
fn given_automatic_backups_when_the_user_changes_several_things_then_one_version_comes_after_the_last() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, "text_size = 85\n");
    desk.back_up(&automatic(PASSWORD)).unwrap();

    // When
    desk.edit("text_size = 100\n");
    let began = desk.after(1);
    desk.edit("text_size = 115\n");
    let changed_again = desk.after(9);
    let is_behind = desk.view().is_behind;
    let waited = desk.after(9);
    let settled = desk.after(1);
    let later = desk.after(60);

    // Then
    assert_eq!([began, changed_again, waited, settled, later], [false, false, false, true, false]);
    assert!(is_behind && !desk.view().is_behind);
    assert_eq!(repository.count(), 2);
}

#[test]
fn given_no_network_when_backing_up_by_itself_then_it_says_why_and_catches_up_later() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, "text_size = 85\n");
    desk.back_up(&automatic(PASSWORD)).unwrap();
    repository.fail(Some(PlaceError::Offline));
    desk.edit(MINE);
    desk.after(1);

    // When
    desk.after(10);
    let trouble = desk.view().trouble;
    repository.fail(None);
    let too_soon = desk.after(59);
    let caught_up = desk.after(1);

    // Then
    assert_eq!(trouble.as_deref(), Some("the repository does not answer; is there a network?"));
    assert_eq!((too_soon, caught_up, desk.view().trouble), (false, true, None));
    assert_eq!((repository.count(), desk.text().as_str()), (2, MINE));
}

#[rstest]
#[case::broken("text_size = = 1\n")]
#[case::emptied("")]
fn given_file_that_is_broken_or_empty_when_time_goes_on_then_the_last_backup_stays(#[case] text: &str) {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&automatic(PASSWORD)).unwrap();

    // When
    desk.edit(text);
    desk.after(1);
    desk.after(3600);
    let by_hand = desk.back_up(&with(PASSWORD));

    // Then
    assert!(by_hand.is_err());
    assert_eq!(repository.count(), 1);
}

#[test]
fn given_other_computer_with_a_new_password_when_backing_up_by_itself_then_it_asks_for_it_and_adds_nothing() {
    // Given
    let repository = Arc::new(Repository::default());
    let (desk, laptop) = (computer("desk", &repository, "text_size = 85\n"), computer("laptop", &repository, MINE));
    desk.back_up(&automatic(PASSWORD)).unwrap();
    laptop.back_up(&BackUp { replaces_password: true, ..with(OTHER) }).unwrap();

    // When
    desk.edit("text_size = 150\n");
    desk.after(1);
    desk.after(10);
    let count = repository.count();
    let trouble = desk.view().trouble.unwrap();
    desk.back_up(&with(OTHER)).unwrap();
    desk.edit("text_size = 175\n");
    desk.after(1);
    desk.after(10);

    // Then
    assert!(trouble.contains("give the password again"), "{trouble}");
    assert_eq!((count, repository.count(), desk.view().trouble), (2, 4, None));
    let shelf = desk.backups.shelf(None, &secret(OTHER), &desk.preferences).unwrap();
    assert_eq!((shelf.kept.len(), shelf.closed), (3, 1));
}

#[rstest]
#[case::weak(with("password1"), FailureKind::Invalid)]
#[case::none_at_all(BackUp { password: None, ..with(PASSWORD) }, FailureKind::Invalid)]
#[case::no_repository(BackUp { repository: None, ..with(PASSWORD) }, FailureKind::Invalid)]
#[case::program_as_address(BackUp { repository: Some("ext::sh -c id".into()), ..with(PASSWORD) }, FailureKind::Invalid)]
fn given_something_missing_when_setting_backups_up_then_it_is_refused_and_nothing_is_pushed(
    #[case] ask: BackUp,
    #[case] expected: FailureKind,
) {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);

    // When
    let refused = desk.back_up(&ask);

    // Then
    assert_eq!(refused.unwrap_err().kind, expected);
    assert_eq!((repository.count(), desk.view()), (0, BackupView::default()));
}

#[test]
fn given_no_keychain_when_turning_automatic_backups_on_then_it_says_so_and_by_hand_it_works() {
    // Given
    let repository = Arc::new(Repository::default());
    let keys = Keys { is_missing: true, ..Keys::default() };
    let desk = computer_with("desk", &repository, Some(MINE), keys);

    // When
    let refused = desk.back_up(&automatic(PASSWORD));
    let count = repository.count();
    let by_hand = desk.back_up(&with(PASSWORD));

    // Then
    assert!(refused.unwrap_err().message.contains("there is no keychain"));
    assert_eq!((count, by_hand, repository.count()), (0, Ok(()), 1));
}

#[test]
fn given_server_that_refuses_when_turning_automatic_backups_on_then_no_key_stays_behind() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    repository.fail(Some(PlaceError::Denied("no".into())));

    // When
    let refused = desk.back_up(&automatic(PASSWORD));

    // Then
    assert!(refused.is_err());
    assert_eq!((desk.keys.key(), desk.view()), (Ok(None), BackupView::default()));
}

#[test]
fn given_automatic_backups_when_stopping_then_the_key_is_gone_and_changes_stay_here() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, "text_size = 85\n");
    desk.back_up(&automatic(PASSWORD)).unwrap();
    let kept = desk.keys.key().unwrap().is_some();

    // When
    desk.backups.stop(false).unwrap();
    desk.edit(MINE);
    desk.after(1);
    desk.after(3600);

    // Then
    assert!(kept);
    assert_eq!((desk.keys.key(), repository.count()), (Ok(None), 1));
    assert_eq!(desk.view().repository.as_deref(), Some(REPOSITORY));
}

#[test]
fn given_backup_when_looking_at_what_is_stored_here_then_neither_the_password_nor_the_key_is_there() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);

    // When
    desk.back_up(&automatic(PASSWORD)).unwrap();

    // Then
    let stored = format!("{:?}", desk.store.load("settings_backup").unwrap());
    let told = serde_json::to_string(&desk.view()).unwrap();
    assert!(!stored.contains("otter") && !told.contains("otter"), "{stored} {told}");
    assert!(!repository.versions.lock().unwrap()[0].contains("text_size"));
    let expected = format!(
        "[(\"plan\", \"{{\\\"repository\\\":\\\"{REPOSITORY}\\\",\\\"is_automatic\\\":true,\\\"last\\\":1000000,\\\"mark\\\":{}}}\")]",
        4_149_871_467_510_507_402_u64
    );
    assert_eq!(stored, expected);
}

#[test]
fn given_backup_that_is_not_there_when_restoring_then_the_settings_stay() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&with(PASSWORD)).unwrap();
    let other = computer("laptop", &repository, "text_size = 150\n");

    // When
    let missing = other.restore("v7");

    // Then
    assert_eq!(missing.unwrap_err().kind, FailureKind::NotFound);
    assert_eq!((other.text().as_str(), other.view().can_undo), ("text_size = 150\n", false));
}
