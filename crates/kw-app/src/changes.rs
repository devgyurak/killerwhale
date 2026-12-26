//! Tells waiting clients that something changed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

/// A counter clients wait on. They fetch the state themselves, so many changes at once cost one refresh.
#[derive(Default)]
pub struct Changes {
    version: Mutex<u64>,
    changed: Condvar,
    waiting: AtomicUsize,
}

impl Changes {
    pub fn announce(&self) {
        *self.version.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.changed.notify_all();
    }

    pub fn version(&self) -> u64 {
        *self.version.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Is anybody waiting for a change right now?
    pub fn is_watched(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) > 0
    }

    /// Returns the current version as soon as it differs from `seen`, or after the timeout.
    pub fn wait(&self, seen: u64, timeout: Duration) -> u64 {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let version = self.version.lock().unwrap_or_else(PoisonError::into_inner);
        let waited = self.changed.wait_timeout_while(version, timeout, |version| *version == seen);
        self.waiting.fetch_sub(1, Ordering::Relaxed);
        *waited.unwrap_or_else(PoisonError::into_inner).0
    }
}
