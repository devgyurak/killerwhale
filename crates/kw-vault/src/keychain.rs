//! The key of automatic backups. It is never in a file of ours.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use kw_app::ports::Keychain;
use kw_core::backup::{Key, Recipe, Secret};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const SERVICE: &str = "killerwhale settings backup";

#[derive(Serialize, Deserialize)]
struct Written {
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    salt: String,
    key: Secret,
}

fn written(keys: &[Key]) -> Result<Zeroizing<Vec<u8>>, String> {
    let write = |key: &Key| {
        let Recipe { memory_kib, passes, lanes, salt } = key.recipe;
        let key = Secret::new(STANDARD.encode(key.bytes));
        Written { memory_kib, passes, lanes, salt: STANDARD.encode(salt), key }
    };
    let all: Vec<_> = keys.iter().map(write).collect();
    serde_json::to_vec(&all).map(Zeroizing::new).map_err(|e| e.to_string())
}

fn wrong() -> String {
    "what the keychain has is no key of killerwhale".to_owned()
}

fn read(bytes: &[u8]) -> Result<Vec<Key>, String> {
    let all: Vec<Written> = serde_json::from_slice(bytes).map_err(|_| wrong())?;
    all.iter().map(read_one).collect()
}

fn read_one(all: &Written) -> Result<Key, String> {
    let salt = STANDARD.decode(&all.salt).ok().and_then(|salt| salt.try_into().ok()).ok_or_else(wrong)?;
    let key = Zeroizing::new(STANDARD.decode(all.key.expose()).map_err(|_| wrong())?);
    let recipe = Recipe { memory_kib: all.memory_kib, passes: all.passes, lanes: all.lanes, salt };
    Ok(Key { recipe, bytes: key.as_slice().try_into().map_err(|_| wrong())? })
}

/// Which keychain is used. Tests must not touch the one of whoever runs them.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Which {
    None,
    Usual,
    File(PathBuf),
}

pub struct SystemKeychain {
    which: Which,
    home: PathBuf,
    before: Before,
}

/// Where a folder was until it was moved. It is asked every time: a folder that somebody makes in the old place later has a
/// key of its own.
type Before = fn(&Path) -> Option<PathBuf>;

fn account(home: &Path) -> String {
    home.to_string_lossy().into_owned()
}

impl SystemKeychain {
    /// `instead`: the file of another keychain, or `none`.
    pub fn new(home: &Path, before: Before, instead: Option<&str>) -> Self {
        let which = match instead {
            None => Which::Usual,
            Some(path) if cfg!(target_os = "macos") && path.starts_with('/') => Which::File(path.into()),
            Some(_) => Which::None,
        };
        Self { which, home: home.into(), before }
    }

    /// One entry for each data folder.
    fn account(&self) -> String {
        account(&self.home)
    }

    /// That of the same folder before it was moved. Its key counts until another one is kept.
    fn older(&self) -> Option<String> {
        (self.before)(&self.home).map(|home| account(&home))
    }
}

impl Keychain for SystemKeychain {
    fn keep(&self, keys: &[Key]) -> Result<(), String> {
        system::keep(&self.which, &self.account(), &written(keys)?)?;
        // The new one is found first, so one that stays does no harm.
        let _ = self.older().map(|older| system::forget(&self.which, &older));
        Ok(())
    }

    fn keys(&self) -> Result<Vec<Key>, String> {
        let of =
            |account: &str| system::key(&self.which, account)?.map_or_else(|| Ok(Vec::new()), |bytes| read(&bytes));
        let own = of(&self.account());
        let Some(older) = self.older() else { return own };
        // Both, because the first can be left from a folder of this name that is gone. Whoever asks tries them in turn.
        either(own, of(&older))
    }

    fn forget(&self) -> Result<(), String> {
        // The older one first: when the other one is gone it would count again.
        let all = self.older().into_iter().chain([self.account()]);
        all.into_iter().try_for_each(|account| system::forget(&self.which, &account))
    }
}

/// All of both. One that cannot be read does not hide the keys of the other, but is not taken for empty either.
fn either(own: Result<Vec<Key>, String>, older: Result<Vec<Key>, String>) -> Result<Vec<Key>, String> {
    match (own, older) {
        (Ok(mut all), Ok(older)) => {
            let more: Vec<_> = older.into_iter().filter(|key| !all.contains(key)).collect();
            all.extend(more);
            Ok(all)
        }
        (Ok(keys), Err(_)) | (Err(_), Ok(keys)) if !keys.is_empty() => Ok(keys),
        (Err(why), _) | (_, Err(why)) => Err(why),
    }
}

const NONE: &str = "there is no keychain";

#[cfg(target_os = "macos")]
mod system {
    use std::sync::{Mutex, PoisonError};

    use security_framework::base::{Error, Result as Outcome};
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::os::macos::passwords::find_generic_password;
    use security_framework::passwords::delete_generic_password;
    use zeroize::Zeroizing;

    use super::{NONE, SERVICE, Which};

    /// Of `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;
    /// Whether the system may ask is a setting of the whole process.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn told(error: Error) -> String {
        format!("the keychain says: {}", error.message().unwrap_or_else(|| error.code().to_string()))
    }

    fn keychain(which: &Which) -> Result<SecKeychain, String> {
        match which {
            Which::None => Err(NONE.into()),
            Which::Usual => SecKeychain::default().map_err(told),
            Which::File(path) => SecKeychain::open(path).map_err(told),
        }
    }

    /// Without a dialog of the system: nobody may be there, and it would come again and again.
    fn quietly<T>(run: impl FnOnce() -> Outcome<T>) -> Result<Option<T>, String> {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let _quiet = SecKeychain::disable_user_interaction().map_err(told)?;
        match run() {
            Ok(found) => Ok(Some(found)),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(told(e)),
        }
    }

    pub fn keep(which: &Which, account: &str, bytes: &[u8]) -> Result<(), String> {
        let keychain = keychain(which)?;
        // In its place, so that there is always one.
        let Err(why) = quietly(|| keychain.set_generic_password(SERVICE, account, bytes)) else { return Ok(()) };
        if key(which, account).is_ok() {
            return Err(why);
        }
        // One of an older version may not be readable any more. A new entry takes its place.
        forget(which, account)?;
        quietly(|| keychain.add_generic_password(SERVICE, account, bytes)).map(drop)
    }

    pub fn key(which: &Which, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        let all = [keychain(which)?];
        let found = quietly(|| find_generic_password(Some(&all), SERVICE, account))?;
        Ok(found.map(|(bytes, _)| Zeroizing::new(bytes.to_vec())))
    }

    pub fn forget(which: &Which, account: &str) -> Result<(), String> {
        match which {
            Which::None => Ok(()),
            // Also one that we may not read.
            Which::Usual => quietly(|| delete_generic_password(SERVICE, account)).map(drop),
            Which::File(_) => {
                let all = [keychain(which)?];
                let found = quietly(|| find_generic_password(Some(&all), SERVICE, account))?;
                found.into_iter().for_each(|(_, item)| item.delete());
                Ok(())
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::collections::HashMap;

    use secret_service::blocking::{Collection, SecretService};
    use secret_service::{EncryptionType, Error};
    use zeroize::Zeroizing;

    use super::{NONE, SERVICE, Which};

    fn told(error: Error) -> String {
        match error {
            Error::Locked => "the keychain is locked".into(),
            Error::Unavailable => "no program for keychains runs, such as GNOME Keyring or KWallet".into(),
            error => format!("the keychain says: {error}"),
        }
    }

    fn with<T>(which: &Which, run: impl FnOnce(&Collection<'_>) -> Result<T, Error>) -> Result<T, String> {
        if *which == Which::None {
            return Err(NONE.into());
        }
        let service = SecretService::connect(EncryptionType::Dh).map_err(told)?;
        let keychain = service.get_default_collection().map_err(told)?;
        run(&keychain).map_err(told)
    }

    fn attributes(account: &str) -> HashMap<&str, &str> {
        HashMap::from([("service", SERVICE), ("account", account)])
    }

    pub fn keep(which: &Which, account: &str, bytes: &[u8]) -> Result<(), String> {
        with(which, |keychain| {
            // The user has just asked for it, so the system may ask them.
            if keychain.is_locked()? {
                keychain.unlock()?;
            }
            keychain.create_item(SERVICE, attributes(account), bytes, true, "application/json").map(drop)
        })
    }

    /// Without a dialog of the system: nobody may be there, and it would come again and again.
    pub fn key(which: &Which, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        with(which, |keychain| {
            if keychain.is_locked()? {
                return Err(Error::Locked);
            }
            let found = keychain.search_items(attributes(account))?;
            found.first().map(|item| item.get_secret().map(Zeroizing::new)).transpose()
        })
    }

    pub fn forget(which: &Which, account: &str) -> Result<(), String> {
        if *which == Which::None {
            return Ok(());
        }
        with(which, |keychain| keychain.search_items(attributes(account))?.iter().try_for_each(|item| item.delete()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_one_account_that_cannot_be_read_when_asking_for_the_keys_then_only_those_of_the_other_one_make_up_for_it()
    {
        // Given
        let recipe = kw_core::backup::Recipe { memory_kib: 8, passes: 1, lanes: 1, salt: [7; 16] };
        let key = Key { recipe, bytes: [1; 32] };
        let locked = || Err("locked".to_owned());

        // When
        let all = [
            either(locked(), Ok(vec![key.clone()])),
            either(Ok(vec![key.clone()]), locked()),
            either(locked(), Ok(vec![])),
            either(Ok(vec![]), locked()),
        ];

        // Then
        assert_eq!(all, [Ok(vec![key.clone()]), Ok(vec![key]), locked(), locked()]);
    }
}
