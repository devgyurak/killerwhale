//! Backups of the settings of two computers in one repository.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]
#![allow(dead_code, reason = "shared fakes")]

mod support;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use kw_app::api::{Failure, FailureKind};
use kw_app::backup::{BackUp, BackupPorts, Backups};
use kw_app::ports::{
    Audience, BackupPlace, Change, Keychain, PlaceError, SealedVersion, SettingsFile, Store, Unsealed, Unwritten, Vault,
};
use kw_app::settings::Preferences;
use kw_core::awake::AwakeMode;
use kw_core::backup::{BackupView, Key, Readers, Recipe, Secret};
use kw_core::settings::Settings;
use kw_vault::PasswordVault;
use rstest::rstest;
use support::{MemoryStore, SetClock};
use zeroize::Zeroizing;

const REPOSITORY: &str = "/srv/settings.git";
const PASSWORD: &str = "blue otter plays chess";
const OTHER: &str = "green lamp sings opera";

#[derive(Default)]
struct File(Mutex<Option<String>>, Mutex<Option<String>>);

impl SettingsFile for File {
    fn path(&self) -> &Path {
        Path::new("/data/settings.toml")
    }

    fn read(&self) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn write(&self, before: Option<&str>, new: Option<&str>) -> Result<(), Unwritten> {
        let mut text = self.0.lock().unwrap();
        // Somebody else writes right before.
        if let Some(other) = self.1.lock().unwrap().take() {
            *text = Some(other);
        }
        if text.as_deref() != before {
            return Err(Unwritten::Changed);
        }
        *text = new.map(str::to_owned);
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
    /// The computer dies while a version goes there.
    is_last: AtomicBool,
    /// Nobody hears that a version has arrived.
    is_silent: AtomicBool,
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

    fn end(&self) {}

    fn add(&self, _: &str, after: Option<&str>, sealed: &str) -> Result<(), PlaceError> {
        assert!(!self.is_last.load(Ordering::Relaxed), "the power is gone");
        let mut all = self.versions.lock().unwrap();
        all.extend(self.meanwhile.lock().unwrap().pop());
        let newest = all.len().checked_sub(1).map(|at| format!("v{at}"));
        if newest.as_deref() != after {
            return Err(PlaceError::Faster);
        }
        all.push(sealed.to_owned());
        if self.is_silent.load(Ordering::Relaxed) { Err(PlaceError::Offline) } else { Ok(()) }
    }
}

#[derive(Default)]
struct Keys {
    kept: Mutex<Vec<Key>>,
    is_missing: bool,
    /// How often it can still be read until the system locks it. To write there it would ask the user.
    reads: Mutex<Option<usize>>,
    questions: AtomicUsize,
}

impl Keychain for Keys {
    fn keep(&self, keys: &[Key]) -> Result<(), String> {
        if self.is_missing {
            return Err("there is no keychain".into());
        }
        if *self.reads.lock().unwrap() == Some(0) {
            self.questions.fetch_add(1, Ordering::Relaxed);
        }
        *self.kept.lock().unwrap() = keys.to_vec();
        Ok(())
    }

    fn keys(&self) -> Result<Vec<Key>, String> {
        let mut reads = self.reads.lock().unwrap();
        if self.is_missing || *reads == Some(0) {
            return Err("there is no keychain".into());
        }
        *reads = reads.map(|left| left - 1);
        Ok(self.kept.lock().unwrap().clone())
    }

    fn forget(&self) -> Result<(), String> {
        self.kept.lock().unwrap().clear();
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
    computer_with_vault(name, repository, text, keys, Arc::new(PasswordVault::cheap()))
}

fn computer_with_vault(
    name: &str,
    repository: &Arc<Repository>,
    text: Option<&str>,
    keys: Keys,
    vault: Arc<dyn Vault>,
) -> Computer {
    computer_on(Arc::default(), name, repository, text, keys, vault)
}

fn computer_on(
    store: Arc<MemoryStore>,
    name: &str,
    repository: &Arc<Repository>,
    text: Option<&str>,
    keys: Keys,
    vault: Arc<dyn Vault>,
) -> Computer {
    let file = Arc::new(File(Mutex::new(text.map(str::to_owned)), Mutex::default()));
    let (clock, keys) = (Arc::new(SetClock::default()), Arc::new(keys));
    clock.0.store(1_000_000, Ordering::Relaxed);
    let ports = BackupPorts {
        store: store.clone(),
        clock: clock.clone(),
        vault,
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
    let by_hand = desk.back_up(&BackUp::default()).unwrap_err().kind;
    desk.back_up(&with(OTHER)).unwrap();
    desk.edit("text_size = 175\n");
    desk.after(1);
    desk.after(10);

    // Then
    assert!(trouble.contains("give the password again"), "{trouble}");
    assert_eq!(by_hand, FailureKind::NeedsPassword);
    assert_eq!((count, repository.count(), desk.view().trouble), (2, 4, None));
    let shelf = desk.backups.shelf(None, &secret(OTHER), &desk.preferences).unwrap();
    assert_eq!((shelf.kept.len(), shelf.closed), (3, 1));
}

#[rstest]
#[case::weak(with("password1"), FailureKind::Invalid)]
#[case::none_at_all(BackUp { password: None, ..with(PASSWORD) }, FailureKind::NeedsPassword)]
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
    assert_eq!((desk.keys.keys(), desk.view()), (Ok(vec![]), BackupView::default()));
}

#[rstest]
#[case::to_another_repository("git@example.com:me/other.git")]
#[case::only_with_another_password(REPOSITORY)]
fn given_full_disk_when_moving_automatic_backups_then_they_go_on_later_where_they_were(#[case] repository: &str) {
    // Given
    let desk = computer("desk", &Arc::default(), MINE);
    desk.back_up(&automatic(PASSWORD)).unwrap();
    let before = desk.keys.keys().unwrap();
    desk.store.1.store(true, Ordering::Relaxed);
    let ask = BackUp { repository: Some(repository.into()), replaces_password: true, ..automatic(OTHER) };
    let moved = desk.back_up(&ask);
    desk.store.1.store(false, Ordering::Relaxed);

    // When
    desk.edit("text_size = 90\n");
    desk.after(1);
    desk.after(11);

    // Then
    assert!(moved.is_err());
    assert_eq!((desk.view().trouble, desk.view().repository), (None, Some(REPOSITORY.into())));
    assert!(desk.keys.keys().unwrap().contains(&before[0]));
}

#[test]
fn given_password_whose_change_has_failed_when_the_backups_are_gone_then_none_is_made_with_the_one_that_was_refused() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&automatic(PASSWORD)).unwrap();
    desk.store.1.store(true, Ordering::Relaxed);
    let moved = desk.back_up(&BackUp { replaces_password: true, ..automatic(OTHER) });
    desk.store.1.store(false, Ordering::Relaxed);
    repository.versions.lock().unwrap().clear();

    // When
    desk.edit("text_size = 90\n");
    desk.after(1);
    desk.after(11);

    // Then
    assert!(moved.is_err());
    assert_eq!((repository.count(), desk.view().needs_user), (0, true));
}

#[test]
fn given_computer_that_dies_while_backups_move_when_it_is_on_again_then_they_go_on_where_they_were() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&automatic(PASSWORD)).unwrap();
    repository.is_last.store(true, Ordering::Relaxed);
    let ask = BackUp { repository: Some("/srv/other.git".into()), replaces_password: true, ..automatic(OTHER) };
    let died = std::thread::scope(|scope| scope.spawn(|| desk.back_up(&ask)).join().is_err());
    repository.is_last.store(false, Ordering::Relaxed);

    // When
    desk.edit("text_size = 90\n");
    desk.after(1);
    desk.after(11);

    // Then
    assert!(died);
    assert_eq!((repository.count(), desk.view().trouble, desk.keys.keys().unwrap().len()), (2, None, 2));
}

#[test]
fn given_new_password_that_arrives_without_an_answer_when_time_goes_on_then_the_next_backup_needs_nobody() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&automatic(PASSWORD)).unwrap();
    repository.is_silent.store(true, Ordering::Relaxed);
    let moved = desk.back_up(&BackUp { replaces_password: true, ..automatic(OTHER) });
    repository.is_silent.store(false, Ordering::Relaxed);

    // When
    desk.edit("text_size = 90\n");
    desk.after(1);
    desk.after(11);

    // Then
    assert!(moved.is_err());
    assert_eq!((repository.count(), desk.view().trouble, desk.keys.keys().unwrap().len()), (3, None, 2));
}

#[rstest]
#[case::at_once(0)]
#[case::after_the_first_look(1)]
#[case::after_the_second_look(2)]
fn given_keychain_that_is_locked_meanwhile_when_backing_up_by_itself_then_the_system_asks_nobody(#[case] reads: usize) {
    // Given
    let desk = computer("desk", &Arc::default(), MINE);
    desk.back_up(&automatic(PASSWORD)).unwrap();
    *desk.keys.reads.lock().unwrap() = Some(reads);

    // When
    desk.edit("text_size = 90\n");
    desk.after(1);
    desk.after(11);

    // Then
    assert_eq!(desk.keys.questions.load(Ordering::Relaxed), 0);
    assert!(desk.view().trouble.is_some_and(|why| why.contains("there is no keychain")));
}

#[test]
fn given_password_that_is_too_long_when_backing_up_then_it_is_refused() {
    // Given
    let desk = computer("desk", &Arc::default(), MINE);

    // When
    let refused = desk.back_up(&with(&"blue otter ".repeat(94)));

    // Then
    assert_eq!(refused.unwrap_err().message, "a password has 1024 bytes at most");
}

#[test]
fn given_automatic_backups_when_stopping_then_the_key_is_gone_and_changes_stay_here() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, "text_size = 85\n");
    desk.back_up(&automatic(PASSWORD)).unwrap();
    let kept = !desk.keys.keys().unwrap().is_empty();

    // When
    desk.backups.stop(false).unwrap();
    desk.edit(MINE);
    desk.after(1);
    desk.after(3600);

    // Then
    assert!(kept);
    assert_eq!((desk.keys.keys(), repository.count()), (Ok(vec![]), 1));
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

/// Counts the keys, and makes none that takes long.
#[derive(Default)]
struct Counting {
    made: AtomicUsize,
}

impl Vault for Counting {
    fn weakness(&self, password: &Secret) -> Option<String> {
        PasswordVault::cheap().weakness(password)
    }

    fn new_recipe(&self) -> Result<Recipe, String> {
        PasswordVault::cheap().new_recipe()
    }

    fn key(&self, password: &Secret, recipe: &Recipe) -> Result<Key, String> {
        self.made.fetch_add(1, Ordering::Relaxed);
        if recipe.memory_kib > 8 { Err("costly".into()) } else { PasswordVault::cheap().key(password, recipe) }
    }

    fn recipe(&self, sealed: &str) -> Result<Recipe, Unsealed> {
        PasswordVault::cheap().recipe(sealed)
    }

    fn seal(&self, key: &Key, text: &str) -> Result<String, String> {
        PasswordVault::cheap().seal(key, text)
    }

    fn open(&self, key: &Key, sealed: &str) -> Result<Zeroizing<String>, Unsealed> {
        PasswordVault::cheap().open(key, sealed)
    }
}

/// What another computer has pushed with this password, without the repository.
fn pushed_by_another(password: &str) -> String {
    let repository = Arc::new(Repository::default());
    computer("laptop", &repository, "text_size = 130\n").back_up(&with(password)).unwrap();
    repository.versions.lock().unwrap().pop().unwrap()
}

#[rstest]
#[case::first_backup_of_both(false, with(PASSWORD), FailureKind::Conflict)]
#[case::replaced_there(true, with(PASSWORD), FailureKind::Conflict)]
#[case::replaced_there_while_it_runs_by_itself(true, BackUp::default(), FailureKind::NeedsPassword)]
fn given_other_computer_that_adds_one_with_another_password_meanwhile_when_backing_up_then_that_one_stays_the_newest(
    #[case] has_backup: bool,
    #[case] ask: BackUp,
    #[case] expected: FailureKind,
) {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    let before = has_backup.then(|| desk.back_up(&automatic(PASSWORD)).unwrap());
    desk.edit("text_size = 150\n");
    repository.meanwhile.lock().unwrap().push(pushed_by_another(OTHER));

    // When
    let refused = desk.back_up(&ask).unwrap_err();

    // Then
    assert_eq!(refused.kind, expected);
    assert_eq!(repository.count(), usize::from(before.is_some()) + 1);
    assert_eq!(!desk.keys.kept.lock().unwrap().is_empty(), before.is_some());
    assert_eq!(desk.ids(OTHER).len(), 1);
}

#[test]
fn given_other_computer_that_makes_the_first_backup_with_the_same_password_when_backing_up_then_one_key_opens_both() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    repository.meanwhile.lock().unwrap().push(pushed_by_another(PASSWORD));

    // When
    desk.back_up(&automatic(PASSWORD)).unwrap();

    // Then
    let salts = repository.versions.lock().unwrap().clone();
    let salts: Vec<_> = salts.iter().map(|sealed| PasswordVault::cheap().recipe(sealed).unwrap().salt).collect();
    assert_eq!((salts.len(), salts[0]), (2, salts[1]));
    assert_eq!(desk.keys.kept.lock().unwrap()[0].recipe.salt, salts[0]);
}

#[test]
fn given_password_that_was_replaced_many_times_when_listing_with_the_first_one_then_it_still_opens_its_own() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&with(PASSWORD)).unwrap();
    (0..9).for_each(|at| {
        desk.edit(&format!("text_size = {}\n", 100 + at));
        desk.back_up(&BackUp { replaces_password: true, ..with(OTHER) }).unwrap();
    });

    // When
    let shelf = desk.backups.shelf(None, &secret(PASSWORD), &desk.preferences).unwrap();

    // Then
    assert_eq!((shelf.kept.len(), shelf.closed), (1, 9));
    assert_eq!(shelf.kept[0].id, "v0");
}

#[test]
fn given_backups_that_somebody_made_to_take_long_when_listing_then_ours_come_first_and_few_of_theirs_are_tried() {
    // Given
    let repository = Arc::new(Repository::default());
    let vault = Arc::new(Counting::default());
    let desk = computer_with_vault("desk", &repository, Some(MINE), Keys::default(), vault.clone());
    desk.back_up(&with(PASSWORD)).unwrap();
    let hostile = |at: u32| {
        let recipe = Recipe { memory_kib: 1024 * 1024, passes: 16, lanes: 1, salt: [at as u8; 16] };
        PasswordVault::cheap().seal(&Key { recipe, bytes: [0; 32] }, "x").unwrap()
    };
    repository.versions.lock().unwrap().extend((0..50).map(hostile));
    vault.made.store(0, Ordering::Relaxed);

    // When
    let shelf = desk.backups.shelf(None, &secret(PASSWORD), &desk.preferences).unwrap();

    // Then
    assert_eq!((shelf.kept.len(), shelf.closed), (1, 50));
    assert_eq!(vault.made.load(Ordering::Relaxed), 2);
}

#[test]
fn given_something_else_on_top_of_the_backups_when_using_them_then_the_old_ones_come_back_and_none_is_added() {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer("desk", &repository, MINE);
    desk.back_up(&with(PASSWORD)).unwrap();
    repository.versions.lock().unwrap().push(String::new());
    desk.edit("text_size = 150\n");

    // When
    let added = [with(PASSWORD), BackUp { replaces_password: true, ..with(OTHER) }].map(|ask| desk.back_up(&ask));
    let shelf = desk.backups.shelf(None, &secret(PASSWORD), &desk.preferences).unwrap();
    let wrong = desk.backups.shelf(None, &secret(OTHER), &desk.preferences).unwrap_err();
    desk.restore("v0").unwrap();

    // Then
    assert!(added.iter().all(|added| added.as_ref().unwrap_err().message.contains("something else in it")));
    assert_eq!((shelf.kept.len(), shelf.closed, repository.count()), (1, 0, 2));
    assert!(wrong.message.contains("does not open"), "{}", wrong.message);
    assert_eq!(desk.text(), MINE);
}

#[test]
fn given_no_settings_yet_when_undoing_what_was_restored_then_there_is_no_file_again() {
    // Given
    let repository = Arc::new(Repository::default());
    computer("desk", &repository, MINE).back_up(&with(PASSWORD)).unwrap();
    let laptop = computer_with("laptop", &repository, None, Keys::default());
    laptop.restore("v0").unwrap();

    // When
    laptop.backups.undo(&laptop.preferences).unwrap();
    let after_undo = laptop.file.0.lock().unwrap().clone();
    laptop.backups.undo(&laptop.preferences).unwrap();

    // Then
    assert_eq!((after_undo, laptop.text().as_str()), (None, MINE));
}

#[test]
fn given_somebody_who_saves_the_file_while_it_is_restored_when_undoing_then_what_they_saved_is_back() {
    // Given
    let repository = Arc::new(Repository::default());
    computer("desk", &repository, MINE).back_up(&with(PASSWORD)).unwrap();
    let laptop = computer("laptop", &repository, "text_size = 100\n");
    *laptop.file.1.lock().unwrap() = Some("text_size = 150\n".to_owned());
    laptop.restore("v0").unwrap();
    let restored = laptop.text();

    // When
    laptop.backups.undo(&laptop.preferences).unwrap();

    // Then
    assert_eq!((restored.as_str(), laptop.text().as_str()), (MINE, "text_size = 150\n"));
    assert_eq!(laptop.store.load("settings_copy").unwrap().len(), 1);
}

fn silent(mut settings: Settings) -> Settings {
    settings.agents.awake = AwakeMode::Off;
    settings
}

#[rstest]
#[case::text_first(&Settings { text: Some(150), ..Settings::default() })]
#[case::table_first(&silent(Settings::default()))]
fn given_settings_that_only_killerwhale_wrote_when_listing_on_a_new_computer_then_nothing_unknown_is_told(
    #[case] first: &Settings,
) {
    // Given
    let repository = Arc::new(Repository::default());
    let desk = computer_with("desk", &repository, None, Keys::default());
    let both = silent(Settings { text: Some(150), ..Settings::default() });
    desk.preferences.change(&Settings::default(), first).unwrap();
    desk.preferences.change(first, &both).unwrap();
    desk.back_up(&with(PASSWORD)).unwrap();
    let laptop = computer_with("laptop", &repository, None, Keys::default());

    // When
    let shelf = laptop.backups.shelf(Some(REPOSITORY), &secret(PASSWORD), &laptop.preferences).unwrap();

    // Then
    assert_eq!(shelf.kept[0].summary(), "2 settings are different");
}

#[test]
fn given_plan_that_cannot_be_read_when_starting_then_the_user_is_told_that_nothing_is_backed_up() {
    // Given
    let repository = Arc::new(Repository::default());
    let store = Arc::new(MemoryStore::default());
    let json = "{not json".to_owned();
    store.commit(&[Change::Put { kind: "settings_backup", id: "plan".into(), json }]).unwrap();

    // When
    let desk = computer_on(store, "desk", &repository, Some(MINE), Keys::default(), Arc::new(PasswordVault::cheap()));

    // Then
    let view = desk.view();
    assert_eq!((view.repository, view.needs_user), (None, true));
}

#[test]
fn given_plan_that_cannot_be_read_when_restoring_then_the_repository_is_known_again() {
    // Given
    let repository = Arc::new(Repository::default());
    computer("laptop", &repository, MINE).back_up(&with(PASSWORD)).unwrap();
    let store = Arc::new(MemoryStore::default());
    let json = "{not json".to_owned();
    store.commit(&[Change::Put { kind: "settings_backup", id: "plan".into(), json }]).unwrap();
    let desk = computer_on(store, "desk", &repository, Some(MINE), Keys::default(), Arc::new(PasswordVault::cheap()));

    // When
    desk.backups.restore(Some(REPOSITORY), &secret(PASSWORD), "v0", &desk.preferences).unwrap();

    // Then
    let view = desk.view();
    assert_eq!((view.repository.as_deref(), view.trouble, view.needs_user), (Some(REPOSITORY), None, false));
}

#[rstest]
#[case::only_the_setting("text_size = 115\n", "text_size = 150\n", (1, false))]
#[case::a_remark_as_well("# mine\ntext_size = 115\n", "text_size = 150\n", (1, true))]
#[case::own_remark_that_would_go("text_size = 115\n", "# here\ntext_size = 150\n", (1, true))]
#[case::only_the_order("[agents]\ndefault = \"codex\"\n\n[keys]\n", "[keys]\n[agents]\ndefault = \"codex\"\n", (0, false))]
#[case::only_an_unknown_entry("text_size = 115\nnew = 1\n", "text_size = 115\n", (0, true))]
#[case::only_an_empty_table("text_size = 115\n\n[future]\n", "text_size = 115\n", (0, true))]
#[case::only_an_empty_table_that_is_known("text_size = 115\n\n[terminal]\n", "text_size = 115\n", (0, false))]
fn given_backup_with_differences_when_listing_then_all_of_them_are_said(
    #[case] theirs: &str,
    #[case] own: &str,
    #[case] expected: (usize, bool),
) {
    // Given
    let repository = Arc::new(Repository::default());
    computer("desk", &repository, theirs).back_up(&with(PASSWORD)).unwrap();
    let laptop = computer("laptop", &repository, own);

    // When
    let shelf = laptop.backups.shelf(Some(REPOSITORY), &secret(PASSWORD), &laptop.preferences).unwrap();

    // Then
    assert_eq!((shelf.kept[0].changes.len(), shelf.kept[0].differs_elsewhere), expected);
}
