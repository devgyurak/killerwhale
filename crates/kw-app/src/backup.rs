//! Keeps encrypted copies of the settings in a git repository of the user, and brings them back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kw_core::backup::{Backup, BackupView, Kept, Key, Readers, Recipe, Secret, Shelf, address};
use kw_core::project::Millis;
use kw_core::settings::{Settings, differences};
use serde::{Deserialize, Serialize};

use crate::api::{Failure, FailureKind};
use crate::ports::{
    Audience, BackupPlace, Change, Clock, Keychain, PlaceError, SealedVersion, Store, StoreError, Unsealed, Vault,
};
use crate::settings::Preferences;

const PLAN: (&str, &str) = ("settings_backup", "plan");
/// What was in the file before others were restored, by the time.
const COPIES: &str = "settings_copy";
const MOST_COPIES: usize = 10;
/// How often another computer may be faster.
const TRIES: usize = 3;
/// The user often changes several things one after the other.
const SETTLES: Millis = 10_000;
const RETRY: Millis = 60_000;
const LONGEST_RETRY: Millis = 60 * RETRY;
/// Each salt takes a while to try, and whoever can write to the repository can make up as many as they like.
const MOST_RECIPES: usize = 4;
const CLOSED: &str = "the password does not open the backups there, or they were changed since";

/// What the user has set up here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Plan {
    repository: String,
    is_automatic: bool,
    last: Option<Millis>,
    /// Of the text in the last backup, or in the one that was restored.
    mark: Option<u64>,
}

/// The id of a version, with what the password makes of it.
type Opened = (String, Result<Backup, Unsealed>);

#[derive(Serialize, Deserialize)]
struct Copy {
    text: Option<String>,
}

pub struct BackupPorts {
    pub store: Arc<dyn Store>,
    pub clock: Arc<dyn Clock>,
    pub vault: Arc<dyn Vault>,
    pub keychain: Arc<dyn Keychain>,
    pub place: Arc<dyn BackupPlace>,
    pub audience: Arc<dyn Audience>,
    /// The name of this computer, only for the inside of a backup.
    pub computer: String,
    /// `macos` or `linux`.
    pub system: String,
}

/// What the user asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackUp {
    /// None is the one that is set up.
    pub repository: Option<String>,
    /// None takes the key in the keychain.
    pub password: Option<Secret>,
    /// Whether later changes are backed up without being asked. None leaves it as it is.
    pub is_automatic: Option<bool>,
    /// From now on another password counts than for the backups there.
    pub replaces_password: bool,
}

#[derive(Default)]
struct Inner {
    plan: Option<Plan>,
    has_copy: bool,
    trouble: Option<String>,
    /// A text that was not backed up yet, and since when it is so.
    waits: Option<(u64, Millis)>,
    /// How many times it has failed one after the other, and when it is tried again.
    failed: u32,
    rests_until: Millis,
}

pub struct Backups {
    ports: BackupPorts,
    inner: Mutex<Inner>,
    /// Held while something goes to the repository or comes from there. It takes as long as the network does.
    busy: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn invalid(why: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Invalid, why)
}

fn unavailable(why: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Unavailable, why)
}

fn mark(text: &str) -> u64 {
    // FNV-1a. It is kept, so it has to be the same in every version.
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |sum, byte| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

impl From<PlaceError> for Failure {
    fn from(e: PlaceError) -> Self {
        let kind = match e {
            PlaceError::Missing => FailureKind::NotFound,
            PlaceError::Foreign | PlaceError::Faster => FailureKind::Conflict,
            PlaceError::Offline | PlaceError::Denied(_) | PlaceError::Failed(_) => FailureKind::Unavailable,
        };
        Self::new(kind, e.to_string())
    }
}

fn unopened(why: Unsealed) -> Failure {
    match why {
        Unsealed::Closed => Failure::new(FailureKind::Conflict, CLOSED),
        Unsealed::Newer => {
            Failure::new(FailureKind::Conflict, "a newer killerwhale has made this backup; update first")
        }
        Unsealed::Foreign => Failure::new(FailureKind::Conflict, "this is no backup of killerwhale"),
    }
}

impl Backups {
    pub fn open(ports: BackupPorts) -> Result<Self, StoreError> {
        let plan = ports.store.load(PLAN.0)?.into_iter().find(|(id, _)| id == PLAN.1);
        // One that cannot be read is as if none was set up: the user is asked again, and the repository has all of it.
        let plan = plan.and_then(|(_, json)| serde_json::from_str(&json).ok());
        let has_copy = !ports.store.load(COPIES)?.is_empty();
        Ok(Self { ports, inner: Mutex::new(Inner { plan, has_copy, ..Inner::default() }), busy: Mutex::default() })
    }

    pub fn view(&self, preferences: &Preferences) -> BackupView {
        let inner = lock(&self.inner);
        let plan = inner.plan.clone();
        let now = preferences.text().ok().flatten().map(|text| mark(&text));
        BackupView {
            is_automatic: plan.as_ref().is_some_and(|plan| plan.is_automatic),
            last: plan.as_ref().and_then(|plan| plan.last),
            is_behind: plan.as_ref().is_some_and(|plan| now.is_some() && now != plan.mark),
            repository: plan.map(|plan| plan.repository),
            needs_user: inner.trouble.as_ref().is_some_and(|why| *why != PlaceError::Offline.to_string()),
            trouble: inner.trouble.clone(),
            can_undo: inner.has_copy,
        }
    }

    pub fn readers(&self, repository: &str) -> Result<Readers, Failure> {
        let address = address(repository).map_err(invalid)?;
        Ok(self.ports.audience.readers(&address))
    }

    fn set_plan(&self, plan: Option<Plan>) -> Result<(), Failure> {
        let (kind, id) = (PLAN.0, PLAN.1.to_owned());
        let change = match &plan {
            Some(plan) => {
                let json = serde_json::to_string(plan).map_err(|e| unavailable(e.to_string()))?;
                Change::Put { kind, id, json }
            }
            None => Change::Delete { kind, id },
        };
        self.ports.store.commit(&[change]).map_err(|e| unavailable(e.to_string()))?;
        lock(&self.inner).plan = plan;
        Ok(())
    }

    fn plan(&self) -> Option<Plan> {
        lock(&self.inner).plan.clone()
    }

    /// The address that is meant, as git gets it.
    fn address(&self, repository: Option<&str>) -> Result<String, Failure> {
        match repository {
            Some(repository) => address(repository).map_err(invalid),
            None => self.plan().map(|plan| plan.repository).ok_or_else(|| invalid("no repository is set up yet")),
        }
    }

    pub fn back_up(&self, ask: &BackUp, preferences: &Preferences) -> Result<(), Failure> {
        let _busy = lock(&self.busy);
        self.back_up_now(ask, preferences)
    }

    fn back_up_now(&self, ask: &BackUp, preferences: &Preferences) -> Result<(), Failure> {
        let repository = self.address(ask.repository.as_deref())?;
        let text = preferences.text().map_err(|why| unavailable(format!("the settings cannot be read: {why}")))?;
        let text = text.filter(|text| !text.trim().is_empty());
        let text = text.ok_or_else(|| invalid("there is nothing to back up: no setting was changed yet"))?;
        let before = self.plan();
        let was_automatic = before.as_ref().is_some_and(|plan| plan.is_automatic);
        let is_automatic = ask.is_automatic.unwrap_or(was_automatic);

        let mut versions = self.ports.place.fetch(&repository)?;
        let key = self.key_for(ask, versions.first())?;
        let old_key = if is_automatic { self.keep_key(&key)? } else { None };
        let pushed = self.push(&repository, &key, &text, &mut versions);
        if let Err(why) = pushed {
            if is_automatic {
                self.take_key_back(old_key.filter(|_| was_automatic));
            }
            return Err(why);
        }
        self.set_plan(Some(Plan {
            repository,
            is_automatic,
            last: Some(self.ports.clock.now()),
            mark: Some(mark(&text)),
        }))?;
        if !is_automatic && was_automatic {
            self.ports.keychain.forget().map_err(unavailable)?;
        }
        let mut inner = lock(&self.inner);
        (inner.trouble, inner.waits, inner.failed, inner.rests_until) = (None, None, 0, 0);
        Ok(())
    }

    /// Returns the one that was there.
    fn keep_key(&self, key: &Key) -> Result<Option<Key>, Failure> {
        // One that cannot be read is replaced.
        let old = self.ports.keychain.key().ok().flatten();
        if old.as_ref() != Some(key) {
            let failed = |why| unavailable(format!("without a keychain nothing is backed up by itself: {why}"));
            self.ports.keychain.keep(key).map_err(failed)?;
        }
        Ok(old)
    }

    fn take_key_back(&self, old: Option<Key>) {
        // The backup has failed already, and that is what the user is told. A key that stays opens nothing here.
        let _ = match old {
            Some(old) => self.ports.keychain.keep(&old),
            None => self.ports.keychain.forget(),
        };
    }

    /// The key that also opens the newest backup, so that one password opens all of them.
    fn key_for(&self, ask: &BackUp, newest: Option<&SealedVersion>) -> Result<Key, Failure> {
        let vault = &self.ports.vault;
        let new = |password: &Secret| {
            vault.weakness(password).map_or(Ok(()), |why| Err(invalid(why)))?;
            let recipe = vault.new_recipe().map_err(unavailable)?;
            vault.key(password, &recipe).map_err(unavailable)
        };
        match (&ask.password, newest) {
            (Some(password), None) => new(password),
            (Some(password), Some(_)) if ask.replaces_password => new(password),
            (Some(password), Some(newest)) => {
                let recipe = vault.recipe(&newest.sealed).map_err(unopened)?;
                let key = vault.key(password, &recipe).map_err(unavailable)?;
                vault.open(&key, &newest.sealed).map_err(unopened)?;
                Ok(key)
            }
            (None, newest) => {
                let key = self.ports.keychain.key().map_err(unavailable)?;
                let key = key.ok_or_else(|| invalid("the password is needed"))?;
                if let Some(newest) = newest {
                    let other = || {
                        let why = "the key in the keychain does not open the newest backup; give the password again";
                        Failure::new(FailureKind::Conflict, why)
                    };
                    vault.open(&key, &newest.sealed).map_err(|why| match why {
                        Unsealed::Closed => other(),
                        why => unopened(why),
                    })?;
                }
                Ok(key)
            }
        }
    }

    fn push(&self, repository: &str, key: &Key, text: &str, versions: &mut Vec<SealedVersion>) -> Result<(), Failure> {
        let vault = &self.ports.vault;
        let backup = Backup {
            made_at: self.ports.clock.now(),
            computer: self.ports.computer.clone(),
            system: self.ports.system.clone(),
            settings: text.to_owned(),
        };
        for _ in 0..TRIES {
            let newest = versions.first();
            let known = newest.and_then(|newest| vault.open(key, &newest.sealed).ok());
            if known.and_then(|known| Backup::read(&known)).is_some_and(|known| known.settings == text) {
                return Ok(());
            }
            let sealed = vault.seal(key, &backup.to_text()).map_err(unavailable)?;
            match self.ports.place.add(repository, newest.map(|newest| newest.id.as_str()), &sealed) {
                Err(PlaceError::Faster) => *versions = self.ports.place.fetch(repository)?,
                added => return Ok(added?),
            }
        }
        Err(PlaceError::Faster.into())
    }

    /// Turns the automatic ones off, and forgets the key. What is in the repository stays.
    pub fn stop(&self, forgets: bool) -> Result<(), Failure> {
        let _busy = lock(&self.busy);
        let plan = self.plan().filter(|_| !forgets).map(|plan| Plan { is_automatic: false, ..plan });
        self.set_plan(plan)?;
        {
            let mut inner = lock(&self.inner);
            (inner.trouble, inner.waits) = (None, None);
        }
        // Last, because a keychain that is locked must not keep them going.
        let failed = |why| unavailable(format!("nothing is backed up by itself any more, but the key stays: {why}"));
        self.ports.keychain.forget().map_err(failed)
    }

    /// Backs changed settings up when the user wants that. Returns whether there is something new to show.
    pub fn follow(&self, preferences: &Preferences) -> bool {
        let Some(plan) = self.plan().filter(|plan| plan.is_automatic) else { return false };
        // Without a file, or with one that is broken right now, the last backup is better than another one.
        let Some(text) = preferences.text().ok().flatten().filter(|text| !text.trim().is_empty()) else { return false };
        let (now, text) = (self.ports.clock.now(), mark(&text));
        {
            let mut inner = lock(&self.inner);
            if plan.mark == Some(text) {
                inner.waits = None;
                return false;
            }
            let since = match inner.waits {
                Some((waiting, since)) if waiting == text => since,
                _ => now,
            };
            inner.waits = Some((text, since));
            if now < since.saturating_add(SETTLES) || now < inner.rests_until {
                return false;
            }
        }
        let Err(why) = self.back_up(&BackUp::default(), preferences) else { return true };
        let mut inner = lock(&self.inner);
        let wait = RETRY.saturating_mul(1 << inner.failed.min(10)).min(LONGEST_RETRY);
        (inner.failed, inner.rests_until) = (inner.failed.saturating_add(1), now.saturating_add(wait));
        let is_new = inner.trouble.as_ref() != Some(&why.message);
        inner.trouble = Some(why.message);
        is_new
    }

    /// Each version with what the password makes of it.
    fn opened(&self, repository: &str, password: &Secret) -> Result<Vec<Opened>, Failure> {
        let versions = self.ports.place.fetch(repository)?;
        if versions.is_empty() {
            return Err(Failure::new(FailureKind::NotFound, "this repository has no backups of killerwhale"));
        }
        let vault = &self.ports.vault;
        let mut keys: HashMap<Recipe, Option<Key>> = HashMap::new();
        let mut open = |sealed: &str| {
            let recipe = vault.recipe(sealed)?;
            if !keys.contains_key(&recipe) && keys.len() < MOST_RECIPES {
                keys.insert(recipe, vault.key(password, &recipe).ok());
            }
            let key = keys.get(&recipe).and_then(Option::as_ref).ok_or(Unsealed::Closed)?;
            Backup::read(&vault.open(key, sealed)?).ok_or(Unsealed::Newer)
        };
        let all: Vec<_> = versions.into_iter().map(|version| (version.id, open(&version.sealed))).collect();
        // The newest one tells best what is wrong.
        match all.first() {
            Some((_, Err(why))) if all.iter().all(|(_, one)| one.is_err()) => Err(unopened(*why)),
            _ => Ok(all),
        }
    }

    /// What can be restored. Nothing changes.
    pub fn shelf(
        &self,
        repository: Option<&str>,
        password: &Secret,
        preferences: &Preferences,
    ) -> Result<Shelf, Failure> {
        let _busy = lock(&self.busy);
        let all = self.opened(&self.address(repository)?, password)?;
        let own = preferences.text().ok().flatten().unwrap_or_default();
        let settings = preferences.view().settings;
        let closed = all.iter().filter(|(_, one)| one.is_err()).count();
        let kept = all.into_iter().filter_map(|(id, one)| {
            let one = one.ok()?;
            let theirs = Settings::read(&one.settings);
            let changes = theirs.as_ref().map(|(theirs, _)| differences(&settings, theirs)).unwrap_or_default();
            Some(Kept {
                id,
                made_at: one.made_at,
                computer: one.computer,
                system: one.system,
                differs_elsewhere: changes.is_empty() && one.settings != own,
                is_readable: theirs.is_ok(),
                changes,
            })
        });
        Ok(Shelf { kept: kept.collect(), closed })
    }

    /// Takes the settings of a version. Those from now are kept, so that it can be undone.
    pub fn restore(
        &self,
        repository: Option<&str>,
        password: &Secret,
        id: &str,
        preferences: &Preferences,
    ) -> Result<(), Failure> {
        let _busy = lock(&self.busy);
        let repository = self.address(repository)?;
        let all = self.opened(&repository, password)?;
        let newest = all.first().is_some_and(|(newest, _)| newest == id);
        let found = all.into_iter().find(|(one, _)| one == id);
        let (_, found) = found.ok_or_else(|| Failure::new(FailureKind::NotFound, "there is no such backup"))?;
        let found = found.map_err(unopened)?;
        self.put_in_place(&found.settings, preferences)?;
        // Not automatic: that needs the key in the keychain, which nobody has asked for.
        let plan = self.plan().filter(|plan| plan.repository == repository);
        if self.plan().is_none() || plan.is_some() {
            let plan = plan.unwrap_or(Plan { repository, ..Plan::default() });
            // An older one becomes the newest with the next backup.
            let known =
                if newest { (Some(found.made_at), Some(mark(&found.settings))) } else { (plan.last, plan.mark) };
            self.set_plan(Some(Plan { last: known.0, mark: known.1, ..plan }))?;
        }
        Ok(())
    }

    fn put_in_place(&self, text: &str, preferences: &Preferences) -> Result<(), Failure> {
        let store = &self.ports.store;
        preferences.replace(text, |before| {
            let mut ids: Vec<_> =
                store.load(COPIES).map_err(|e| e.to_string())?.into_iter().map(|(id, _)| id).collect();
            ids.sort();
            let last = ids.last().and_then(|last| last.parse::<Millis>().ok()).unwrap_or_default();
            // Of a fixed length, so that they are in the order of time.
            let id = format!("{:020}", self.ports.clock.now().max(last + 1));
            let copy = Copy { text: before.map(str::to_owned) };
            let json = serde_json::to_string(&copy).map_err(|e| e.to_string())?;
            let old = ids.iter().rev().skip(MOST_COPIES - 1).cloned();
            let mut changes: Vec<_> = old.map(|id| Change::Delete { kind: COPIES, id }).collect();
            changes.push(Change::Put { kind: COPIES, id, json });
            store.commit(&changes).map_err(|e| e.to_string())
        })?;
        lock(&self.inner).has_copy = !store.load(COPIES).is_ok_and(|all| all.is_empty());
        Ok(())
    }

    /// Brings back what was there before the last time that settings were restored. Doing it again takes that back.
    pub fn undo(&self, preferences: &Preferences) -> Result<(), Failure> {
        let _busy = lock(&self.busy);
        let store = &self.ports.store;
        let mut all = store.load(COPIES).map_err(|e| unavailable(e.to_string()))?;
        all.sort();
        let nothing = || Failure::new(FailureKind::NotFound, "nothing was restored here");
        let (id, json) = all.pop().ok_or_else(nothing)?;
        let copy: Copy = serde_json::from_str(&json).map_err(|e| unavailable(format!("the copy is broken: {e}")))?;
        self.put_in_place(&copy.text.unwrap_or_default(), preferences)?;
        // It is in the file now. When it stays, undoing once more only finds one copy too many.
        let _ = store.commit(&[Change::Delete { kind: COPIES, id }]);
        Ok(())
    }
}
