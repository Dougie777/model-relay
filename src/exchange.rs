//! Contribution exchange ledger: records every ACTUAL member-to-member
//! exchange and computes rolling-window balances (Doug's contribution-system
//! spec, Dec 18 2026).
//!
//! When one member's node performs verified work for another, the provider's
//! balance increases by the work's credit value and the requester's balance
//! decreases by the same amount — whether the network is busy or idle.
//!
//! # Model
//!
//! ```text
//! balance(owner) = (credit value supplied as provider in window)
//!                - (credit value consumed as requester in window)
//! ```
//!
//! - The window is rolling (default 7 days, configurable via env
//!   RELAY_EXCHANGE_WINDOW_SECS or `open_with_config`). An entry that leaves
//!   the window stops contributing for BOTH its provider and its requester.
//!   Entries exactly at the window boundary still count (`>=`).
//! - Balances may be NEGATIVE (consumed more than supplied recently).
//!   Negative is not a debt: it just means there is no earned balance to
//!   spend for extra priority, and recording continues.
//! - Permanent transaction history is kept for auditing (capped at
//!   EXCHANGE_MAX_ENTRIES, pruned oldest-first). The CURRENT balance is
//!   always computed from entries inside the window; `recent` is the audit
//!   view and includes entries that fell out of the window.
//! - Legacy purchased/permanent credits are a SEPARATE system and are
//!   deliberately not referenced, converted, or merged here.
//!
//! Each completed exchange is stored as TWO entries sharing one
//! `exchange_id` (the relay lease id): a provider-side entry and a
//! requester-side entry, with equal credit values. Balance queries dedupe by
//! `exchange_id` per side, so one exchange counts exactly once on each side.
//!
//! # Reservations
//!
//! Credit reservations prevent double-spend: before credit-based work starts,
//! an estimated credit amount is held against the member's spendable balance
//! (`balance - outstanding reservations`) so concurrent requests cannot spend
//! the same balance. Settling a reservation (`settle`) never deducts again —
//! the exchange entry recorded via `record_exchange` IS the deduction.
//! Reservations for jobs that never completed are released (`release`), and
//! anything older than RESERVATION_TTL_SECS is pruned on `open()` and on
//! every `reserve()` (crash safety; relay jobs are capped at 300s).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default rolling window for balance computation: 7 days, in seconds.
pub const EXCHANGE_WINDOW_SECS_DEFAULT: f64 = 604_800.0;
/// Audit-history cap: entries beyond this are pruned oldest-first.
pub const EXCHANGE_MAX_ENTRIES: usize = 250_000;
/// Reservations older than this many seconds are considered abandoned and
/// pruned on `open()` and on every `reserve()`. Relay jobs are capped at
/// 300s, so 900s leaves generous slack for crash recovery.
pub const RESERVATION_TTL_SECS: f64 = 900.0;

/// One recorded exchange side. Every completed exchange is stored as TWO
/// entries sharing the same `exchange_id` and `credits`: one counted on the
/// provider's supply side, one on the requester's consumption side.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeEntry {
    /// Epoch seconds when the exchange happened.
    pub ts: f64,
    /// Owner whose node did the work.
    pub provider: String,
    /// Owner who consumed the work.
    pub requester: String,
    /// Credit value of the work (always positive).
    pub credits: f64,
    /// Dedupe key (the relay lease id).
    pub exchange_id: String,
}

/// A pre-work hold on a member's spendable balance (double-spend guard).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reservation {
    /// Unique reservation id.
    pub id: String,
    /// Member whose balance the reservation holds against.
    pub owner: String,
    /// Estimated credit amount held.
    pub credits: f64,
    /// Epoch seconds when the reservation was placed.
    pub ts: f64,
}

/// Outcome of [`ExchangeStore::record_exchange`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    /// Both-side entries were stored.
    Recorded,
    /// `exchange_id` was already seen: nothing recorded (replay protection).
    /// Also returned for invalid credit values (nothing stored; see
    /// [`ExchangeStats::invalid_count`]).
    Duplicate,
    /// provider == requester: no entries, no net reward, counter bumped.
    SelfService,
}

/// Counters for observability. `invalid_count` tracks record attempts whose
/// credit value was ignored (non-positive or non-finite).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ExchangeStats {
    /// Stored exchange entries (both sides of every exchange).
    pub entries: usize,
    /// Outstanding reservations.
    pub reservations: usize,
    /// Self-service (provider == requester) record attempts.
    pub self_service_count: u64,
    /// Duplicate `exchange_id` record attempts.
    pub duplicate_count: u64,
    /// Record attempts with invalid (<= 0 or non-finite) credit values.
    pub invalid_count: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct ExchangeData {
    #[serde(default)]
    entries: Vec<ExchangeEntry>,
    /// Keyed by reservation id (atomic release/settle by id).
    #[serde(default)]
    reservations: HashMap<String, Reservation>,
    #[serde(default)]
    self_service_count: u64,
    #[serde(default)]
    duplicate_count: u64,
    #[serde(default)]
    invalid_count: u64,
}

#[derive(Default)]
struct Inner {
    data: ExchangeData,
    dirty: bool,
    /// Recent exchange ids for dedupe. Not persisted; reseeded from entries
    /// on open. Bounded: when it exceeds EXCHANGE_MAX_ENTRIES it is cleared
    /// and reseeded from the ids of surviving entries. Exchange ids are lease
    /// UUIDs, so an id falling out of the reseed window and being reused is
    /// not a practical concern; the reseed keeps the set from growing past
    /// the audit-history bound without needing per-id eviction.
    seen_ids: HashSet<String>,
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or_default()
}

pub struct ExchangeStore {
    path: PathBuf,
    window_secs: f64,
    max_entries: usize,
    inner: Mutex<Inner>,
}

impl ExchangeStore {
    /// Open (or create) the ledger at `path`. The rolling window is taken
    /// from env RELAY_EXCHANGE_WINDOW_SECS when it parses as f64 > 0,
    /// otherwise EXCHANGE_WINDOW_SECS_DEFAULT. Reservations older than
    /// RESERVATION_TTL_SECS and entries over the audit cap are pruned.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        let window_secs = std::env::var("RELAY_EXCHANGE_WINDOW_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(EXCHANGE_WINDOW_SECS_DEFAULT);
        Self::open_with_config(path, window_secs, EXCHANGE_MAX_ENTRIES)
    }

    /// Explicit configuration (test hook): no env lookup.
    pub fn open_with_config(
        path: impl AsRef<Path>,
        window_secs: f64,
        max_entries: usize,
    ) -> Result<Self, std::io::Error> {
        let path = path.as_ref().to_path_buf();
        let store = Self {
            path: path.clone(),
            window_secs,
            max_entries,
            inner: Mutex::new(Inner::default()),
        };
        if path.exists() {
            let text = fs::read_to_string(&path)?;
            let mut data: ExchangeData = serde_json::from_str(&text)?;
            let mut pruned = false;
            // Crash safety: drop reservations whose job can no longer be live.
            let cutoff = now() - RESERVATION_TTL_SECS;
            let before = data.reservations.len();
            data.reservations.retain(|_, r| r.ts >= cutoff);
            if data.reservations.len() != before {
                pruned = true;
            }
            // Audit-history cap: drop oldest entries beyond the cap.
            if data.entries.len() > max_entries {
                Self::prune_entries(&mut data.entries, max_entries);
                pruned = true;
            }
            // The dedupe index is rebuilt from surviving entries (not persisted).
            let seen_ids = data
                .entries
                .iter()
                .map(|e| e.exchange_id.clone())
                .collect();
            let inner = Inner {
                data,
                dirty: false,
                seen_ids,
            };
            if pruned {
                let _ = store.save(&inner);
            }
            *store.lock() = inner;
        }
        Ok(store)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, inner: &Inner) -> Result<(), std::io::Error> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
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

    /// Drop the oldest entries until `len <= max_entries`. Entries are
    /// appended chronologically in production, but record_exchange_at can
    /// insert explicit timestamps, so sort (stably) by ts before draining.
    fn prune_entries(entries: &mut Vec<ExchangeEntry>, max_entries: usize) {
        if entries.len() <= max_entries {
            return;
        }
        entries.sort_by(|a, b| a.ts.partial_cmp(&b.ts).unwrap_or(std::cmp::Ordering::Equal));
        let excess = entries.len() - max_entries;
        entries.drain(..excess);
    }

    /// Window sums for one owner: entries with `ts >= now - window_secs`
    /// count. Each exchange contributes once per side (dedupe by exchange
    /// id), so supply and consumption never double-count.
    fn window_sums(&self, entries: &[ExchangeEntry], owner: &str, now: f64) -> (f64, f64) {
        let cutoff = now - self.window_secs;
        let mut supplied = 0.0;
        let mut consumed = 0.0;
        let mut supplied_seen: HashSet<&str> = HashSet::new();
        let mut consumed_seen: HashSet<&str> = HashSet::new();
        for e in entries {
            if e.ts < cutoff {
                continue;
            }
            if e.provider == owner && supplied_seen.insert(e.exchange_id.as_str()) {
                supplied += e.credits;
            }
            if e.requester == owner && consumed_seen.insert(e.exchange_id.as_str()) {
                consumed += e.credits;
            }
        }
        (supplied, consumed)
    }

    /// Rolling window length in seconds used for balance math.
    pub fn window_secs(&self) -> f64 {
        self.window_secs
    }

    /// Net balance for `owner` inside the rolling window: supplied - consumed.
    /// May be negative (see module docs); never treated as a debt.
    pub fn balance(&self, owner: &str) -> f64 {
        let now = now();
        let inner = self.lock();
        let (supplied, consumed) = self.window_sums(&inner.data.entries, owner, now);
        supplied - consumed
    }

    /// Balance as of an explicit `now` (tests / historical queries).
    pub fn balance_at(&self, owner: &str, now: f64) -> f64 {
        let inner = self.lock();
        let (supplied, consumed) = self.window_sums(&inner.data.entries, owner, now);
        supplied - consumed
    }

    /// Credit value of work this owner's nodes supplied, inside the window.
    pub fn supplied_in_window(&self, owner: &str) -> f64 {
        let now = now();
        let inner = self.lock();
        self.window_sums(&inner.data.entries, owner, now).0
    }

    /// Credit value of work this owner consumed, inside the window.
    pub fn consumed_in_window(&self, owner: &str) -> f64 {
        let now = now();
        let inner = self.lock();
        self.window_sums(&inner.data.entries, owner, now).1
    }

    /// Record one completed exchange: the provider's balance goes up by
    /// `credits`, the requester's goes down by the same amount. Creates BOTH
    /// a provider-side and a requester-side entry (same `exchange_id`).
    /// `provider == requester` is self-service: no entries, no net reward.
    /// A repeated `exchange_id` is a no-op (replay protection). Invalid
    /// credit values (<= 0 or non-finite) are ignored entirely and counted
    /// in ExchangeStats::invalid_count.
    pub fn record_exchange(
        &self,
        provider: &str,
        requester: &str,
        credits: f64,
        exchange_id: &str,
    ) -> RecordOutcome {
        self.record_exchange_at(provider, requester, credits, exchange_id, now())
    }

    /// [`ExchangeStore::record_exchange`] with an explicit timestamp.
    pub fn record_exchange_at(
        &self,
        provider: &str,
        requester: &str,
        credits: f64,
        exchange_id: &str,
        ts: f64,
    ) -> RecordOutcome {
        if !credits.is_finite() || credits <= 0.0 {
            // Invalid credit: store nothing, count it, and report "nothing
            // recorded" (Duplicate) without touching duplicate_count.
            let mut inner = self.lock();
            inner.data.invalid_count += 1;
            inner.dirty = true;
            let _ = self.save(&inner);
            return RecordOutcome::Duplicate;
        }
        let mut inner = self.lock();
        if inner.seen_ids.contains(exchange_id) {
            inner.data.duplicate_count += 1;
            inner.dirty = true;
            let _ = self.save(&inner);
            return RecordOutcome::Duplicate;
        }
        if provider == requester {
            inner.data.self_service_count += 1;
            inner.dirty = true;
            let _ = self.save(&inner);
            return RecordOutcome::SelfService;
        }
        // One exchange -> two entries (provider side + requester side),
        // same exchange_id, same credits.
        for _ in 0..2 {
            inner.data.entries.push(ExchangeEntry {
                ts,
                provider: provider.to_string(),
                requester: requester.to_string(),
                credits,
                exchange_id: exchange_id.to_string(),
            });
        }
        Self::prune_entries(&mut inner.data.entries, self.max_entries);
        inner.seen_ids.insert(exchange_id.to_string());
        // Bound the dedupe set: ids are bounded by entries (two per id), so
        // clear-and-reseed from surviving entries caps growth.
        if inner.seen_ids.len() > self.max_entries {
            // Collect first: borrowing inner.data.entries inside the
            // seen_ids.extend(..) call conflicts with the DerefMut borrow
            // the receiver needs (E0502 through the MutexGuard).
            let ids: Vec<String> = inner
                .data
                .entries
                .iter()
                .map(|e| e.exchange_id.clone())
                .collect();
            inner.seen_ids.clear();
            inner.seen_ids.extend(ids);
        }
        inner.dirty = true;
        let _ = self.save(&inner);
        RecordOutcome::Recorded
    }

    /// Reserve `credits` against spendable balance (balance - outstanding
    /// reservations). Prunes reservations older than RESERVATION_TTL_SECS
    /// first. `Err("insufficient_balance")` when the hold would push
    /// spendable negative; `Err("invalid_credits")` on non-positive or
    /// non-finite input (garbage in, never a hold).
    pub fn reserve(&self, owner: &str, credits: f64) -> Result<Reservation, &'static str> {
        if !credits.is_finite() || credits <= 0.0 {
            return Err("invalid_credits");
        }
        let mut inner = self.lock();
        let now = now();
        // Crash safety: stale holds (job dead, never released) free balance.
        inner
            .data
            .reservations
            .retain(|_, r| r.ts >= now - RESERVATION_TTL_SECS);
        let (supplied, consumed) = self.window_sums(&inner.data.entries, owner, now);
        let outstanding: f64 = inner
            .data
            .reservations
            .values()
            .filter(|r| r.owner == owner)
            .map(|r| r.credits)
            .sum();
        // Epsilon: float sums of clean credit values can drift by ~1e-13.
        if credits > supplied - consumed - outstanding + 1e-9 {
            return Err("insufficient_balance");
        }
        let reservation = Reservation {
            id: Uuid::new_v4().to_string(),
            owner: owner.to_string(),
            credits,
            ts: now,
        };
        inner
            .data
            .reservations
            .insert(reservation.id.clone(), reservation.clone());
        inner.dirty = true;
        let _ = self.save(&inner);
        Ok(reservation)
    }

    /// Cancel a hold (job failed or never ran). Unknown ids are a no-op.
    pub fn release(&self, reservation_id: &str) {
        self.remove_reservation(reservation_id);
    }

    /// Release a hold after actual usage was recorded via
    /// [`ExchangeStore::record_exchange`]. Deducts NOTHING here — the
    /// exchange entry is the deduction; settling only frees the reservation.
    pub fn settle(&self, reservation_id: &str) {
        self.remove_reservation(reservation_id);
    }

    fn remove_reservation(&self, reservation_id: &str) {
        let mut inner = self.lock();
        if inner.data.reservations.remove(reservation_id).is_some() {
            inner.dirty = true;
            let _ = self.save(&inner);
        }
    }

    /// Credits currently held against `owner` (stale holds excluded).
    pub fn outstanding_reserved(&self, owner: &str) -> f64 {
        let now = now();
        let inner = self.lock();
        inner
            .data
            .reservations
            .values()
            .filter(|r| r.owner == owner && r.ts >= now - RESERVATION_TTL_SECS)
            .map(|r| r.credits)
            .sum()
    }

    /// Balance - outstanding reservations. May be negative.
    pub fn spendable(&self, owner: &str) -> f64 {
        let now = now();
        let inner = self.lock();
        let (supplied, consumed) = self.window_sums(&inner.data.entries, owner, now);
        let outstanding: f64 = inner
            .data
            .reservations
            .values()
            .filter(|r| r.owner == owner && r.ts >= now - RESERVATION_TTL_SECS)
            .map(|r| r.credits)
            .sum();
        supplied - consumed - outstanding
    }

    /// Owners with spendable balance > 0 (credit-allocation participants).
    pub fn participants(&self) -> Vec<String> {
        let now = now();
        let reservation_cutoff = now - RESERVATION_TTL_SECS;
        let inner = self.lock();
        let mut candidates: HashSet<String> = HashSet::new();
        for e in &inner.data.entries {
            candidates.insert(e.provider.clone());
            candidates.insert(e.requester.clone());
        }
        for r in inner.data.reservations.values() {
            candidates.insert(r.owner.clone());
        }
        let mut out: Vec<String> = candidates.into_iter().collect();
        out.sort();
        out.retain(|owner| {
            let (supplied, consumed) = self.window_sums(&inner.data.entries, owner, now);
            let outstanding: f64 = inner
                .data
                .reservations
                .values()
                .filter(|r| r.owner == *owner && r.ts >= reservation_cutoff)
                .map(|r| r.credits)
                .sum();
            supplied - consumed - outstanding > 0.0
        });
        out
    }

    /// Recent entries for `owner` (either side), newest-first, capped at
    /// `limit`. Audit view: includes entries that fell out of the window.
    pub fn recent(&self, owner: &str, limit: usize) -> Vec<ExchangeEntry> {
        let inner = self.lock();
        inner
            .data
            .entries
            .iter()
            .rev()
            .filter(|e| e.provider == owner || e.requester == owner)
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn stats(&self) -> ExchangeStats {
        let inner = self.lock();
        ExchangeStats {
            entries: inner.data.entries.len(),
            reservations: inner.data.reservations.len(),
            self_service_count: inner.data.self_service_count,
            duplicate_count: inner.data.duplicate_count,
            invalid_count: inner.data.invalid_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    /// Serializes tests that mutate process-wide env vars (cargo runs tests
    /// in parallel threads; same pattern as ledger.rs).
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_path(name: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "exchange-test-{name}-{}-{n}.json",
            std::process::id()
        ))
    }

    fn open_tmp(name: &str) -> ExchangeStore {
        ExchangeStore::open(temp_path(name)).unwrap()
    }

    #[test]
    fn matched_entries_both_sides() {
        let store = open_tmp("pairs");
        assert_eq!(
            store.record_exchange("alice", "bob", 25.0, "x1"),
            RecordOutcome::Recorded
        );
        // One entry per side, sharing the exchange id, equal credits.
        for owner in ["alice", "bob"] {
            let entries = store.recent(owner, 100);
            assert_eq!(entries.len(), 2, "owner={owner}");
            assert!(entries.iter().all(|e| e.exchange_id == "x1"));
            assert!(entries.iter().all(|e| e.credits == 25.0));
            assert!(entries
                .iter()
                .all(|e| e.provider == "alice" && e.requester == "bob"));
        }
        assert_eq!(store.stats().entries, 2);
        // Unrelated owners see nothing.
        assert!(store.recent("carol", 100).is_empty());
    }

    #[test]
    fn provider_and_requester_deltas_opposite_equal() {
        let store = open_tmp("deltas");
        assert_eq!(store.balance("alice"), 0.0);
        assert_eq!(store.balance("bob"), 0.0);
        // alice supplies 1000 credit-units to bob.
        store.record_exchange("alice", "bob", 1000.0, "d1");
        assert!((store.balance("alice") - 1000.0).abs() < 1e-9);
        assert!((store.balance("bob") + 1000.0).abs() < 1e-9);
        assert!((store.supplied_in_window("alice") - 1000.0).abs() < 1e-9);
        assert!((store.consumed_in_window("bob") - 1000.0).abs() < 1e-9);
    }

    #[test]
    fn self_service_no_net_reward() {
        let store = open_tmp("self-service");
        assert_eq!(
            store.record_exchange("alice", "alice", 500.0, "s1"),
            RecordOutcome::SelfService
        );
        assert_eq!(store.stats().entries, 0);
        assert_eq!(store.stats().self_service_count, 1);
        assert_eq!(store.balance("alice"), 0.0);
    }

    #[test]
    fn duplicate_exchange_id_is_idempotent() {
        let path = temp_path("dup");
        let store = ExchangeStore::open(&path).unwrap();
        assert_eq!(
            store.record_exchange("alice", "bob", 100.0, "d1"),
            RecordOutcome::Recorded
        );
        assert_eq!(
            store.record_exchange("alice", "bob", 100.0, "d1"),
            RecordOutcome::Duplicate
        );
        let stats = store.stats();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.duplicate_count, 1);
        assert!((store.balance("alice") - 100.0).abs() < 1e-9);
        assert!((store.balance("bob") + 100.0).abs() < 1e-9);
        drop(store);
        // Replay after restart is still refused (dedupe reseeds from entries).
        let store = ExchangeStore::open(&path).unwrap();
        assert_eq!(
            store.record_exchange("alice", "bob", 100.0, "d1"),
            RecordOutcome::Duplicate
        );
        assert_eq!(store.stats().entries, 2);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn window_expiry_drops_both_sides_consistently() {
        // open_with_config pins the default window so a concurrent env-var
        // override in another test cannot skew the boundary assertions.
        let path = temp_path("window");
        let store =
            ExchangeStore::open_with_config(&path, EXCHANGE_WINDOW_SECS_DEFAULT, EXCHANGE_MAX_ENTRIES)
                .unwrap();
        let t0 = now();
        let eight_days_ago = t0 - 8.0 * 86400.0;
        store.record_exchange_at("alice", "bob", 100.0, "old-1", eight_days_ago);
        // Default 7-day window: gone for BOTH sides.
        assert_eq!(store.balance_at("alice", t0), 0.0);
        assert_eq!(store.balance_at("bob", t0), 0.0);
        assert_eq!(store.supplied_in_window("alice"), 0.0);
        assert_eq!(store.consumed_in_window("bob"), 0.0);
        // Boundary: exactly at the cutoff still counts (>=).
        let boundary = eight_days_ago + EXCHANGE_WINDOW_SECS_DEFAULT;
        assert_eq!(store.balance_at("alice", boundary), 100.0);
        assert_eq!(store.balance_at("bob", boundary), -100.0);
        // One second past the boundary: gone.
        assert_eq!(store.balance_at("alice", boundary + 1.0), 0.0);
        assert_eq!(store.balance_at("bob", boundary + 1.0), 0.0);
        // Audit history is retained regardless of the window.
        let recent = store.recent("alice", 10);
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().all(|e| e.exchange_id == "old-1"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn negative_balance_allowed_and_not_floored() {
        let store = open_tmp("neg");
        // alice consumes 1000 before supplying anything.
        store.record_exchange("bob", "alice", 1000.0, "n1");
        assert!((store.balance("alice") + 1000.0).abs() < 1e-9);
        assert!((store.spendable("alice") + 1000.0).abs() < 1e-9);
        assert!(!store.participants().contains(&"alice".to_string()));
        assert_eq!(
            store.reserve("alice", 1.0).unwrap_err(),
            "insufficient_balance"
        );
    }

    #[test]
    fn reserve_blocks_double_spend() {
        let store = open_tmp("reserve");
        // Fund alice with 150 spendable credits (alice supplies -> provider +).
        store.record_exchange("alice", "bob", 150.0, "fund-1");
        let r1 = store.reserve("alice", 100.0).expect("first reserve fits");
        assert_eq!(store.spendable("alice"), 50.0);
        assert_eq!(
            store.reserve("alice", 100.0).unwrap_err(),
            "insufficient_balance"
        );
        assert_eq!(store.outstanding_reserved("alice"), 100.0);
        store.settle(&r1.id);
        assert_eq!(store.outstanding_reserved("alice"), 0.0);
        assert!(store.reserve("alice", 100.0).is_ok());
        assert_eq!(store.outstanding_reserved("alice"), 100.0);
    }

    #[test]
    fn settle_does_not_deduct_again() {
        let store = open_tmp("settle");
        // alice supplies 100, then consumes 200 as requester: net -100.
        store.record_exchange("alice", "bob", 100.0, "supply-1");
        let r = store.reserve("alice", 100.0).expect("reserve against balance");
        store.record_exchange("carol", "alice", 200.0, "consume-1");
        assert!((store.balance("alice") + 100.0).abs() < 1e-9);
        store.settle(&r.id);
        // Settlement must NOT deduct again: still -100, not -200.
        assert!((store.balance("alice") + 100.0).abs() < 1e-9);
        assert_eq!(store.outstanding_reserved("alice"), 0.0);
    }

    #[test]
    fn release_refunds_reservation() {
        let store = open_tmp("release");
        store.record_exchange("alice", "seed", 100.0, "fund-1");
        let r = store.reserve("alice", 100.0).expect("reserve fits");
        assert_eq!(store.spendable("alice"), 0.0);
        store.release(&r.id);
        assert_eq!(store.spendable("alice"), 100.0);
        assert_eq!(store.outstanding_reserved("alice"), 0.0);
        // Releasing an unknown id is a no-op.
        store.release("no-such-reservation");
    }

    #[test]
    fn stale_reservations_pruned_on_open() {
        let path = temp_path("stale");
        let stale_ts = now() - 3600.0; // older than RESERVATION_TTL_SECS (900)
        let fresh_ts = now();
        // Build the file with serde_json (hand-escaped format strings are
        // brace-hell and were the source of a past compile error here).
        let value = serde_json::json!({
            "entries": [],
            "reservations": {
                "r-stale": {"id": "r-stale", "owner": "alice", "credits": 50.0, "ts": stale_ts},
                "r-fresh": {"id": "r-fresh", "owner": "bob", "credits": 25.0, "ts": fresh_ts},
            }
        });
        std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();
        let store = ExchangeStore::open(&path).unwrap();
        assert_eq!(store.outstanding_reserved("alice"), 0.0);
        assert_eq!(store.outstanding_reserved("bob"), 25.0);
        assert_eq!(store.stats().reservations, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn persistence_roundtrip() {
        let path = temp_path("persist");
        {
            let store = ExchangeStore::open(&path).unwrap();
            assert_eq!(
                store.record_exchange("alice", "bob", 250.0, "rt-1"),
                RecordOutcome::Recorded
            );
            assert_eq!(
                store.record_exchange_at("alice", "bob", 75.0, "rt-2", now() - 60.0),
                RecordOutcome::Recorded
            );
            // Bump the counters so their persistence is exercised too.
            assert_eq!(
                store.record_exchange("carol", "carol", 10.0, "rt-ss"),
                RecordOutcome::SelfService
            );
            assert_eq!(
                store.record_exchange("alice", "bob", 250.0, "rt-1"),
                RecordOutcome::Duplicate
            );
            assert_eq!(
                store.record_exchange("alice", "bob", 0.0, "rt-bad"),
                RecordOutcome::Duplicate
            );
            let _ = store.reserve("alice", 100.0).expect("reserve");
            assert_eq!(store.outstanding_reserved("alice"), 100.0);
        }
        let store = ExchangeStore::open(&path).unwrap();
        let stats = store.stats();
        assert_eq!(stats.entries, 4);
        assert_eq!(stats.reservations, 1);
        assert_eq!(stats.self_service_count, 1);
        assert_eq!(stats.duplicate_count, 1);
        assert_eq!(stats.invalid_count, 1);
        assert!((store.balance("alice") - 325.0).abs() < 1e-9);
        assert!((store.balance("bob") + 325.0).abs() < 1e-9);
        assert_eq!(store.outstanding_reserved("alice"), 100.0);
        assert!((store.spendable("alice") - 225.0).abs() < 1e-9);
        // Dedup survives reopen (dedupe ids reseed from entries).
        assert_eq!(
            store.record_exchange("alice", "bob", 1.0, "rt-1"),
            RecordOutcome::Duplicate
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn participants_positive_spendable_only() {
        let store = open_tmp("participants");
        store.record_exchange("alice", "seed", 100.0, "pa"); // alice +100
        store.record_exchange("seed", "bob", 100.0, "pb"); // bob -100
        store.record_exchange("seed", "carol", 50.0, "pc1"); // carol -50
        store.record_exchange("carol", "seed", 50.0, "pc2"); // carol +50 -> net 0
        store.record_exchange("dave", "seed", 100.0, "pd"); // dave +100 ...
        let r = store.reserve("dave", 100.0).expect("reserve"); // ...all reserved away
        store.record_exchange("eve", "seed", 200.0, "pe"); // eve +200
        assert_eq!(
            store.participants(),
            vec!["alice".to_string(), "eve".to_string()]
        );
        store.release(&r.id);
        assert_eq!(
            store.participants(),
            vec![
                "alice".to_string(),
                "dave".to_string(),
                "eve".to_string()
            ]
        );
    }

    #[test]
    fn entry_cap_prunes_oldest() {
        let path = temp_path("cap");
        let store =
            ExchangeStore::open_with_config(&path, EXCHANGE_WINDOW_SECS_DEFAULT, 10).unwrap();
        let base = 1_000_000.0;
        for i in 0..15u32 {
            let ts = base + f64::from(i) * 10.0;
            store.record_exchange_at(
                &format!("p{i}"),
                &format!("r{i}"),
                1.0,
                &format!("ex{i}"),
                ts,
            );
        }
        // 15 exchanges * 2 entries = 30; the cap keeps the newest 10 (5 exchanges).
        assert_eq!(store.stats().entries, 10);
        // Oldest exchanges are fully pruned; newest survive.
        assert!(store.recent("p0", 100).is_empty());
        assert_eq!(store.recent("p14", 100).len(), 2);
        // Window math stays consistent on the surviving set.
        let as_of = 1_000_150.0;
        assert_eq!(store.balance_at("p14", as_of), 1.0);
        assert_eq!(store.balance_at("r10", as_of), -1.0);
        assert_eq!(store.balance_at("p0", as_of), 0.0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_credit_values_ignored() {
        let store = open_tmp("invalid");
        assert_eq!(
            store.record_exchange("alice", "bob", 0.0, "iv-1"),
            RecordOutcome::Duplicate
        );
        assert_eq!(
            store.record_exchange("alice", "bob", -5.0, "iv-2"),
            RecordOutcome::Duplicate
        );
        assert_eq!(
            store.record_exchange("alice", "bob", f64::NAN, "iv-3"),
            RecordOutcome::Duplicate
        );
        let stats = store.stats();
        assert_eq!(stats.entries, 0);
        assert_eq!(stats.invalid_count, 3);
        assert_eq!(stats.duplicate_count, 0);
        assert_eq!(store.balance("alice"), 0.0);
        assert_eq!(store.balance("bob"), 0.0);
    }

    #[test]
    fn window_env_override() {
        // SAFETY: serialized by env_lock() against other tests mutating
        // process env vars (cargo test runs tests in parallel).
        let _guard = env_lock();
        let path = temp_path("window-env");
        unsafe { std::env::set_var("RELAY_EXCHANGE_WINDOW_SECS", "3600") };
        let store = ExchangeStore::open(&path).unwrap();
        assert!((store.window_secs() - 3600.0).abs() < 1e-9);
        unsafe { std::env::set_var("RELAY_EXCHANGE_WINDOW_SECS", "not-a-number") };
        let store = ExchangeStore::open(&path).unwrap();
        assert!((store.window_secs() - EXCHANGE_WINDOW_SECS_DEFAULT).abs() < 1e-9);
        unsafe { std::env::remove_var("RELAY_EXCHANGE_WINDOW_SECS") };
        let _ = std::fs::remove_file(&path);
    }
}
