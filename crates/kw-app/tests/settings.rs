//! Settings that the window and the user with an editor change at the same time.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]
#![allow(dead_code, reason = "shared fakes")]

mod support;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use kw_app::ports::{Change, SettingsFile, Store, StoreError, Unwritten};
use kw_app::settings::Preferences;
use kw_core::awake::AwakeMode;
use kw_core::radar::RadarMode;
use kw_core::settings::{AgentCare, Settings};
use rstest::rstest;
use support::MemoryStore;

/// A file, and what somebody else saves right before our next writing.
#[derive(Default)]
struct Shared {
    text: Mutex<Option<String>>,
    meanwhile: Mutex<Option<String>>,
    is_read_only: bool,
    writes: AtomicUsize,
}

impl Shared {
    fn with(text: &str) -> Arc<Self> {
        Arc::new(Self { text: Mutex::new(Some(text.to_owned())), ..Self::default() })
    }

    fn text(&self) -> String {
        self.text.lock().unwrap().clone().unwrap_or_default()
    }

    fn save(&self, text: &str) {
        *self.text.lock().unwrap() = Some(text.to_owned());
    }
}

impl SettingsFile for Shared {
    fn path(&self) -> &Path {
        Path::new("/data/settings.toml")
    }

    fn read(&self) -> Result<Option<String>, String> {
        Ok(self.text.lock().unwrap().clone())
    }

    fn write(&self, before: Option<&str>, new: Option<&str>) -> Result<(), Unwritten> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        if self.is_read_only {
            return Err(Unwritten::Failed("it is read-only".into()));
        }
        if let Some(theirs) = self.meanwhile.lock().unwrap().take() {
            self.save(&theirs);
        }
        let mut text = self.text.lock().unwrap();
        if text.as_deref() != before {
            return Err(Unwritten::Changed);
        }
        *text = new.map(str::to_owned);
        Ok(())
    }
}

fn sized(text: u16) -> Settings {
    Settings { text: Some(text), ..Settings::default() }
}

fn opened(file: &Arc<Shared>) -> Preferences {
    Preferences::open(file.clone(), &MemoryStore::default())
}

#[test]
fn given_choices_kept_with_the_window_when_opening_for_the_first_time_then_they_are_in_the_file_once() {
    // Given
    let store = MemoryStore::default();
    let json = r#"{"sidebar_width":280,"text":130,"edit":{"saves_alone":true}}"#.to_owned();
    store.commit(&[Change::Put { kind: "ui", id: "window".into(), json }]).unwrap();
    let file = Arc::new(Shared::default());

    // When
    let first = Preferences::open(file.clone(), &store).view();
    let taken_over = file.text();
    file.save("");
    let second = Preferences::open(file, &store).view();

    // Then
    assert!(taken_over.ends_with("\ntext_size = 130\n\n[editor]\nsave_automatically = true\n"), "{taken_over}");
    assert_eq!((first.settings.text, first.settings.edit.saves_alone), (Some(130), true));
    assert_eq!(second.settings, Settings::default());
}

/// What a version before these settings has kept.
fn older() -> MemoryStore {
    let store = MemoryStore::default();
    let put = |kind, id: &str, json: &str| Change::Put { kind, id: id.into(), json: json.into() };
    let all = [put("radar", "mode", "\"show\""), put("comebacks", "own", "false"), put("awake", "mode", "\"always\"")];
    store.commit(&all).unwrap();
    store
}

const CARE: AgentCare =
    AgentCare { watches: RadarMode::Show, goes_on: Some(false), awake: AwakeMode::Always, adds_hooks: true };

#[test]
fn given_switches_an_older_version_kept_when_opening_then_they_move_into_the_file_of_the_user_once() {
    // Given
    let store = older();
    let file = Shared::with("text_size = 115 # mine\n");

    // When
    let first = Preferences::open(file.clone(), &store).view().settings;
    let moved = file.text();
    file.save("");
    let second = Preferences::open(file, &store).view().settings;

    // Then
    let agents = "[agents]\nwatch_conflicts = \"show\"\ngo_on_after_limit = false\nstay_awake = \"always\"\n";
    assert_eq!(moved, format!("text_size = 115 # mine\n\n{agents}"));
    assert_eq!((first.text, first.agents), (Some(115), CARE));
    assert_eq!(second, Settings::default());
}

#[test]
fn given_file_nobody_may_write_when_opening_then_the_switches_of_an_older_version_count_and_are_not_lost() {
    // Given
    let store = older();
    let file = Arc::new(Shared { is_read_only: true, ..Shared::default() });

    // When
    let first = Preferences::open(file.clone(), &store).view().settings;
    let second = Preferences::open(file, &store).view().settings;

    // Then
    assert_eq!((first.agents, second.agents), (CARE, CARE));
}

#[test]
fn given_file_nobody_may_write_when_changing_or_replacing_it_then_each_is_tried_once() {
    // Given
    let file = Arc::new(Shared { is_read_only: true, ..Shared::default() });
    let preferences = opened(&file);
    let before = file.writes.load(Ordering::Relaxed);

    // When
    let changed = preferences.change(&Settings::default(), &sized(120));
    let replaced = preferences.replace(Some("text_size = 90\n"), |_| Ok(()));

    // Then
    assert!(changed.is_err() && replaced.is_err());
    assert_eq!(file.writes.load(Ordering::Relaxed) - before, 2);
}

/// Cannot read one kind the first time it is asked for it.
struct Shaky {
    store: MemoryStore,
    kind: Mutex<Option<&'static str>>,
}

impl Store for Shaky {
    fn load(&self, kind: &str) -> Result<Vec<(String, String)>, StoreError> {
        let is_now = self.kind.lock().unwrap().take_if(|own| *own == kind).is_some();
        if is_now { Err(StoreError::Unavailable("busy".into())) } else { self.store.load(kind) }
    }

    fn commit(&self, changes: &[Change]) -> Result<(), StoreError> {
        self.store.commit(changes)
    }
}

#[rstest]
#[case::the_first("radar")]
#[case::the_last("awake")]
fn given_database_that_cannot_be_read_once_when_opening_again_then_no_switch_of_an_older_version_is_lost(
    #[case] kind: &'static str,
) {
    // Given
    let store = Shaky { store: older(), kind: Mutex::new(Some(kind)) };
    let file = Arc::new(Shared::default());

    // When
    let first = Preferences::open(file.clone(), &store).view().settings;
    let second = Preferences::open(file, &store).view().settings;

    // Then
    assert_eq!((first.agents, second.agents), (AgentCare::default(), CARE));
}

#[test]
fn given_nothing_chosen_when_opening_then_agents_do_not_go_on_after_a_limit_and_no_file_is_made() {
    // Given
    let file = Arc::new(Shared::default());

    // When
    let settings = opened(&file).view().settings;

    // Then
    assert_eq!(
        settings.agents,
        AgentCare { watches: RadarMode::Tell, goes_on: None, awake: AwakeMode::Agents, adds_hooks: true }
    );
    assert_eq!(*file.text.lock().unwrap(), None);
}

#[test]
fn given_file_somebody_saves_while_the_window_changes_something_when_writing_then_both_are_in_it() {
    // Given
    let file = Shared::with("text_size = 100\n");
    let preferences = opened(&file);
    *file.meanwhile.lock().unwrap() = Some("text_size = 100 # mine\n\n[editor]\nwrap = false\n".into());

    // When
    preferences.change(&sized(100), &sized(115)).unwrap();

    // Then
    assert_eq!(file.text(), "text_size = 115 # mine\n\n[editor]\nwrap = false\n");
    let settings = preferences.view().settings;
    assert_eq!((settings.text, settings.edit.wraps), (Some(115), false));
}

#[test]
fn given_file_that_breaks_when_looking_then_the_last_settings_count_and_nothing_is_written_into_it() {
    // Given
    let file = Shared::with("text_size = 130\n");
    let preferences = opened(&file);
    let is_new_at_first = preferences.look();
    let broken = "text_size = 130\n[editor\n";
    file.save(broken);

    // When
    let is_new = preferences.look();
    let refusal = preferences.change(&sized(130), &sized(85)).unwrap_err().message;

    // Then
    let view = preferences.view();
    assert_eq!((is_new_at_first, is_new, view.is_readable), (false, true, false));
    assert_eq!(view.settings, sized(130));
    assert!(view.problems[0].starts_with("line 2: "), "{:?}", view.problems);
    assert!(refusal.starts_with("cannot change settings.toml: line 2: "), "{refusal}");
    assert_eq!(file.text(), broken);
}

#[test]
fn given_repaired_file_when_looking_again_then_it_counts() {
    // Given
    let file = Shared::with("text_size = ");
    let preferences = opened(&file);
    file.save("text_size = 85");

    // When
    let is_new = preferences.look();

    // Then
    let view = preferences.view();
    assert_eq!((is_new, view.is_readable, view.problems.len(), view.settings), (true, true, 0, sized(85)));
}
