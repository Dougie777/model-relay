//! Persistent worker-server registry.
//!
//! Records every worker server that has ever registered with this relay,
//! per owner, so the owner dashboard can count the servers an owner owns
//! even while they are offline (in-memory worker state is lost on relay
//! restart; this file survives it).
//!
//! Structure (data/worker_registry.json, env override
//! RELAY_WORKER_REGISTRY_FILE):
//!
//! ```text
//! {"owners": {"<owner>": {"<server_name>": {"first_seen": ts, "last_seen": ts}}}}
//! ```
//!
//! A missing file is an empty registry, never an error. Every persisted
//! field is `#[serde(default)]` so old/absent/partial files load fine.
//! Writes are atomic (tmp+rename, 0600), mirroring ledger.rs / abuse.rs.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// One server's registration record for an owner.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ServerRecord {
    /// Epoch seconds of the first registration ever seen.
    #[serde(default)]
    pub first_seen: f64,
    /// Epoch seconds of the most recent registration.
    #[serde(default)]
    pub last_seen: f64,
}

/// Persisted shape: {"owners": {"<owner>": {"<server_name>": record}}}.
#[derive(Debug, Default, Serialize, Deserialize)]
struct RegistryData {
    #[serde(default)]
    owners: HashMap<String, HashMap<String, ServerRecord>>,
}

#[derive(Default)]
struct Inner {
    data: RegistryData,
    dirty: bool,
}

/// Persistent registry of worker servers, keyed owner -> server name.
pub struct WorkerRegistryStore {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl WorkerRegistryStore {
    /// Open (or create) the registry at `path`. A missing (or empty) file
    /// loads as an empty registry; the file is written on first change.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        let path = path.as_ref().to_path_buf();
        let store = Self { path: path.clone(), inner: Mutex::new(Inner::default()) };
        if path.exists() {
            let text = fs::read_to_string(&path)?;
            //serde-default everywhere: absent/legacy fields load as empty,
            //and unparseable content degrades to an empty registry (the
            //registry is rebuildable from live traffic, never a source of
            //truth worth crashing the relay over).
            let data: RegistryData = serde_json::from_str(text.trim()).unwrap_or_default();
            *store.lock() = Inner { data, dirty: false };
        }
        Ok(store)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Record that `name` registered for `owner` at epoch seconds `ts`:
    /// upsert by (owner, server name). `first_seen` keeps the earliest
    /// timestamp ever recorded; `last_seen` is always `ts`. Marks dirty
    /// and saves (save errors ignored — best-effort telemetry).
    pub fn note(&self, owner: &str, name: &str, ts: f64) {
        let mut inner = self.lock();
        let entry = inner
            .data
            .owners
            .entry(owner.to_string())
            .or_default()
            .entry(name.to_string())
            .or_insert_with(|| ServerRecord { first_seen: ts, last_seen: ts });
        if ts < entry.first_seen {
            entry.first_seen = ts;
        }
        entry.last_seen = ts;
        inner.dirty = true;
        let _ = self.save(&inner);
    }

    /// Distinct server names registered by `owner` (0 for unknown owners).
    pub fn owned_servers(&self, owner: &str) -> usize {
        self.lock()
            .data
            .owners
            .get(owner)
            .map(|servers| servers.len())
            .unwrap_or(0)
    }

    /// Full snapshot for tests: owner -> server name -> record.
    pub fn snapshot(&self) -> HashMap<String, HashMap<String, ServerRecord>> {
        self.lock()
            .data
            .owners
            .iter()
            .map(|(owner, servers)| (owner.clone(), servers.clone()))
            .collect()
    }

    fn save(&self, inner: &Inner) -> Result<(), std::io::Error> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let text = serde_json::to_string_pretty(&inner.data)?;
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
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_path(name: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir()
            .join(format!("worker-registry-test-{name}-{}-{n}.json", std::process::id()))
    }

    #[test]
    fn open_missing_file_is_empty_registry() {
        let path = temp_path("missing");
        let store = WorkerRegistryStore::open(&path).unwrap();
        assert_eq!(store.owned_servers("doug"), 0);
        assert!(store.snapshot().is_empty());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn note_creates_then_updates() {
        let path = temp_path("note");
        let store = WorkerRegistryStore::open(&path).unwrap();
        store.note("doug", "amanda", 100.0);
        store.note("doug", "x570", 200.0);
        assert_eq!(store.owned_servers("doug"), 2);
        // Re-noting an existing server updates last_seen, keeps first_seen.
        store.note("doug", "amanda", 300.0);
        assert_eq!(store.owned_servers("doug"), 2);
        let snap = store.snapshot();
        let amanda = &snap["doug"]["amanda"];
        assert!((amanda.first_seen - 100.0).abs() < 1e-9);
        assert!((amanda.last_seen - 300.0).abs() < 1e-9);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn first_seen_preserved_across_updates() {
        let path = temp_path("first");
        let store = WorkerRegistryStore::open(&path).unwrap();
        store.note("o", "s", 500.0);
        store.note("o", "s", 400.0); // out-of-order earlier arrival
        let snap = store.snapshot();
        assert!((snap["o"]["s"].first_seen - 400.0).abs() < 1e-9);
        assert!((snap["o"]["s"].last_seen - 400.0).abs() < 1e-9);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn owned_servers_counts_distinct_names() {
        let path = temp_path("distinct");
        let store = WorkerRegistryStore::open(&path).unwrap();
        store.note("alice", "box-1", 1.0);
        store.note("alice", "box-2", 2.0);
        store.note("alice", "box-1", 3.0); // same name again: not distinct
        store.note("bob", "laptop", 4.0);
        assert_eq!(store.owned_servers("alice"), 2);
        assert_eq!(store.owned_servers("bob"), 1);
        assert_eq!(store.owned_servers("carol"), 0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn reload_from_disk_roundtrip() {
        let path = temp_path("roundtrip");
        {
            let store = WorkerRegistryStore::open(&path).unwrap();
            store.note("doug", "amanda", 1.5);
            store.note("doug", "london", 2.5);
            store.note("alice", "box", 3.5);
        }
        let store = WorkerRegistryStore::open(&path).unwrap();
        assert_eq!(store.owned_servers("doug"), 2);
        assert_eq!(store.owned_servers("alice"), 1);
        assert_eq!(store.owned_servers("carol"), 0);
        let snap = store.snapshot();
        assert!((snap["doug"]["london"].first_seen - 2.5).abs() < 1e-9);
        assert!((snap["alice"]["box"].last_seen - 3.5).abs() < 1e-9);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn partial_file_loads_with_defaults() {
        // A file missing fields (older/partial build) still loads.
        let path = temp_path("partial");
        std::fs::write(&path, r#"{"owners":{"doug":{"amanda":{}}}}"#).unwrap();
        let store = WorkerRegistryStore::open(&path).unwrap();
        assert_eq!(store.owned_servers("doug"), 1);
        let snap = store.snapshot();
        assert_eq!(snap["doug"]["amanda"].first_seen, 0.0);
        assert_eq!(snap["doug"]["amanda"].last_seen, 0.0);
        let _ = fs::remove_file(&path);
    }
}
