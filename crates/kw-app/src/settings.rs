//! Keeps to `settings.toml`, which the user edits as well.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::settings::{AgentCare, FILE, Problem, Settings, edited};

use crate::api::{Failure, FailureKind, SettingsView};
use crate::ports::{Change, SettingsFile, Store, StoreError, Unwritten};
use crate::ui;

/// How often somebody else may save the file while we change it.
const TRIES: usize = 3;
/// Where versions before the file kept what is done around agents, each as the only one of its kind.
const WATCHES: (&str, &str) = ("radar", "mode");
const GOES_ON: (&str, &str) = ("comebacks", "own");
const AWAKE: (&str, &str) = ("awake", "mode");

fn stored<T: serde::de::DeserializeOwned>(
    store: &dyn Store,
    (kind, id): (&str, &str),
) -> Result<Option<T>, StoreError> {
    let all = store.load(kind)?;
    Ok(all.iter().find(|(own, _)| own == id).and_then(|(_, json)| serde_json::from_str(json).ok()))
}

/// What versions before the file kept in the database.
fn stored_care(store: &dyn Store) -> Result<AgentCare, StoreError> {
    let usual = AgentCare::default();
    Ok(AgentCare {
        watches: stored(store, WATCHES)?.unwrap_or(usual.watches),
        goes_on: stored(store, GOES_ON)?,
        awake: stored(store, AWAKE)?.unwrap_or(usual.awake),
        adds_hooks: usual.adds_hooks,
    })
}

pub struct Preferences {
    file: Arc<dyn SettingsFile>,
    known: Mutex<Known>,
}

struct Known {
    /// None when there is no file. The error says why it cannot be read.
    text: Result<Option<String>, String>,
    /// While the file cannot be read, those before that.
    settings: Settings,
    problems: Vec<Problem>,
    is_readable: bool,
    revision: u64,
}

impl Known {
    fn take(&mut self, text: Result<Option<String>, String>) {
        self.revision += 1;
        let read = match &text {
            Ok(text) => Settings::read(text.as_deref().unwrap_or_default()),
            Err(why) => Err(Problem { line: None, why: why.clone() }),
        };
        self.text = text;
        self.is_readable = read.is_ok();
        self.problems = match read {
            Ok((settings, problems)) => {
                self.settings = settings;
                problems
            }
            Err(why) => vec![why],
        };
    }
}

impl Preferences {
    /// `store` has what versions before the file kept with the window.
    pub fn open(file: Arc<dyn SettingsFile>, store: &dyn Store) -> Self {
        let mut known = Known {
            text: Ok(None),
            settings: Settings::default(),
            problems: Vec::new(),
            is_readable: true,
            revision: 0,
        };
        known.take(file.read());
        let new = Self { file, known: Mutex::new(known) };
        if new.known().text == Ok(None)
            && let Some(old) = ui::stored(store).and_then(|json| Settings::of_window(&json))
        {
            new.take_over(&old);
        }
        // What cannot be read now may be read the next time, so it stays.
        let Ok(agents) = stored_care(store) else { return new };
        if agents == AgentCare::default() || new.take_over(&Settings { agents, ..Settings::default() }) {
            let gone = [WATCHES, GOES_ON, AWAKE].map(|(kind, id)| Change::Delete { kind, id: id.into() });
            // Otherwise they are taken over once more the next time.
            let _ = store.commit(&gone);
        }
        new
    }

    /// Writes what an older version kept elsewhere into the file. False when that is not possible.
    fn take_over(&self, old: &Settings) -> bool {
        let usual = Settings::default();
        let is_written = self.change(&usual, old).is_ok();
        if !is_written {
            // They count at least while this daemon runs.
            let mut known = self.known();
            known.settings = known.settings.with_changes(&usual, old);
        }
        is_written
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> SettingsView {
        let known = self.known();
        SettingsView {
            settings: known.settings.clone(),
            problems: known.problems.iter().map(ToString::to_string).collect(),
            is_readable: known.is_readable,
            file: self.file.path().display().to_string(),
            revision: known.revision,
        }
    }

    /// Looks whether somebody else has changed the file. Returns whether there is something new.
    pub fn look(&self) -> bool {
        self.look_in(&mut self.known())
    }

    fn look_in(&self, known: &mut Known) -> bool {
        let text = self.file.read();
        let is_new = text != known.text;
        if is_new {
            known.take(text);
        }
        is_new
    }

    /// What is in the file, to the letter. None when there is none, and an error when it cannot be read as settings.
    pub fn text(&self) -> Result<Option<String>, String> {
        let known = self.known();
        if known.is_readable {
            return known.text.clone();
        }
        Err(known.problems.first().map(ToString::to_string).unwrap_or_default())
    }

    /// Puts another text in the place of the whole file. `keep` gets what was there right before that, and when it fails
    /// nothing is written.
    pub fn replace(&self, new: Option<&str>, keep: impl Fn(Option<&str>) -> Result<(), String>) -> Result<(), Failure> {
        let failed = |why: String| Failure::new(FailureKind::Unavailable, format!("cannot replace {FILE}: {why}"));
        Settings::read(new.unwrap_or_default())
            .map_err(|why| failed(format!("the other one cannot be read: {why}")))?;
        let mut known = self.known();
        for _ in 0..TRIES {
            self.look_in(&mut known);
            let before = known.text.clone().map_err(failed)?;
            if before.as_deref() == new {
                return Ok(());
            }
            keep(before.as_deref()).map_err(failed)?;
            match self.file.write(before.as_deref(), new) {
                Ok(()) => {
                    known.take(Ok(new.map(str::to_owned)));
                    return Ok(());
                }
                Err(Unwritten::Changed) => {}
                Err(Unwritten::Failed(why)) => return Err(failed(why)),
            }
        }
        Err(failed("somebody else changes it all the time".into()))
    }

    /// Writes what differs between two settings. A file that cannot be read stays as it is.
    pub fn change(&self, from: &Settings, to: &Settings) -> Result<(), Failure> {
        let mut known = self.known();
        let failed = |why: String| Failure::new(FailureKind::Unavailable, format!("cannot change {FILE}: {why}"));
        for _ in 0..TRIES {
            self.look_in(&mut known);
            let before = known.text.clone().map_err(failed)?;
            let text = before.as_deref().unwrap_or_default();
            let new = edited(text, from, to).map_err(|why| failed(why.to_string()))?;
            if before.as_deref() == Some(&new) {
                return Ok(());
            }
            match self.file.write(before.as_deref(), Some(&new)) {
                Ok(()) => {
                    known.take(Ok(Some(new)));
                    return Ok(());
                }
                Err(Unwritten::Changed) => {}
                Err(Unwritten::Failed(why)) => return Err(failed(why)),
            }
        }
        Err(failed("somebody else changes it all the time".into()))
    }
}
