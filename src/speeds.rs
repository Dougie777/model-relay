//! Persisted per-worker speed stats: the last measured chat-job mean for
//! each worker, keyed by `owner/name`, so a worker that reconnects (or the
//! whole relay after a restart) does not go blind on speed until the next
//! chat job completes on every machine.
//!
//! The store is a small JSON map written atomically (tmp file + chmod 0600 +
//! rename), matching the availability/ledger store pattern. Missing or
//! corrupt files load as an empty store (warn, never fatal): the relay must
//! always boot even if this cache is damaged.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Default max age (seconds) of a persisted speed record when seeding a
/// freshly attached worker: 7 days. Tune via RELAY_SPEED_SEED_MAX_AGE_SECS.
pub const SEED_MAX_AGE_SECS_DEFAULT: f64 = 604_800.0;

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or_default()
}

/// Max age (seconds) for using a persisted record to seed a worker with no
/// live speed samples yet (`RELAY_SPEED_SEED_MAX_AGE_SECS`, parse f64 > 0,
/// else default 7 days).
pub fn seed_max_age_secs() -> f64 {
    std::env::var("RELAY_SPEED_SEED_MAX_AGE_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(SEED_MAX_AGE_SECS_DEFAULT)
}

/// Store key for one worker: `owner/name` (the same dedupe identity the
/// availability store uses).
pub fn worker_key(owner: &str, name: &str) -> String {
    format!("{owner}/{name}")
}

/// One persisted worker speed record: the worker's mean chat-job speed in
/// tok/s at the time it was last written.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpeedRec {
    pub tok_s: f64,
    /// Epoch-seconds when the record was written (freshness gate for seeding).
    pub at: f64,
    /// Number of chat samples the mean was computed from.
    #[serde(default)]
    pub samples: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SpeedsData {
    #[serde(default)]
    workers: BTreeMap<String, SpeedRec>,
}

#[derive(Default)]
struct Inner {
    data: BTreeMap<String, SpeedRec>,
    dirty: bool,
}

pub struct SpeedsStore {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl SpeedsStore {
    /// Open (or create-empty) the persisted speeds store. A missing file is
    /// an empty store, not an error; a corrupt/unreadable file logs a warning
    /// and also loads as an empty store.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        let path = path.as_ref().to_path_buf();
        let store = Self {
            path: path.clone(),
            inner: Mutex::new(Inner::default()),
        };
        if path.exists() {
            match fs::read_to_string(&path) {
                Ok(text) => match serde_json::from_str::<SpeedsData>(&text) {
                    Ok(data) => {
                        let mut inner = store.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.data = data.workers;
                    }
                    Err(err) => {
                        tracing::warn!(
                            "ignoring corrupt worker speeds file {}: {err}",
                            path.display()
                        );
                    }
                },
                Err(err) => {
                    tracing::warn!(
                        "ignoring unreadable worker speeds file {}: {err}",
                        path.display()
                    );
                }
            }
        }
        Ok(store)
    }

    /// Latest persisted record for a worker, if any.
    pub fn get(&self, key: &str) -> Option<SpeedRec> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.data.get(key).copied()
    }

    /// Upsert a worker's speed record and persist atomically.
    pub fn record(&self, key: &str, tok_s: f64, samples: usize) {
        self.record_at(key, tok_s, samples, now());
    }

    /// Upsert with an explicit timestamp (used by tests to age a record).
    pub(crate) fn record_at(&self, key: &str, tok_s: f64, samples: usize, at: f64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.data.insert(
            key.to_string(),
            SpeedRec { tok_s, at, samples: samples as u64 },
        );
        inner.dirty = true;
        self.persist_locked(&mut inner);
    }

    /// Remove a worker's record and persist. Used by the admin per-worker
    /// stats reset so a reset is not undone by the next reconnect.
    pub fn remove(&self, key: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.data.remove(key);
        inner.dirty = true;
        self.persist_locked(&mut inner);
    }

    fn persist_locked(&self, inner: &mut Inner) {
        let data = SpeedsData { workers: inner.data.clone() };
        match self.persist(&data) {
            Ok(()) => inner.dirty = false,
            Err(err) => {
                tracing::warn!(
                    "failed to persist worker speeds file {}: {err}",
                    self.path.display()
                );
            }
        }
    }

    fn persist(&self, data: &SpeedsData) -> Result<(), std::io::Error> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(data)?;
        let temporary = self.path.with_extension("tmp");
        fs::write(&temporary, text.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&temporary, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "speeds-test-{name}-{}-{}.json",
            std::process::id(),
            now() as u64
        ))
    }

    #[test]
    fn record_persists_and_reopens() {
        let path = temp_path("roundtrip");
        let _ = fs::remove_file(&path);
        {
            let store = SpeedsStore::open(&path).unwrap();
            assert!(store.get("alice/w1").is_none(), "empty store");
            store.record("alice/w1", 42.5, 3);
            let rec = store.get("alice/w1").expect("recorded");
            assert!((rec.tok_s - 42.5).abs() < 1e-9);
            assert_eq!(rec.samples, 3);
            assert!(rec.at > 0.0);
        }
        let reopened = SpeedsStore::open(&path).unwrap();
        let rec = reopened.get("alice/w1").expect("survives reopen");
        assert!((rec.tok_s - 42.5).abs() < 1e-9, "tok_s={}", rec.tok_s);
        assert_eq!(rec.samples, 3);
        // House style: persisted files are 0600.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn remove_deletes_and_persists() {
        let path = temp_path("remove");
        let _ = fs::remove_file(&path);
        let store = SpeedsStore::open(&path).unwrap();
        store.record("alice/w1", 10.0, 1);
        store.record("bob/w2", 20.0, 2);
        store.remove("alice/w1");
        assert!(store.get("alice/w1").is_none());
        assert!(store.get("bob/w2").is_some());
        let reopened = SpeedsStore::open(&path).unwrap();
        assert!(reopened.get("alice/w1").is_none(), "removal persisted");
        assert!(reopened.get("bob/w2").is_some());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn missing_file_opens_empty() {
        let path = temp_path("missing");
        let _ = fs::remove_file(&path);
        assert!(!path.exists());
        let store = SpeedsStore::open(&path).unwrap();
        assert!(store.get("alice/w1").is_none());
    }

    #[test]
    fn corrupt_file_opens_empty_without_panicking() {
        let path = temp_path("corrupt");
        fs::write(&path, b"{not valid json").unwrap();
        let store = SpeedsStore::open(&path).unwrap();
        assert!(store.get("alice/w1").is_none());
        let _ = fs::remove_file(&path);
    }
}
