//! Rolling availability score: contribution points earned by keeping compute
//! nodes ready and serving requests (Doug's contribution-system spec,
//! Dec 18 2026).
//!
//! Members connect computing nodes. The availability score is the sum of
//! (verified effective throughput × eligible time) over a configurable
//! rolling window (default 7 days):
//!
//! ```text
//! score(owner, now) = Σ_i tps_i × dur_i     over segments in the window
//!   closed segment:  end <= now - window  => 0
//!                    else                 => (end - max(start, cutoff)) × tps
//!   open segment:    (now - max(start, cutoff)) × tps
//! ```
//!
//! Rules baked in from the spec:
//! - Each interval is scored with the throughput applicable AT THAT TIME:
//!   a new benchmark (`tick`) NEVER retroactively changes older segments.
//! - Re-registration of the same physical capacity never double-counts:
//!   `(owner, name)` is the dedupe key; `begin` on an open key closes the
//!   old segment first, so one worker counts exactly once.
//! - Offline time earns nothing; capacity reserved for the owner's private
//!   use (paused workers) earns nothing (the caller closes those segments
//!   via `end`/`close_owner`). The caller excludes suspended workers — the
//!   store just records what it is told.
//! - New members begin earning immediately after verification: the first
//!   segment scores from its own start, with no history requirement.
//! - Availability is NEVER converted into spendable credits (no conversion
//!   lives here; that is a separate ledger concern).
//!
//! The relay core drives this store from a periodic ticker (~15s): `begin`
//! when a worker becomes eligible, `tick` to rebase throughput, `end` on
//! disconnect/pause/suspend. All timestamps are explicit epoch seconds, so
//! the store is fully synchronous and correct for arbitrary injected
//! timestamps (tests inject timestamps directly — no sleeps).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Default rolling window length in seconds (7 days).
pub const AVAILABILITY_WINDOW_SECS_DEFAULT: f64 = 604_800.0;
/// Default disconnect grace: an owner stays "online" this long after their
/// last segment ended. Tune via RELAY_DISCONNECT_GRACE_SECS.
pub const DISCONNECT_GRACE_SECS_DEFAULT: f64 = 300.0;
/// Hard cap on retained segments. Over the cap, oldest-ended first is
/// pruned on save; open segments are never pruned.
pub const AVAILABILITY_MAX_SEGMENTS: usize = 200_000;
/// Closed segments whose end is older than window + this margin are dropped
/// on save (30-day audit margin).
const AUDIT_MARGIN_SECS: f64 = 30.0 * 86400.0;

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or_default()
}

/// Sanitize a reported throughput: non-finite or negative => 0.0.
fn sanitize_tps(tps: f64) -> f64 {
    if tps.is_finite() && tps > 0.0 {
        tps
    } else {
        0.0
    }
}

/// One eligible-time interval for one worker. `(owner, name)` is the dedupe
/// key: the same physical capacity registered twice counts once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvailSegment {
    pub owner: String,
    /// Worker name; together with `owner` this is the dedupe key.
    pub name: String,
    /// Verified effective throughput during this segment (tok/s-scale).
    #[serde(default)]
    pub tps: f64,
    pub start: f64,
    /// None = open/ongoing.
    #[serde(default)]
    pub end: Option<f64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AvailData {
    #[serde(default)]
    segments: Vec<AvailSegment>,
}

#[derive(Default)]
struct Inner {
    data: AvailData,
    dirty: bool,
}

pub struct AvailabilityStore {
    path: PathBuf,
    window_secs: f64,
    grace_secs: f64,
    max_segments: usize,
    inner: Mutex<Inner>,
}

impl AvailabilityStore {
    /// Open (creating if needed) from `path`, honoring env overrides:
    /// - RELAY_AVAILABILITY_WINDOW_SECS (f64 > 0, else default 7 days)
    /// - RELAY_DISCONNECT_GRACE_SECS (f64 > 0, else default 5 minutes)
    pub fn open(path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        let window_secs = std::env::var("RELAY_AVAILABILITY_WINDOW_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(AVAILABILITY_WINDOW_SECS_DEFAULT);
        let grace_secs = std::env::var("RELAY_DISCONNECT_GRACE_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(DISCONNECT_GRACE_SECS_DEFAULT);
        Self::open_with_config(path, window_secs, grace_secs, AVAILABILITY_MAX_SEGMENTS)
    }

    /// Explicit-config constructor (test hook): no env reads.
    pub fn open_with_config(
        path: impl AsRef<Path>,
        window_secs: f64,
        grace_secs: f64,
        max_segments: usize,
    ) -> Result<Self, std::io::Error> {
        let path = path.as_ref().to_path_buf();
        let store = Self {
            path: path.clone(),
            window_secs,
            grace_secs,
            max_segments,
            inner: Mutex::new(Inner::default()),
        };
        if path.exists() {
            let text = fs::read_to_string(&path)?;
            let data: AvailData = serde_json::from_str(&text)?;
            *store.lock() = Inner { data, dirty: false, ..Inner::default() };
        }
        Ok(store)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Atomic save: write tmp file, chmod 0600, rename over the target.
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

    /// Drop closed segments older than window + audit margin, then enforce
    /// the segment cap (oldest-ended first). Open segments are never pruned.
    fn prune(segments: &mut Vec<AvailSegment>, window_secs: f64, max_segments: usize) {
        let cutoff = now() - window_secs - AUDIT_MARGIN_SECS;
        segments.retain(|s| match s.end {
            Some(end) => end >= cutoff,
            None => true,
        });
        if segments.len() <= max_segments {
            return;
        }
        // Oldest-ended first: collect closed positions sorted by end ts.
        let mut closed: Vec<(usize, f64)> = segments
            .iter()
            .enumerate()
            .filter(|(_, s)| s.end.is_some())
            .map(|(i, s)| (i, s.end.unwrap()))
            .collect();
        closed.sort_by(|a, b| a.1.total_cmp(&b.1));
        let excess = segments.len() - max_segments;
        let drop: std::collections::HashSet<usize> =
            closed.into_iter().take(excess).map(|(i, _)| i).collect();
        if drop.is_empty() {
            return;
        }
        let mut kept = Vec::with_capacity(segments.len() - drop.len());
        for (i, s) in segments.drain(..).enumerate() {
            if !drop.contains(&i) {
                kept.push(s);
            }
        }
        *segments = kept;
    }

    /// Rolling window length in seconds.
    pub fn window_secs(&self) -> f64 {
        self.window_secs
    }

    /// Disconnect grace in seconds.
    pub fn grace_secs(&self) -> f64 {
        self.grace_secs
    }

    /// Start a segment for `(owner, name)` at throughput `tps`. If an OPEN
    /// segment already exists for the same key (the same physical capacity
    /// re-registered), it is closed at `ts` with its OLD tps first —
    /// re-registration never double-counts. `tps` sanitized: non-finite or
    /// negative => 0.0.
    pub fn begin(&self, owner: &str, name: &str, tps: f64, ts: f64) {
        let tps = sanitize_tps(tps);
        let mut inner = self.lock();
        for seg in inner.data.segments.iter_mut() {
            if seg.owner == owner && seg.name == name && seg.end.is_none() {
                seg.end = Some(ts);
            }
        }
        inner.data.segments.push(AvailSegment {
            owner: owner.to_string(),
            name: name.to_string(),
            tps,
            start: ts,
            end: None,
        });
        inner.dirty = true;
        Self::prune(&mut inner.data.segments, self.window_secs, self.max_segments);
        let _ = self.save(&inner);
    }

    /// Close the open segment for `(owner, name)` at `ts`. No-op if none
    /// open.
    pub fn end(&self, owner: &str, name: &str, ts: f64) {
        let mut inner = self.lock();
        let mut changed = false;
        for seg in inner.data.segments.iter_mut() {
            if seg.owner == owner && seg.name == name && seg.end.is_none() {
                seg.end = Some(ts);
                changed = true;
            }
        }
        if !changed {
            return;
        }
        inner.dirty = true;
        Self::prune(&mut inner.data.segments, self.window_secs, self.max_segments);
        let _ = self.save(&inner);
    }

    /// Verified throughput rebase: close the open segment at its OLD tps,
    /// open a new one at the new tps. If none is open, behaves like `begin`.
    /// Older segments keep the tps they were scored with (no retroactive
    /// re-benchmarking).
    pub fn tick(&self, owner: &str, name: &str, tps: f64, ts: f64) {
        self.begin(owner, name, tps, ts);
    }

    /// Close ALL open segments for an owner at `ts` (owner fully offline or
    /// paused — capacity reserved for private use stops earning).
    pub fn close_owner(&self, owner: &str, ts: f64) {
        let mut inner = self.lock();
        let mut changed = false;
        for seg in inner.data.segments.iter_mut() {
            if seg.owner == owner && seg.end.is_none() {
                seg.end = Some(ts);
                changed = true;
            }
        }
        if !changed {
            return;
        }
        inner.dirty = true;
        Self::prune(&mut inner.data.segments, self.window_secs, self.max_segments);
        let _ = self.save(&inner);
    }

    /// Score at the current instant: Σ tps × duration over the owner's
    /// segments inside the rolling window.
    pub fn score(&self, owner: &str) -> f64 {
        self.score_at(owner, now())
    }

    /// Score as of an explicit `now` (epoch seconds). Segments are clipped
    /// to `[now - window_secs, now]`; open segments count up to `now`.
    /// Owners with no in-window data score 0.
    pub fn score_at(&self, owner: &str, now: f64) -> f64 {
        let inner = self.lock();
        let cutoff = now - self.window_secs;
        let mut total = 0.0;
        for seg in inner.data.segments.iter() {
            if seg.owner != owner {
                continue;
            }
            match seg.end {
                None => {
                    // Open: counts up to `now`.
                    let start = seg.start.max(cutoff);
                    if now > start {
                        total += (now - start) * seg.tps;
                    }
                }
                Some(end) => {
                    // Closed: fully before the window => 0; else clip start.
                    if end <= cutoff {
                        continue;
                    }
                    let start = seg.start.max(cutoff);
                    if end > start {
                        total += (end - start) * seg.tps;
                    }
                }
            }
        }
        total
    }

    /// Score for every owner with score > 0 in the current window.
    pub fn scores(&self) -> std::collections::HashMap<String, f64> {
        let now = now();
        let inner = self.lock();
        let cutoff = now - self.window_secs;
        let mut out: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        for seg in inner.data.segments.iter() {
            let mut s = 0.0;
            match seg.end {
                None => {
                    let start = seg.start.max(cutoff);
                    if now > start {
                        s = (now - start) * seg.tps;
                    }
                }
                Some(end) => {
                    if end > cutoff {
                        let start = seg.start.max(cutoff);
                        if end > start {
                            s = (end - start) * seg.tps;
                        }
                    }
                }
            }
            if s > 0.0 {
                *out.entry(seg.owner.clone()).or_insert(0.0) += s;
            }
        }
        out.retain(|_, v| *v > 0.0);
        out
    }

    /// Is the owner online right now? (open segment, or any segment ended
    /// within `grace_secs`).
    pub fn is_online(&self, owner: &str) -> bool {
        self.is_online_at(owner, now())
    }

    /// Online as of an explicit `now`: an open segment is always online;
    /// otherwise any of the owner's segments whose END is within
    /// `grace_secs` of `now` (grace measured from the end timestamp).
    pub fn is_online_at(&self, owner: &str, now: f64) -> bool {
        let inner = self.lock();
        inner.data.segments.iter().any(|seg| {
            seg.owner == owner
                && match seg.end {
                    None => true,
                    Some(end) => now - end <= self.grace_secs,
                }
        })
    }

    /// Number of segments currently retained (open + closed).
    pub fn segment_count(&self) -> usize {
        self.lock().data.segments.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    /// Serializes the tests that mutate process-wide env vars so they cannot
    /// race each other (cargo test runs tests in parallel threads).
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "availability-test-{name}-{}-{}.json",
            std::process::id(),
            now() as u64
        ))
    }

    fn open_test(name: &str) -> AvailabilityStore {
        AvailabilityStore::open_with_config(
            temp_path(name),
            AVAILABILITY_WINDOW_SECS_DEFAULT,
            DISCONNECT_GRACE_SECS_DEFAULT,
            AVAILABILITY_MAX_SEGMENTS,
        )
        .unwrap()
    }

    // 1. score = tps x seconds over a closed segment.
    #[test]
    fn score_is_tps_times_seconds() {
        let store = open_test("score");
        // Recent timestamp: far-past segments get pruned on save (older than
        // window + audit margin), which is correct store behavior.
        let t0 = now() - 1000.0;
        store.begin("alice", "w1", 10.0, t0);
        store.end("alice", "w1", t0 + 100.0);
        let score = store.score_at("alice", t0 + 100.0);
        assert!((score - 1000.0).abs() < 1e-6, "score={score}");
    }

    // 2. Segments older than the window drop out of the score.
    #[test]
    fn window_expiry_drops_old_segments() {
        let store = open_test("expiry");
        let now = now();
        // 8 days old: outside the default 7-day window as of now.
        let t_old = now - 8.0 * 86400.0;
        store.begin("alice", "old", 10.0, t_old);
        store.end("alice", "old", t_old + 100.0);

        assert!(store.score("alice").abs() < 1e-9);
        // Evaluated back when the segment was current, it counts fully.
        let back = store.score_at("alice", t_old + 200.0);
        assert!((back - 1000.0).abs() < 1e-6, "back={back}");
    }

    // 3. A segment spanning the window boundary contributes only its
    //    in-window portion (start clipped to the cutoff).
    #[test]
    fn boundary_overlap_clips() {
        let store = AvailabilityStore::open_with_config(
            temp_path("clip"),
            3600.0,
            DISCONNECT_GRACE_SECS_DEFAULT,
            AVAILABILITY_MAX_SEGMENTS,
        )
        .unwrap();
        let t_end = now();
        // Spans 2h; window is 1h, so exactly half is in-window.
        store.begin("alice", "w1", 10.0, t_end - 7200.0);
        store.end("alice", "w1", t_end);
        let score = store.score_at("alice", t_end);
        assert!((score - 36000.0).abs() < 1e-3, "score={score}");
    }

    // 4. Ending a segment freezes the score; online status follows grace.
    #[test]
    fn offline_stops_earning() {
        let store = open_test("offline");
        let t0 = now() - 1000.0;
        store.begin("alice", "w1", 10.0, t0);
        store.end("alice", "w1", t0 + 50.0);

        let at_end = store.score_at("alice", t0 + 50.0);
        assert!((at_end - 500.0).abs() < 1e-6, "at_end={at_end}");
        let later = store.score_at("alice", t0 + 5000.0);
        assert!((later - 500.0).abs() < 1e-6, "later={later}");

        // Default grace is 300s from the end timestamp.
        assert!(store.is_online_at("alice", t0 + 50.0 + 299.0));
        assert!(!store.is_online_at("alice", t0 + 50.0 + 301.0));
        // Long past grace: offline on the wall clock too.
        assert!(!store.is_online("alice"));
    }

    // 5. An open segment earns up to `now`.
    #[test]
    fn open_segment_earns_up_to_now() {
        let store = open_test("open");
        let t0 = now() - 200.0;
        store.begin("alice", "w1", 10.0, t0);
        let score = store.score_at("alice", t0 + 200.0);
        assert!((score - 2000.0).abs() < 1e-3, "score={score}");
        assert!(store.is_online("alice"));
    }

    // 6. tick() rebases throughput; old segments keep their old tps.
    #[test]
    fn tick_rebases_without_retroactive_rebenchmark() {
        let store = open_test("tick");
        let t0 = now() - 1000.0;
        store.begin("alice", "w1", 10.0, t0);
        store.tick("alice", "w1", 50.0, t0 + 100.0);
        // 10 tps x 100s + 50 tps x 50s = 1000 + 2500 = 3500. If the first
        // segment had been retroactively rebased to 50 tps this would read
        // 50 x 150 = 7500.
        let score = store.score_at("alice", t0 + 150.0);
        assert!((score - 3500.0).abs() < 1e-6, "score={score}");

        // tick() with no open segment behaves like begin().
        store.tick("bob", "w1", 5.0, t0);
        let bob = store.score_at("bob", t0 + 10.0);
        assert!((bob - 50.0).abs() < 1e-6, "bob={bob}");
    }

    // 7. Re-registering the same (owner, name) must not double-count.
    #[test]
    fn duplicate_registration_no_double_count() {
        let store = open_test("dup");
        let t0 = now() - 1000.0;
        store.begin("alice", "w1", 10.0, t0);
        // Re-registration at t0+10: closes the old segment at its OLD tps.
        store.begin("alice", "w1", 20.0, t0 + 10.0);
        // Exactly one open segment remains: 10 tps x 10s + 20 tps x 10s
        // = 300. A double-counted overlap would read 400.
        let score = store.score_at("alice", t0 + 20.0);
        assert!((score - 300.0).abs() < 1e-6, "score={score}");

        store.end("alice", "w1", t0 + 30.0);
        let score2 = store.score_at("alice", t0 + 30.0);
        assert!((score2 - 500.0).abs() < 1e-6, "score2={score2}");
    }

    // 8. Disconnect grace: online until end + grace (inclusive), then off.
    #[test]
    fn disconnect_grace_period() {
        let store = open_test("grace");
        let t_end = now() - 100.0;
        store.begin("alice", "w1", 10.0, t_end - 50.0);
        store.end("alice", "w1", t_end);

        let grace = DISCONNECT_GRACE_SECS_DEFAULT;
        assert!(store.is_online_at("alice", t_end + grace - 1.0));
        // Boundary is inclusive: still online at exactly end + grace.
        assert!(store.is_online_at("alice", t_end + grace));
        assert!(!store.is_online_at("alice", t_end + grace + 1.0));

        // An open segment is always online, regardless of age.
        store.begin("bob", "w1", 1.0, t_end);
        assert!(store.is_online_at("bob", t_end + 100_000.0));
    }

    // 9. A brand-new member earns from its first segment, no history needed.
    #[test]
    fn new_member_earns_immediately() {
        let store = open_test("newbie");
        let t0 = now() - 60.0;
        store.begin("newbie", "w1", 2.0, t0);
        let score = store.score_at("newbie", t0 + 60.0);
        assert!((score - 120.0).abs() < 1e-6, "score={score}");
        // An owner with no data scores exactly 0 and is absent from scores().
        assert!(store.score_at("ghost", t0 + 60.0).abs() < 1e-9);
        let scores = store.scores();
        assert!(!scores.contains_key("ghost"));
        assert!(scores.contains_key("newbie"));
    }

    // 10. Multiple worker names under one owner aggregate into one score.
    #[test]
    fn same_owner_workers_aggregate() {
        let store = open_test("aggregate");
        let t0 = now() - 1000.0;
        store.begin("alice", "w1", 10.0, t0);
        store.end("alice", "w1", t0 + 100.0); // 1000
        store.begin("alice", "w2", 5.0, t0); // open
        assert!(store.is_online("alice"));
        let score = store.score_at("alice", t0 + 200.0);
        assert!((score - 2000.0).abs() < 1e-6, "score={score}");

        store.end("alice", "w2", t0 + 200.0);
        // Both ended; past grace nobody is online.
        assert!(!store.is_online_at("alice", t0 + 200.0 + grace_past()));

        // scores() maps owner -> window score.
        store.begin("bob", "w1", 1.0, t0);
        store.end("bob", "w1", t0 + 100.0); // 100
        let scores = store.scores();
        assert!((scores.get("alice").copied().unwrap_or(-1.0) - 2000.0).abs() < 1e-6);
        assert!((scores.get("bob").copied().unwrap_or(-1.0) - 100.0).abs() < 1e-6);
    }

    fn grace_past() -> f64 {
        DISCONNECT_GRACE_SECS_DEFAULT + 1.0
    }

    // 11. close_owner ends every open segment for that owner at once.
    #[test]
    fn close_owner_ends_all() {
        let store = open_test("closeowner");
        let t0 = now() - 1000.0;
        store.begin("alice", "w1", 10.0, t0);
        store.begin("alice", "w2", 5.0, t0);
        store.begin("bob", "w1", 1.0, t0); // untouched
        store.close_owner("alice", t0 + 100.0);

        let score = store.score_at("alice", t0 + 100.0);
        assert!((score - 1500.0).abs() < 1e-6, "score={score}");
        let frozen = store.score_at("alice", t0 + 5000.0);
        assert!((frozen - 1500.0).abs() < 1e-6, "frozen={frozen}");
        assert!(!store.is_online_at("alice", t0 + 100.0 + grace_past()));
        // Bob is unaffected and still online.
        assert!(store.is_online("bob"));
        // Closing an owner with no segments is a harmless no-op.
        store.close_owner("nobody", t0);
        assert_eq!(store.segment_count(), 3);
    }

    // 12. Zero / negative / non-finite tps sanitize to 0: the segment
    //     exists (owner is online) but earns nothing.
    #[test]
    fn zero_and_negative_tps_earn_nothing() {
        let store = open_test("zero");
        let t0 = now() - 100.0;
        store.begin("alice", "zero", 0.0, t0);
        store.begin("bob", "neg", -5.0, t0);
        store.begin("carol", "nan", f64::NAN, t0);
        store.begin("dave", "inf", f64::INFINITY, t0);
        assert_eq!(store.segment_count(), 4);
        assert!(store.is_online("alice"));
        assert!(store.is_online("bob"));
        assert!(store.is_online("carol"));
        assert!(store.is_online("dave"));
        assert!(store.score("alice").abs() < 1e-9);
        assert!(store.score("bob").abs() < 1e-9);
        assert!(store.score("carol").abs() < 1e-9);
        assert!(store.score("dave").abs() < 1e-9);
        // Zero-score owners are omitted from scores().
        store.end("alice", "zero", t0 + 50.0);
        let scores = store.scores();
        assert!(!scores.contains_key("alice"));
        assert!(scores.is_empty());
    }

    // 13. Closed and open segments survive a reopen; scores stay consistent.
    #[test]
    fn persistence_roundtrip() {
        let path = temp_path("persist");
        let t0 = now() - 500.0;
        {
            let store = AvailabilityStore::open_with_config(
                &path,
                AVAILABILITY_WINDOW_SECS_DEFAULT,
                DISCONNECT_GRACE_SECS_DEFAULT,
                AVAILABILITY_MAX_SEGMENTS,
            )
            .unwrap();
            store.begin("alice", "w1", 10.0, t0);
            store.end("alice", "w1", t0 + 100.0);
            store.begin("alice", "w2", 4.0, t0 + 200.0); // left open
        }
        let store = AvailabilityStore::open_with_config(
            &path,
            AVAILABILITY_WINDOW_SECS_DEFAULT,
            DISCONNECT_GRACE_SECS_DEFAULT,
            AVAILABILITY_MAX_SEGMENTS,
        )
        .unwrap();
        assert_eq!(store.segment_count(), 2);
        // The open segment is still open after reload.
        assert!(store.is_online("alice"));
        // 10 x 100s (closed w1) + 4 x 100s (open w2 up to t0+300) = 1400.
        let score = store.score_at("alice", t0 + 300.0);
        assert!((score - 1400.0).abs() < 1e-6, "score={score}");
        let _ = fs::remove_file(&path);
    }

    // 14. Env overrides for window/grace, with fallback to defaults.
    #[test]
    fn env_overrides_window_and_grace() {
        let _guard = env_lock();
        unsafe {
            std::env::set_var("RELAY_AVAILABILITY_WINDOW_SECS", "120");
            std::env::set_var("RELAY_DISCONNECT_GRACE_SECS", "5");
        }
        let path = temp_path("env");
        let store = AvailabilityStore::open(&path).unwrap();
        assert!((store.window_secs() - 120.0).abs() < 1e-9);
        assert!((store.grace_secs() - 5.0).abs() < 1e-9);

        // Unparseable values fall back to the defaults.
        unsafe {
            std::env::set_var("RELAY_AVAILABILITY_WINDOW_SECS", "abc");
            std::env::set_var("RELAY_DISCONNECT_GRACE_SECS", "-1");
        }
        let path2 = temp_path("env2");
        let store2 = AvailabilityStore::open(&path2).unwrap();
        assert!((store2.window_secs() - AVAILABILITY_WINDOW_SECS_DEFAULT).abs() < 1e-9);
        assert!((store2.grace_secs() - DISCONNECT_GRACE_SECS_DEFAULT).abs() < 1e-9);

        unsafe {
            std::env::remove_var("RELAY_AVAILABILITY_WINDOW_SECS");
            std::env::remove_var("RELAY_DISCONNECT_GRACE_SECS");
        }
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&path2);
    }
}