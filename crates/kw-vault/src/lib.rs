//! Seals settings with a password, and keeps the key of automatic backups in the keychain of the system.

mod keychain;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use argon2::{Algorithm, Argon2, AssociatedData, ParamsBuilder, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use kw_app::ports::{Unsealed, Vault};
use kw_core::backup::{Key, Recipe, Secret};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

pub use keychain::SystemKeychain;

const FORMAT: &str = "killerwhale settings";
const VERSION: u32 = 1;
const KDF: &str = "argon2id";
/// Mixed into every key, so that the same password elsewhere does not give the same one. It is no secret.
const PURPOSE: &[u8] = b"killerwhale settings v1";
/// About a tenth of a second here, and the same for each password that somebody tries.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const LANES: u32 = 4;
/// Whoever can write to the repository can also write these numbers. More than that is not tried.
const MOST_MEMORY_KIB: u32 = 1024 * 1024;
const MOST_PASSES: u32 = 16;
const MOST_LANES: u32 = 16;
/// On a scale to 4. Three takes more than a hundred million tries.
const STRONG: u8 = 3;
/// Longer ones take long to look at, and nobody guesses them.
const LOOKED_AT: usize = 100;

/// The first line of the file. All of it is authenticated, as it stands there.
#[derive(Debug, Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
    kdf: String,
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    salt: String,
    nonce: String,
}

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| format!("the system gives no random numbers: {e}"))?;
    Ok(bytes)
}

fn bytes<const N: usize>(text: &str) -> Option<[u8; N]> {
    STANDARD.decode(text).ok()?.try_into().ok()
}

struct Sealed<'a> {
    header: &'a str,
    recipe: Recipe,
    nonce: [u8; 12],
    text: &'a str,
}

fn parts(sealed: &str) -> Result<Sealed<'_>, Unsealed> {
    let (header, text) = sealed.split_once('\n').ok_or(Unsealed::Foreign)?;
    let read: serde_json::Value = serde_json::from_str(header).map_err(|_| Unsealed::Foreign)?;
    if read["format"] != FORMAT {
        return Err(Unsealed::Foreign);
    }
    if read["version"] != VERSION {
        return Err(Unsealed::Newer);
    }
    let read: Header = serde_json::from_value(read).map_err(|_| Unsealed::Foreign)?;
    let (Some(salt), Some(nonce)) = (bytes(&read.salt), bytes(&read.nonce)) else { return Err(Unsealed::Foreign) };
    let recipe = Recipe { memory_kib: read.memory_kib, passes: read.passes, lanes: read.lanes, salt };
    let is_fair = read.kdf == KDF
        && recipe.memory_kib <= MOST_MEMORY_KIB
        && recipe.passes <= MOST_PASSES
        && recipe.lanes <= MOST_LANES;
    if is_fair { Ok(Sealed { header, recipe, nonce, text }) } else { Err(Unsealed::Foreign) }
}

fn cipher(key: &Key) -> Aes256Gcm {
    Aes256Gcm::new(&key.bytes.into())
}

/// The format of the files, and how a password becomes a key.
pub struct PasswordVault {
    recipe: (u32, u32, u32),
}

impl Default for PasswordVault {
    fn default() -> Self {
        Self { recipe: (MEMORY_KIB, PASSES, LANES) }
    }
}

impl PasswordVault {
    /// As cheap as it can be, for tests that are about something else.
    pub fn cheap() -> Self {
        Self { recipe: (8, 1, 1) }
    }
}

impl Vault for PasswordVault {
    fn weakness(&self, password: &Secret) -> Option<String> {
        let looked_at = password.expose().char_indices().nth(LOOKED_AT).map_or(password.expose().len(), |(at, _)| at);
        let told = zxcvbn::zxcvbn(&password.expose()[..looked_at], &["seiren", "killerwhale", "settings", "backup"]);
        if u8::from(told.score()) >= STRONG {
            return None;
        }
        let why = told.feedback().and_then(|told| told.warning()).map(|why| format!(": {why}")).unwrap_or_default();
        let why = why.trim_end_matches('.');
        Some(format!("this password is too easy to guess{why}. Several words that do not belong together are better"))
    }

    fn new_recipe(&self) -> Result<Recipe, String> {
        let (memory_kib, passes, lanes) = self.recipe;
        Ok(Recipe { memory_kib, passes, lanes, salt: random()? })
    }

    fn key(&self, password: &Secret, recipe: &Recipe) -> Result<Key, String> {
        let failed = |e: argon2::Error| format!("cannot make a key: {e}");
        let mut params = ParamsBuilder::new();
        params.m_cost(recipe.memory_kib).t_cost(recipe.passes).p_cost(recipe.lanes);
        params.data(AssociatedData::new(PURPOSE).map_err(failed)?);
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params.build().map_err(failed)?);
        let mut key = Key { recipe: *recipe, bytes: [0; 32] };
        // Systems write the same letters with an accent, or in Hangul, in different ways.
        let password: Zeroizing<String> = Zeroizing::new(password.expose().nfc().collect());
        argon.hash_password_into(password.as_bytes(), &recipe.salt, &mut key.bytes).map_err(failed)?;
        Ok(key)
    }

    fn recipe(&self, sealed: &str) -> Result<Recipe, Unsealed> {
        parts(sealed).map(|parts| parts.recipe)
    }

    fn seal(&self, key: &Key, text: &str) -> Result<String, String> {
        let nonce: [u8; 12] = random()?;
        let header = Header {
            format: FORMAT.into(),
            version: VERSION,
            kdf: KDF.into(),
            memory_kib: key.recipe.memory_kib,
            passes: key.recipe.passes,
            lanes: key.recipe.lanes,
            salt: STANDARD.encode(key.recipe.salt),
            nonce: STANDARD.encode(nonce),
        };
        let header = serde_json::to_string(&header).map_err(|e| e.to_string())?;
        let payload = Payload { msg: text.as_bytes(), aad: header.as_bytes() };
        let sealed = cipher(key).encrypt(&nonce.into(), payload).map_err(|_| "cannot encrypt".to_owned())?;
        Ok(format!("{header}\n{}\n", STANDARD.encode(sealed)))
    }

    fn open(&self, key: &Key, sealed: &str) -> Result<Zeroizing<String>, Unsealed> {
        let parts = parts(sealed)?;
        let sealed = STANDARD.decode(parts.text.trim_end()).map_err(|_| Unsealed::Closed)?;
        let payload = Payload { msg: &sealed, aad: parts.header.as_bytes() };
        let text = cipher(key).decrypt(&parts.nonce.into(), payload).map_err(|_| Unsealed::Closed)?;
        String::from_utf8(text).map(Zeroizing::new).map_err(|_| Unsealed::Closed)
    }
}
