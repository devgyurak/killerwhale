//! Settings that the window and the user with an editor change at the same time.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]
#![allow(dead_code, reason = "shared fakes")]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use kw_app::ports::{Change, SettingsFile, Store};
use kw_app::settings::Preferences;
use kw_core::settings::Settings;
use support::MemoryStore;

/// A file, and what somebody else saves right before our next writing.
#[derive(Default)]
struct Shared {
    text: Mutex<Option<String>>,
    meanwhile: Mutex<Option<String>>,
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

    fn write(&self, before: Option<&str>, new: &str) -> Result<(), String> {
        if let Some(theirs) = self.meanwhile.lock().unwrap().take() {
            self.save(&theirs);
        }
        let mut text = self.text.lock().unwrap();
        if text.as_deref() != before {
            return Err("changed".into());
        }
        *text = Some(new.to_owned());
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
