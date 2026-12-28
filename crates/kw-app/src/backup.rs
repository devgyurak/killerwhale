//! Keeps encrypted copies of the settings in a git repository of the user, and brings them back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use kw_core::backup::{Backup, BackupView, Kept, Key, LONGEST_PASSWORD, Readers, Recipe, Secret, Shelf, address};
use kw_core::project::Millis;
use kw_core::settings::{Settings, differences, edited, is_alike};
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
/// For git to be gone.
const LAST_WORDS: Duration = Duration::from_secs(4);
/// How often another computer may be faster.
const TRIES: usize = 3;
/// The user often changes several things one after the other.
const SETTLES: Millis = 10_000;
const RETRY: Millis = 60_000;
const LONGEST_RETRY: Millis = 60 * RETRY;
/// A key takes a while to make, and whoever can write to the repository can make up as many salts as they like, and make each
/// take long. This is enough for a hundred of ours, about ten seconds.
const MOST_WORK: u64 = 100 * 64 * 1024 * 3;
const UNREADABLE: &str = "what was set up for the backups cannot be read; choose the repository again";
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
            PlaceError::Foreign | PlaceError::Faster => FailureKind::Conflict,
            // Only a repository without backups is `NotFound`: there a first password is chosen.
            PlaceError::Missing | PlaceError::Offline | PlaceError::Denied(_) | PlaceError::Failed(_) => {
                FailureKind::Unavailable
            }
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
        Unsealed::Foreign => PlaceError::Foreign.into(),
        Unsealed::Costly => {
            Failure::new(FailureKind::Conflict, "it would take too long to try the password on this backup")
        }
    }
}

impl Backups {
    pub fn open(ports: BackupPorts) -> Result<Self, StoreError> {
        let plan = ports.store.load(PLAN.0)?.into_iter().find(|(id, _)| id == PLAN.1);
        // The repository has all of it, but the user has to say again which one that is.
        let (plan, trouble) = match plan.map(|(_, json)| serde_json::from_str(&json)) {
            Some(Err(_)) => (None, Some(UNREADABLE.to_owned())),
            plan => (plan.and_then(Result::ok), None),
        };
        let has_copy = !ports.store.load(COPIES)?.is_empty();
        Ok(Self {
            ports,
            inner: Mutex::new(Inner { plan, has_copy, trouble, ..Inner::default() }),
            busy: Mutex::default(),
        })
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

        let versions = self.ports.place.fetch(&repository)?;
        let key = self.key_for(ask, versions.first())?;
        // Until the plan is written as well, this program can end at any time, and then goes on with one of them.
        let old_keys = if is_automatic && was_automatic { self.old_keys() } else { Vec::new() };
        if is_automatic {
            self.keep_key(ask, &key, &old_keys)?;
        }
        let pushed = self.push(&repository, ask, key.clone(), &text, versions);
        let pushed = pushed
            .and_then(|used| if is_automatic { self.keep_key(ask, &used, &old_keys).map(|()| used) } else { Ok(used) });
        // Often nobody knows whether the backup has arrived all the same. The next one takes whichever key opens the newest.
        let forget = || {
            if is_automatic && !was_automatic {
                // The backup has failed already, and that is what the user is told. A key that stays opens nothing here.
                let _ = self.ports.keychain.forget();
            }
        };
        let used = pushed.inspect_err(|_| forget())?;
        let last = Some(self.ports.clock.now());
        let kept = self.set_plan(Some(Plan { repository, is_automatic, last, mark: Some(mark(&text)) }));
        kept.inspect_err(|_| forget())?;
        if is_automatic {
            // One that stays opens nothing that it did not open before, and goes with the next one for which the user gives a password.
            let _ = self.keep_key(ask, &used, &[]);
        }
        if !is_automatic && was_automatic {
            self.ports.keychain.forget().map_err(unavailable)?;
        }
        let mut inner = lock(&self.inner);
        (inner.trouble, inner.waits, inner.failed, inner.rests_until) = (None, None, 0, 0);
        Ok(())
    }

    /// Those that cannot be read are replaced.
    fn old_keys(&self) -> Vec<Key> {
        self.ports.keychain.keys().unwrap_or_default()
    }

    /// Before the old ones, which stay until they are not needed any more.
    fn keep_key(&self, ask: &BackUp, key: &Key, old: &[Key]) -> Result<(), Failure> {
        let all: Vec<_> = std::iter::once(key).chain(old.iter().filter(|old| *old != key)).cloned().collect();
        match self.ports.keychain.keys() {
            Ok(kept) if kept == all => return Ok(()),
            // To write there the system may ask for its password, and without one of ours nobody may be there. The key was
            // found there, so there is nothing to write.
            Ok(kept) if ask.password.is_none() && kept.contains(key) => return Ok(()),
            Err(why) if ask.password.is_none() => return Err(unavailable(why)),
            _ => {}
        }
        let failed = |why| unavailable(format!("without a keychain nothing is backed up by itself: {why}"));
        self.ports.keychain.keep(&all).map_err(failed)
    }

    /// The key that also opens the newest backup, so that one password opens all of them.
    fn key_for(&self, ask: &BackUp, newest: Option<&SealedVersion>) -> Result<Key, Failure> {
        let vault = &self.ports.vault;
        let new = |password: &Secret| {
            if password.expose().len() > LONGEST_PASSWORD {
                return Err(invalid(format!("a password has {LONGEST_PASSWORD} bytes at most")));
            }
            vault.weakness(password).map_or(Ok(()), |why| Err(invalid(why)))?;
            let recipe = vault.new_recipe().map_err(unavailable)?;
            vault.key(password, &recipe).map_err(unavailable)
        };
        match (&ask.password, newest) {
            (Some(password), None) => new(password),
            (Some(password), Some(newest)) if ask.replaces_password => {
                // Nothing is added to what is not ours, or what this version does not know.
                vault.recipe(&newest.sealed).map_err(unopened)?;
                new(password)
            }
            (Some(password), Some(newest)) => {
                let recipe = vault.recipe(&newest.sealed).map_err(unopened)?;
                let key = vault.key(password, &recipe).map_err(unavailable)?;
                vault.open(&key, &newest.sealed).map_err(unopened)?;
                Ok(key)
            }
            (None, newest) => {
                let keys = self.ports.keychain.keys().map_err(unavailable)?;
                let mut why = "the password is needed";
                if newest.is_none() && keys.len() > 1 {
                    // One of them is from a change that has failed, and nothing there says which.
                    return Err(Failure::new(
                        FailureKind::NeedsPassword,
                        "no backup is there any more; give the password again",
                    ));
                }
                for key in keys {
                    match newest.map_or(Ok(()), |newest| vault.open(&key, &newest.sealed).map(drop)) {
                        Ok(()) => return Ok(key),
                        Err(Unsealed::Closed) => {
                            why = "the key in the keychain does not open the newest backup; give the password again";
                        }
                        Err(why) => return Err(unopened(why)),
                    }
                }
                Err(Failure::new(FailureKind::NeedsPassword, why))
            }
        }
    }

    /// Returns the key that the newest backup has now.
    fn push(
        &self,
        repository: &str,
        ask: &BackUp,
        mut key: Key,
        text: &str,
        mut versions: Vec<SealedVersion>,
    ) -> Result<Key, Failure> {
        let vault = &self.ports.vault;
        let backup = Backup {
            made_at: self.ports.clock.now(),
            computer: self.ports.computer.clone(),
            system: self.ports.system.clone(),
            settings: text.to_owned(),
        };
        for _ in 0..TRIES {
            let newest = versions.first();
            let known = newest.and_then(|newest| vault.open(&key, &newest.sealed).ok());
            if known.and_then(|known| Backup::read(&known)).is_some_and(|known| known.settings == text) {
                return Ok(key);
            }
            let sealed = vault.seal(&key, &backup.to_text()).map_err(unavailable)?;
            match self.ports.place.add(repository, newest.map(|newest| newest.id.as_str()), &sealed) {
                Err(PlaceError::Faster) => {
                    versions = self.ports.place.fetch(repository)?;
                    // The other computer may have another password or another salt now.
                    key = self.key_for(ask, versions.first())?;
                }
                added => return added.map(|()| key).map_err(Failure::from),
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
        let automatic = || self.plan().filter(|plan| plan.is_automatic);
        let Some(plan) = automatic() else { return false };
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
        let _busy = lock(&self.busy);
        // Turned off while something else went to the repository.
        if automatic().is_none() {
            return false;
        }
        let Err(why) = self.back_up_now(&BackUp::default(), preferences) else { return true };
        let mut inner = lock(&self.inner);
        let wait = RETRY.saturating_mul(1 << inner.failed.min(10)).min(LONGEST_RETRY);
        // It can have failed only after a long time.
        let now = self.ports.clock.now();
        (inner.failed, inner.rests_until) = (inner.failed.saturating_add(1), now.saturating_add(wait));
        let is_new = inner.trouble.as_ref() != Some(&why.message);
        inner.trouble = Some(why.message);
        is_new
    }

    /// Whether something goes to the repository or comes from there right now.
    pub fn is_busy(&self) -> bool {
        matches!(self.busy.try_lock(), Err(TryLockError::WouldBlock))
    }

    /// No git may be left behind when this program ends. A backup that was not made comes after the next start.
    pub fn end(&self) {
        self.ports.place.end();
        let until = Instant::now() + LAST_WORDS;
        while self.is_busy() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn fetched(&self, repository: &str) -> Result<Vec<SealedVersion>, Failure> {
        let versions = self.ports.place.fetch(repository)?;
        if versions.is_empty() {
            return Err(Failure::new(FailureKind::NotFound, "this repository has no backups of killerwhale"));
        }
        Ok(versions)
    }

    /// Each version with what the password makes of it.
    fn opened(&self, versions: Vec<SealedVersion>, password: &Secret) -> Vec<Opened> {
        let vault = &self.ports.vault;
        let work = |recipe: &Recipe| u64::from(recipe.memory_kib) * u64::from(recipe.passes);
        let mut recipes: Vec<_> = versions.iter().filter_map(|version| vault.recipe(&version.sealed).ok()).collect();
        // One that somebody has made to take long comes last.
        recipes.sort_by_key(|recipe| (work(recipe), recipe.salt));
        recipes.dedup();
        let mut left = MOST_WORK;
        let mut keys: HashMap<Recipe, Option<Key>> = HashMap::new();
        for recipe in recipes {
            let Some(rest) = left.checked_sub(work(&recipe)) else { break };
            left = rest;
            keys.insert(recipe, vault.key(password, &recipe).ok());
        }
        let open = |sealed: &str| {
            let key = keys.get(&vault.recipe(sealed)?).ok_or(Unsealed::Costly)?;
            let key = key.as_ref().ok_or(Unsealed::Closed)?;
            Backup::read(&vault.open(key, sealed)?).ok_or(Unsealed::Newer)
        };
        versions.into_iter().map(|version| (version.id, open(&version.sealed))).collect()
    }

    /// What can be restored. Nothing changes.
    pub fn shelf(
        &self,
        repository: Option<&str>,
        password: &Secret,
        preferences: &Preferences,
    ) -> Result<Shelf, Failure> {
        let _busy = lock(&self.busy);
        let all = self.opened(self.fetched(&self.address(repository)?)?, password);
        if all.iter().all(|(_, one)| one.is_err()) {
            // The newest one tells best what is wrong, unless somebody has put something else there.
            let mut all = all.iter().filter_map(|(_, one)| one.as_ref().err());
            let why = all.find(|why| **why != Unsealed::Foreign).unwrap_or(&Unsealed::Foreign);
            return Err(unopened(*why));
        }
        let own = preferences.text().ok().flatten().unwrap_or_default();
        let settings = preferences.view().settings;
        let closed = all.iter().filter(|(_, one)| one.as_ref().is_err_and(|why| *why != Unsealed::Foreign)).count();
        let kept = all.into_iter().filter_map(|(id, one)| {
            let one = one.ok()?;
            let theirs = Settings::read(&one.settings);
            let changes = theirs.as_ref().map(|(theirs, _)| differences(&settings, theirs)).unwrap_or_default();
            // The own file with only these changes.
            let like = theirs.as_ref().ok().and_then(|(theirs, _)| edited(&own, &settings, theirs).ok());
            Some(Kept {
                id,
                made_at: one.made_at,
                computer: one.computer,
                system: one.system,
                differs_elsewhere: like.is_none_or(|like| !is_alike(&like, &one.settings)),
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
        let mut versions = self.fetched(&repository)?;
        let newest = versions.first().is_some_and(|newest| newest.id == id);
        versions.retain(|version| version.id == id);
        let found = self.opened(versions, password).pop();
        let (_, found) = found.ok_or_else(|| Failure::new(FailureKind::NotFound, "there is no such backup"))?;
        let found = found.map_err(unopened)?;
        self.put_in_place(Some(&found.settings), preferences)?;
        // Not automatic: that needs the key in the keychain, which nobody has asked for.
        let plan = self.plan().filter(|plan| plan.repository == repository);
        if self.plan().is_none() || plan.is_some() {
            let plan = plan.unwrap_or(Plan { repository, ..Plan::default() });
            // An older one becomes the newest with the next backup.
            let known =
                if newest { (Some(found.made_at), Some(mark(&found.settings))) } else { (plan.last, plan.mark) };
            self.set_plan(Some(Plan { last: known.0, mark: known.1, ..plan }))?;
            // Which repository it is, is known again.
            lock(&self.inner).trouble.take_if(|why| why == UNREADABLE);
        }
        Ok(())
    }

    fn put_in_place(&self, text: Option<&str>, preferences: &Preferences) -> Result<(), Failure> {
        let store = &self.ports.store;
        let ids = store.load(COPIES).map_err(|e| unavailable(e.to_string()))?;
        let mut ids: Vec<_> = ids.into_iter().map(|(id, _)| id).collect();
        ids.sort();
        let last = ids.last().and_then(|last| last.parse::<Millis>().ok()).unwrap_or_default();
        // Of a fixed length, so that they are in the order of time. The same one for each try: what counts is what was
        // there right before the last.
        let id = format!("{:020}", self.ports.clock.now().max(last + 1));
        let replaced = preferences.replace(text, |before| {
            let copy = Copy { text: before.map(str::to_owned) };
            let json = serde_json::to_string(&copy).map_err(|e| e.to_string())?;
            store.commit(&[Change::Put { kind: COPIES, id: id.clone(), json }]).map_err(|e| e.to_string())
        });
        let old = ids.iter().rev().skip(MOST_COPIES - 1).cloned().map(|id| Change::Delete { kind: COPIES, id });
        let needless = match &replaced {
            Ok(()) => old.collect(),
            Err(_) => vec![Change::Delete { kind: COPIES, id }],
        };
        // One copy too many does no harm.
        let _ = store.commit(&needless);
        lock(&self.inner).has_copy = !store.load(COPIES).is_ok_and(|all| all.is_empty());
        replaced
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
        self.put_in_place(copy.text.as_deref(), preferences)?;
        // It is in the file now. When it stays, undoing once more only finds one copy too many.
        let _ = store.commit(&[Change::Delete { kind: COPIES, id }]);
        Ok(())
    }
}
