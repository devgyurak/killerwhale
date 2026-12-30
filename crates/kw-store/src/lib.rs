//! Stores JSON documents in SQLite, and settings in a file the user can edit.

mod text;

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use kw_app::ports::{Change, Store, StoreError};
use kw_core::moving::relocated;
use rusqlite::{Connection, TransactionBehavior};

pub use text::TextFile;

/// Version of the on-disk format. Files with a newer version are not opened.
const SCHEMA_VERSION: u32 = 1;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub struct SqliteStore {
    connection: Mutex<Connection>,
}

fn unavailable(error: rusqlite::Error) -> StoreError {
    StoreError::Unavailable(error.to_string())
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let mut connection = Connection::open(path).map_err(unavailable)?;
        connection.busy_timeout(BUSY_TIMEOUT).map_err(unavailable)?;
        connection.pragma_update(None, "journal_mode", "WAL").map_err(unavailable)?;
        connection.pragma_update(None, "synchronous", "FULL").map_err(unavailable)?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(unavailable)?;
        let found: u32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0)).map_err(unavailable)?;
        if found > SCHEMA_VERSION {
            return Err(StoreError::TooNew { found, supported: SCHEMA_VERSION });
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS document (
                kind TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (kind, id)
            ) WITHOUT ROWID, STRICT;",
        )
        .map_err(unavailable)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION).map_err(unavailable)?;
        tx.commit().map_err(unavailable)?;
        Ok(Self { connection: Mutex::new(connection) })
    }

    /// Changes every stored path in `from` to the one in `to`, all of them or none. For before anything is loaded.
    pub fn relocate(&self, from: &Path, to: &Path) -> Result<(), StoreError> {
        let mut connection = self.lock();
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(unavailable)?;
        let all: Vec<(String, String, String)> = {
            let mut query = tx.prepare("SELECT kind, id, json FROM document").map_err(unavailable)?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).map_err(unavailable)?;
            rows.collect::<Result<_, _>>().map_err(unavailable)?
        };
        for (kind, id, json) in &all {
            if let Some(new) = relocated(json, from, to) {
                tx.execute("UPDATE document SET json = ?3 WHERE kind = ?1 AND id = ?2", (kind, id, new))
                    .map_err(unavailable)?;
            }
        }
        tx.commit().map_err(unavailable)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A dropped transaction rolls back, so the connection is still usable after a panic.
        self.connection.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Store for SqliteStore {
    fn load(&self, kind: &str) -> Result<Vec<(String, String)>, StoreError> {
        let connection = self.lock();
        let mut query = connection
            .prepare_cached("SELECT id, json FROM document WHERE kind = ?1 ORDER BY id")
            .map_err(unavailable)?;
        let rows = query.query_map([kind], |row| Ok((row.get(0)?, row.get(1)?))).map_err(unavailable)?;
        rows.collect::<Result<_, _>>().map_err(unavailable)
    }

    fn commit(&self, changes: &[Change]) -> Result<(), StoreError> {
        let mut connection = self.lock();
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(unavailable)?;
        for change in changes {
            match change {
                Change::Put { kind, id, json } => tx.execute(
                    "INSERT INTO document (kind, id, json) VALUES (?1, ?2, ?3)
                     ON CONFLICT (kind, id) DO UPDATE SET json = excluded.json",
                    (kind, id, json),
                ),
                Change::Delete { kind, id } => {
                    tx.execute("DELETE FROM document WHERE kind = ?1 AND id = ?2", (kind, id))
                }
            }
            .map_err(unavailable)?;
        }
        tx.commit().map_err(unavailable)
    }
}
