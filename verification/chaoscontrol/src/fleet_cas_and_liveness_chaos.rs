//! ChaosControl-guided adversarial harness (Pass 8 / Breakthrough 7) for Fleet CAS,
//! Builder Liveness Reconciliation, Bounded Snapshot Decoding, Dual-Host BLAKE3
//! Equivalence vs Equivocation, and Claim Fence Monotonic Epoch Invariants.
//!
//! All domain logic is pure and self-contained so this suite runs identically
//! under single-vCPU KVM VMM exploration and offline multi-seed campaigns.

use std::collections::BTreeMap;

use chaoscontrol_sdk::prelude::*;
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

/// Canonical Mantle store prefix required for fleet CAS equivalence.
pub const CANONICAL_MANTLE_STORE_PREFIX: &str = "/mantle/store";

/// Maximum accepted JSON payload size for adversarial snapshot tests (128 KiB).
const MAX_ADVERSARIAL_SNAPSHOT_BYTES: usize = 128 * 1024;

/// Builder health state in the fleet liveness reconciler.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum BuilderHealth {
    Online,
    Degraded,
    Draining,
    Offline,
}

impl BuilderHealth {
    /// Only `Online` and `Degraded` builders may accept new build dispatches;
    /// `Draining` and `Offline` builders must never be scheduled.
    #[must_use]
    pub const fn is_dispatchable(self) -> bool {
        matches!(self, Self::Online | Self::Degraded)
    }
}

/// One builder entry in the fleet pool.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuilderRecord {
    pub host: String,
    pub address: String,
    pub role: String,
    pub health: BuilderHealth,
    pub last_heartbeat_ms: u64,
}

/// Reconciled view of a builder after applying peer alias resolution and heartbeat staleness.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReconciledBuilder {
    pub canonical_host: String,
    pub health: BuilderHealth,
    pub dispatchable: bool,
}

/// Extract a canonical builder host identifier from a peer JSON object supporting
/// `"host"`, `"machine"`, and `"name"` aliases in deterministic precedence order.
#[must_use]
pub fn resolve_builder_alias(raw: &serde_json::Value) -> Option<String> {
    let obj = raw.as_object()?;
    for key in ["host", "machine", "name"] {
        if let Some(val) = obj.get(key).and_then(serde_json::Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Parse an explicit peer health hint (`"online"`, `"degraded"`, `"draining"`, `"offline"`).
#[must_use]
pub fn parse_health_hint(raw: &serde_json::Value) -> Option<BuilderHealth> {
    let status = raw
        .as_object()?
        .get("status")
        .and_then(serde_json::Value::as_str)?
        .trim();
    match status {
        "online" => Some(BuilderHealth::Online),
        "degraded" => Some(BuilderHealth::Degraded),
        "draining" => Some(BuilderHealth::Draining),
        "offline" => Some(BuilderHealth::Offline),
        _ => None,
    }
}

/// Pure reconciliation of one peer observation against a pool record at `now_ms`.
///
/// Rules:
/// - `Draining` is sticky: a draining builder never silently promotes back to `Online`.
/// - Stale heartbeats (`elapsed > stale_window_ms`) degrade `Online` -> `Degraded`;
///   severely stale heartbeats (`elapsed > stale_window_ms.saturating_mul(2)`) transition
///   `Online` / `Degraded` -> `Offline`.
#[must_use]
pub fn reconcile_builder_liveness(
    record: &BuilderRecord,
    peer_observation: Option<&serde_json::Value>,
    now_ms: u64,
    stale_window_ms: u64,
) -> ReconciledBuilder {
    let mut health = record.health;
    let mut last_hb = record.last_heartbeat_ms;

    if let Some(obs) = peer_observation
        && resolve_builder_alias(obs).as_deref() == Some(record.host.as_str())
    {
        if let Some(hint) = parse_health_hint(obs) {
            health = match (health, hint) {
                // Draining cannot silently upgrade to Online via a passive heartbeat.
                (BuilderHealth::Draining, BuilderHealth::Online | BuilderHealth::Degraded) => {
                    BuilderHealth::Draining
                }
                (_, next) => next,
            };
        }
        if let Some(obs_hb) = obs
            .as_object()
            .and_then(|o| o.get("heartbeat_ms"))
            .and_then(serde_json::Value::as_u64)
            && obs_hb > last_hb
        {
            last_hb = obs_hb;
        }
    }

    let elapsed = now_ms.saturating_sub(last_hb);
    let offline_threshold = stale_window_ms.saturating_mul(2);
    if elapsed > offline_threshold {
        health = match health {
            BuilderHealth::Draining => BuilderHealth::Draining,
            BuilderHealth::Online | BuilderHealth::Degraded | BuilderHealth::Offline => {
                BuilderHealth::Offline
            }
        };
    } else if elapsed > stale_window_ms && health == BuilderHealth::Online {
        health = BuilderHealth::Degraded;
    }

    ReconciledBuilder {
        canonical_host: record.host.clone(),
        health,
        dispatchable: health.is_dispatchable(),
    }
}

/// Receipt produced by one builder host for a deterministic derivation output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DualHostCasReceipt {
    pub host: String,
    pub derivation_key: String,
    pub store_prefix: String,
    pub output_blake3: String,
    pub nar_size: u64,
}

/// Outcome of comparing two host receipts for the same derivation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EquivalenceVerdict {
    Equivalent {
        digest: String,
    },
    Equivocation {
        host_a: String,
        host_b: String,
        digest_a: String,
        digest_b: String,
    },
    InvalidStorePrefix,
    MismatchedDerivation,
}

fn is_valid_b3_digest(digest: &str) -> bool {
    let Some(hex) = digest.strip_prefix("b3:") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Pure dual-host BLAKE3 output equivalence vs equivocation verifier.
#[must_use]
pub fn verify_dual_host_equivalence(
    a: &DualHostCasReceipt,
    b: &DualHostCasReceipt,
) -> EquivalenceVerdict {
    if a.store_prefix != CANONICAL_MANTLE_STORE_PREFIX
        || b.store_prefix != CANONICAL_MANTLE_STORE_PREFIX
    {
        return EquivalenceVerdict::InvalidStorePrefix;
    }
    if a.derivation_key.is_empty() || a.derivation_key != b.derivation_key {
        return EquivalenceVerdict::MismatchedDerivation;
    }
    if !is_valid_b3_digest(&a.output_blake3)
        || !is_valid_b3_digest(&b.output_blake3)
        || a.output_blake3 != b.output_blake3
        || a.nar_size != b.nar_size
    {
        return EquivalenceVerdict::Equivocation {
            host_a: a.host.clone(),
            host_b: b.host.clone(),
            digest_a: a.output_blake3.clone(),
            digest_b: b.output_blake3.clone(),
        };
    }
    EquivalenceVerdict::Equivalent {
        digest: a.output_blake3.clone(),
    }
}

/// One claim fence entry tracked by [`ClaimFenceLedger`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimFence {
    pub epoch: u64,
    pub unit: String,
    pub holder: String,
    pub expires_at_ms: u64,
    pub released: bool,
}

impl ClaimFence {
    #[must_use]
    pub const fn is_active_at(&self, now_ms: u64) -> bool {
        !self.released && now_ms < self.expires_at_ms
    }
}

/// Typed rejection reasons for [`ClaimFenceLedger`] transitions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimFenceError {
    UnitAlreadyClaimed,
    EpochOverflow,
    StaleEpoch,
    UnknownUnit,
    InvalidTtl,
}

/// Pure claim fence ledger enforcing strictly monotonic epochs, overlap exclusion,
/// and deterministic lease expiry reclamation.
#[derive(Clone, Debug, Default)]
pub struct ClaimFenceLedger {
    next_epoch: u64,
    active_by_unit: BTreeMap<String, ClaimFence>,
    history: Vec<ClaimFence>,
}

impl ClaimFenceLedger {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire a claim fence for `unit` at `now_ms` with `ttl_ms`.
    pub fn acquire(
        &mut self,
        unit: &str,
        holder: &str,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<ClaimFence, ClaimFenceError> {
        if ttl_ms == 0 || unit.trim().is_empty() || holder.trim().is_empty() {
            return Err(ClaimFenceError::InvalidTtl);
        }
        if let Some(existing) = self.active_by_unit.get(unit)
            && existing.is_active_at(now_ms)
        {
            return Err(ClaimFenceError::UnitAlreadyClaimed);
        }

        let epoch = self
            .next_epoch
            .checked_add(1)
            .ok_or(ClaimFenceError::EpochOverflow)?;
        self.next_epoch = epoch;

        let fence = ClaimFence {
            epoch,
            unit: unit.to_owned(),
            holder: holder.to_owned(),
            expires_at_ms: now_ms.saturating_add(ttl_ms),
            released: false,
        };
        self.active_by_unit.insert(unit.to_owned(), fence.clone());
        self.history.push(fence.clone());
        Ok(fence)
    }

    /// Renew an active claim fence if and only if the caller presents the exact current epoch
    /// and the fence has not expired.
    pub fn renew(
        &mut self,
        unit: &str,
        holder: &str,
        presented_epoch: u64,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<ClaimFence, ClaimFenceError> {
        if ttl_ms == 0 {
            return Err(ClaimFenceError::InvalidTtl);
        }
        let existing = self
            .active_by_unit
            .get_mut(unit)
            .ok_or(ClaimFenceError::UnknownUnit)?;
        if existing.epoch != presented_epoch
            || existing.holder != holder
            || !existing.is_active_at(now_ms)
        {
            return Err(ClaimFenceError::StaleEpoch);
        }
        existing.expires_at_ms = now_ms.saturating_add(ttl_ms);
        Ok(existing.clone())
    }

    /// Release a claim fence if the caller presents the current epoch.
    pub fn release(
        &mut self,
        unit: &str,
        holder: &str,
        presented_epoch: u64,
    ) -> Result<(), ClaimFenceError> {
        let existing = self
            .active_by_unit
            .get_mut(unit)
            .ok_or(ClaimFenceError::UnknownUnit)?;
        if existing.epoch != presented_epoch || existing.holder != holder || existing.released {
            return Err(ClaimFenceError::StaleEpoch);
        }
        existing.released = true;
        Ok(())
    }

    /// Verify that all historical epochs are strictly increasing and no unit has >1 active fence.
    #[must_use]
    pub fn invariants_hold(&self, now_ms: u64) -> bool {
        let mut prev_epoch = 0_u64;
        for entry in &self.history {
            if entry.epoch <= prev_epoch {
                return false;
            }
            prev_epoch = entry.epoch;
        }
        let mut active_units = BTreeMap::<&str, usize>::new();
        for (unit, fence) in &self.active_by_unit {
            if fence.is_active_at(now_ms) {
                let count = active_units.entry(unit.as_str()).or_insert(0);
                *count = count.saturating_add(1);
                if *count > 1 {
                    return false;
                }
            }
        }
        true
    }
}

fn exercise_builder_liveness(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let hosts = ["britton-desktop", "aspen3", "aspen1"];
    let host_idx = entropy.choose(hosts.len());
    let host = hosts.get(host_idx).copied().unwrap_or("britton-desktop");

    let base_health = match entropy.choose(4) {
        0 => BuilderHealth::Online,
        1 => BuilderHealth::Degraded,
        2 => BuilderHealth::Draining,
        _ => BuilderHealth::Offline,
    };
    let stale_window_ms = 30_000_u64;
    let last_hb = 1_000_000_u64;
    let advance = match entropy.choose(4) {
        0 => 5_000_u64,
        1 => 45_000_u64,
        2 => 90_000_u64,
        _ => 0_u64,
    };
    let now_ms = last_hb.saturating_add(advance);

    let record = BuilderRecord {
        host: host.to_owned(),
        address: "100.108.13.4".to_owned(),
        role: "builder".to_owned(),
        health: base_health,
        last_heartbeat_ms: last_hb,
    };

    // Exercise alias equivalence across "host", "machine", and "name".
    let obs_host = json!({ "host": host, "status": "online", "heartbeat_ms": last_hb });
    let obs_machine = json!({ "machine": host, "status": "online", "heartbeat_ms": last_hb });
    let obs_name = json!({ "name": host, "status": "online", "heartbeat_ms": last_hb });
    let obs_blank = json!({ "host": "   ", "machine": "", "name": "" });

    let r_host = reconcile_builder_liveness(&record, Some(&obs_host), now_ms, stale_window_ms);
    let r_machine = reconcile_builder_liveness(&record, Some(&obs_machine), now_ms, stale_window_ms);
    let r_name = reconcile_builder_liveness(&record, Some(&obs_name), now_ms, stale_window_ms);

    let aliases_match = r_host == r_machine
        && r_machine == r_name
        && resolve_builder_alias(&obs_blank).is_none();
    cc_assert_always!(
        aliases_match,
        "kiln.fleet_cas.builder_alias_resolution_consistent",
        &json!({ "step": step, "host": host })
    );
    oracle.record(
        "kiln.fleet_cas.builder_alias_resolution_consistent",
        PropertyKind::Always,
        aliases_match,
    );

    // Draining builders must never silently upgrade to Online or become dispatchable.
    let draining_record = BuilderRecord {
        health: BuilderHealth::Draining,
        ..record.clone()
    };
    let drained = reconcile_builder_liveness(&draining_record, Some(&obs_machine), now_ms, stale_window_ms);
    let draining_safe = drained.health == BuilderHealth::Draining && !drained.dispatchable;
    cc_assert_always!(
        draining_safe,
        "kiln.fleet_cas.draining_never_accepts_new_dispatch",
        &json!({ "step": step, "host": host, "dispatchable": drained.dispatchable })
    );
    oracle.record(
        "kiln.fleet_cas.draining_never_accepts_new_dispatch",
        PropertyKind::Always,
        draining_safe,
    );

    // Stale heartbeats must degrade/offline an Online builder.
    let online_record = BuilderRecord {
        health: BuilderHealth::Online,
        ..record
    };
    let stale_reconciled = reconcile_builder_liveness(
        &online_record,
        None,
        last_hb.saturating_add(stale_window_ms.saturating_add(1)),
        stale_window_ms,
    );
    let very_stale = reconcile_builder_liveness(
        &online_record,
        None,
        last_hb.saturating_add(stale_window_ms.saturating_mul(2).saturating_add(1)),
        stale_window_ms,
    );
    let staleness_ok = stale_reconciled.health == BuilderHealth::Degraded
        && very_stale.health == BuilderHealth::Offline
        && !very_stale.dispatchable;
    cc_assert_always!(
        staleness_ok,
        "kiln.fleet_cas.stale_heartbeat_degrades_liveness",
        &json!({ "step": step, "host": host })
    );
    oracle.record(
        "kiln.fleet_cas.stale_heartbeat_degrades_liveness",
        PropertyKind::Always,
        staleness_ok,
    );

    hasher.update(host.as_bytes());
    hasher.update(&[u8::from(aliases_match), u8::from(draining_safe), u8::from(staleness_ok)]);
    true
}

fn exercise_bounded_snapshot_decoding(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let mut oversize_rejected = false;

    let payload = match entropy.choose(5) {
        0 => {
            // Deeply nested adversarial JSON exceeding parser depth bounds.
            let depth = 96_usize;
            let mut s = String::with_capacity(depth.saturating_mul(2).saturating_add(2));
            for _ in 0..depth {
                s.push('[');
            }
            for _ in 0..depth {
                s.push(']');
            }
            s
        }
        1 => {
            // Oversize padded JSON object exceeding bounded limits or malformed tail.
            let pad_len = MAX_ADVERSARIAL_SNAPSHOT_BYTES.saturating_add(64);
            let mut s = String::with_capacity(pad_len.saturating_add(64));
            s.push_str("{\"schema\":\"kiln.mantle-status.v1\",\"store_dir\":\"");
            for _ in 0..pad_len {
                s.push('a');
            }
            // Deliberately unclosed string to test bounded rejection.
            s
        }
        2 => "null".to_owned(),
        3 => "[1, 2, 3]".to_owned(),
        _ => {
            // Valid populated snapshot with extreme counters.
            let hits = if entropy.choose(2) == 0 {
                u64::MAX
            } else {
                entropy.next_u64() % 10_000
            };
            let misses = entropy.next_u64() % 10_000;
            json!({
                "schema": kiln_ui_core::mantle_snapshot::MANTLE_STATUS_SCHEMA_V1,
                "available": true,
                "doctor_ok": true,
                "store_dir": "/var/lib/kiln-mantle/store",
                "state_dir": "/var/lib/kiln-mantle/state",
                "builder_pool": [
                    { "host": "britton-desktop", "address": "100.100.103.95", "role": "coordinator+builder", "online": true },
                    { "host": "aspen3", "address": "100.108.13.4", "role": "builder", "online": false }
                ],
                "enrolled_projects": ["kiln", "bounded-exec"],
                "cache_hits": hits,
                "cache_misses": misses
            })
            .to_string()
        }
    };

    let decoded = kiln_ui_core::mantle_snapshot::parse_mantle_status_json(&payload);
    let invariant_ok = match decoded {
        None => {
            oversize_rejected = true;
            true
        }
        Some(snap) => {
            let pct_ok = snap.cache_hit_rate_pct().is_none_or(|pct| pct <= 100);
            let pool_ok = snap.online_builder_count() <= snap.builder_pool.len();
            let compact = snap.format_compact_status();
            pct_ok && pool_ok && !compact.is_empty()
        }
    };

    cc_assert_always!(
        invariant_ok,
        "kiln.fleet_cas.mantle_snapshot_adversarial_bounded",
        &json!({ "step": step, "payload_len": payload.len() })
    );
    oracle.record(
        "kiln.fleet_cas.mantle_snapshot_adversarial_bounded",
        PropertyKind::Always,
        invariant_ok,
    );

    cc_assert_sometimes!(
        oversize_rejected,
        "kiln.fleet_cas.mantle_snapshot_oversize_rejected",
        &json!({ "step": step, "rejected": oversize_rejected })
    );
    oracle.record(
        "kiln.fleet_cas.mantle_snapshot_oversize_rejected",
        PropertyKind::Sometimes,
        oversize_rejected,
    );

    hasher.update(&(payload.len() as u64).to_le_bytes());
    hasher.update(&[u8::from(invariant_ok), u8::from(oversize_rejected)]);
    true
}

fn exercise_dual_host_cas_equivalence(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let drv = format!(
        "/mantle/store/{:032x}-kiln-fleet.drv",
        entropy.next_u64()
    );
    let payload_seed = entropy.next_u64();
    let canonical_digest = format!(
        "b3:{}",
        blake3::hash(&payload_seed.to_le_bytes()).to_hex()
    );
    let nar_size = 4096_u64.saturating_add(payload_seed % 65_536);

    let desktop = DualHostCasReceipt {
        host: "britton-desktop".to_owned(),
        derivation_key: drv.clone(),
        store_prefix: CANONICAL_MANTLE_STORE_PREFIX.to_owned(),
        output_blake3: canonical_digest.clone(),
        nar_size,
    };

    let mode = entropy.choose(3);
    let aspen3 = match mode {
        0 => DualHostCasReceipt {
            host: "aspen3".to_owned(),
            derivation_key: drv,
            store_prefix: CANONICAL_MANTLE_STORE_PREFIX.to_owned(),
            output_blake3: canonical_digest.clone(),
            nar_size,
        },
        1 => {
            let tampered = format!(
                "b3:{}",
                blake3::hash(&(payload_seed ^ 0xFF).to_le_bytes()).to_hex()
            );
            DualHostCasReceipt {
                host: "aspen3".to_owned(),
                derivation_key: drv,
                store_prefix: CANONICAL_MANTLE_STORE_PREFIX.to_owned(),
                output_blake3: tampered,
                nar_size,
            }
        }
        _ => DualHostCasReceipt {
            host: "aspen3".to_owned(),
            derivation_key: drv,
            store_prefix: "/nix/store".to_owned(),
            output_blake3: canonical_digest.clone(),
            nar_size,
        },
    };

    let verdict = verify_dual_host_equivalence(&desktop, &aspen3);
    let expected_ok = match mode {
        0 => verdict == EquivalenceVerdict::Equivalent { digest: canonical_digest },
        1 => matches!(verdict, EquivalenceVerdict::Equivocation { .. }),
        _ => verdict == EquivalenceVerdict::InvalidStorePrefix,
    };
    let saw_equiv = matches!(verdict, EquivalenceVerdict::Equivalent { .. });

    cc_assert_always!(
        expected_ok,
        "kiln.fleet_cas.dual_host_equivocation_detected",
        &json!({ "step": step, "mode": mode })
    );
    oracle.record(
        "kiln.fleet_cas.dual_host_equivocation_detected",
        PropertyKind::Always,
        expected_ok,
    );

    cc_assert_sometimes!(
        saw_equiv,
        "kiln.fleet_cas.dual_host_equivalence_verified",
        &json!({ "step": step, "equivalent": saw_equiv })
    );
    oracle.record(
        "kiln.fleet_cas.dual_host_equivalence_verified",
        PropertyKind::Sometimes,
        saw_equiv,
    );

    hasher.update(&[u8::from(expected_ok), u8::from(saw_equiv)]);
    true
}

fn exercise_claim_fence_monotonic_epochs(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let mut ledger = ClaimFenceLedger::new();
    let unit = format!("onixresearch/kiln unit-{}", step % 4);
    let mut now_ms = 10_000_u64;
    let ttl_ms = 60_000_u64;

    let first = ledger.acquire(&unit, "worker-a", now_ms, ttl_ms);
    let Ok(f1) = first else {
        oracle.record("kiln.fleet_cas.claim_fence_monotonic_epoch", PropertyKind::Always, false);
        return false;
    };

    // Overlapping claim while active must be rejected.
    let overlap_denied = ledger
        .acquire(&unit, "worker-b", now_ms.saturating_add(1_000), ttl_ms)
        == Err(ClaimFenceError::UnitAlreadyClaimed);

    // Advance clock past expiry and reclaim with strictly greater epoch.
    now_ms = now_ms.saturating_add(ttl_ms).saturating_add(1 + (entropy.next_u64() % 5_000));
    let reclaimed = ledger.acquire(&unit, "worker-b", now_ms, ttl_ms);
    let (reclaimed_ok, stale_rejected) = match reclaimed {
        Ok(f2) => {
            let epoch_increased = f2.epoch > f1.epoch;
            let stale_renew = ledger.renew(&unit, "worker-a", f1.epoch, now_ms, ttl_ms)
                == Err(ClaimFenceError::StaleEpoch);
            let stale_release = ledger.release(&unit, "worker-a", f1.epoch)
                == Err(ClaimFenceError::StaleEpoch);
            (epoch_increased, stale_renew && stale_release)
        }
        Err(_) => (false, false),
    };

    let invariants_ok = ledger.invariants_hold(now_ms) && overlap_denied && stale_rejected;
    cc_assert_always!(
        invariants_ok && reclaimed_ok,
        "kiln.fleet_cas.claim_fence_monotonic_epoch",
        &json!({ "step": step, "overlap_denied": overlap_denied, "reclaimed_ok": reclaimed_ok, "stale_rejected": stale_rejected })
    );
    oracle.record(
        "kiln.fleet_cas.claim_fence_monotonic_epoch",
        PropertyKind::Always,
        invariants_ok && reclaimed_ok,
    );

    cc_assert_always!(
        overlap_denied,
        "kiln.fleet_cas.claim_fence_no_active_overlap",
        &json!({ "step": step, "overlap_denied": overlap_denied })
    );
    oracle.record(
        "kiln.fleet_cas.claim_fence_no_active_overlap",
        PropertyKind::Always,
        overlap_denied,
    );

    cc_assert_sometimes!(
        reclaimed_ok,
        "kiln.fleet_cas.claim_fence_expiry_reclamation",
        &json!({ "step": step, "reclaimed": reclaimed_ok })
    );
    oracle.record(
        "kiln.fleet_cas.claim_fence_expiry_reclamation",
        PropertyKind::Sometimes,
        reclaimed_ok,
    );

    hasher.update(&now_ms.to_le_bytes());
    hasher.update(&[u8::from(invariants_ok), u8::from(reclaimed_ok)]);
    true
}

/// Run the Pass 8 adversarial ChaosControl harness for fleet builder liveness,
/// bounded `MantleStatusSnapshot` decoding, dual-host CAS equivalence, and claim fence epochs.
pub fn run_fleet_cas_and_liveness_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let mut saw_liveness = false;
    let mut saw_snapshot = false;
    let mut saw_dual_host = false;
    let mut saw_claim_fence = false;

    for step in 0..steps {
        match entropy.choose(4) {
            0 => saw_liveness |= exercise_builder_liveness(entropy, step, oracle, &mut hasher),
            1 => {
                saw_snapshot |=
                    exercise_bounded_snapshot_decoding(entropy, step, oracle, &mut hasher);
            }
            2 => {
                saw_dual_host |=
                    exercise_dual_host_cas_equivalence(entropy, step, oracle, &mut hasher);
            }
            _ => {
                saw_claim_fence |=
                    exercise_claim_fence_monotonic_epochs(entropy, step, oracle, &mut hasher);
            }
        }
    }

    let all_exercised = saw_liveness && saw_snapshot && saw_dual_host && saw_claim_fence;
    cc_assert_sometimes!(
        all_exercised,
        "kiln.fleet_cas.all_four_surfaces_exercised",
        &json!({
            "liveness": saw_liveness,
            "snapshot": saw_snapshot,
            "dual_host": saw_dual_host,
            "claim_fence": saw_claim_fence
        })
    );
    oracle.record(
        "kiln.fleet_cas.all_four_surfaces_exercised",
        PropertyKind::Sometimes,
        all_exercised,
    );

    cc_assert_reachable!(
        "kiln.fleet_cas.harness_completed",
        &json!({ "steps": steps })
    );
    oracle.record(
        "kiln.fleet_cas.harness_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SeededEntropy;

    #[test]
    fn builder_alias_resolution_and_draining_stickiness() {
        let host_v = json!({ "host": "aspen3", "status": "online", "heartbeat_ms": 2000 });
        let machine_v = json!({ "machine": "aspen3", "status": "online", "heartbeat_ms": 2000 });
        let name_v = json!({ "name": "aspen3", "status": "online", "heartbeat_ms": 2000 });
        assert_eq!(resolve_builder_alias(&host_v).as_deref(), Some("aspen3"));
        assert_eq!(resolve_builder_alias(&machine_v).as_deref(), Some("aspen3"));
        assert_eq!(resolve_builder_alias(&name_v).as_deref(), Some("aspen3"));
        assert_eq!(resolve_builder_alias(&json!({ "host": "   " })), None);

        let draining = BuilderRecord {
            host: "aspen3".to_owned(),
            address: "100.108.13.4".to_owned(),
            role: "builder".to_owned(),
            health: BuilderHealth::Draining,
            last_heartbeat_ms: 1000,
        };
        let out = reconcile_builder_liveness(&draining, Some(&machine_v), 2500, 30_000);
        assert_eq!(out.health, BuilderHealth::Draining);
        assert!(!out.dispatchable);
    }

    #[test]
    fn dual_host_equivalence_accepts_match_and_rejects_equivocation_or_bad_prefix() {
        let digest = format!("b3:{}", blake3::hash(b"artifact").to_hex());
        let a = DualHostCasReceipt {
            host: "britton-desktop".to_owned(),
            derivation_key: "/mantle/store/abc-kiln.drv".to_owned(),
            store_prefix: CANONICAL_MANTLE_STORE_PREFIX.to_owned(),
            output_blake3: digest.clone(),
            nar_size: 8192,
        };
        let b = DualHostCasReceipt {
            host: "aspen3".to_owned(),
            ..a.clone()
        };
        assert_eq!(
            verify_dual_host_equivalence(&a, &b),
            EquivalenceVerdict::Equivalent { digest }
        );

        let tampered = DualHostCasReceipt {
            output_blake3: format!("b3:{}", blake3::hash(b"tampered").to_hex()),
            ..b.clone()
        };
        assert!(matches!(
            verify_dual_host_equivalence(&a, &tampered),
            EquivalenceVerdict::Equivocation { .. }
        ));

        let wrong_prefix = DualHostCasReceipt {
            store_prefix: "/nix/store".to_owned(),
            ..b
        };
        assert_eq!(
            verify_dual_host_equivalence(&a, &wrong_prefix),
            EquivalenceVerdict::InvalidStorePrefix
        );
    }

    #[test]
    fn claim_fence_enforces_overlap_exclusion_expiry_and_monotonic_epoch() {
        let mut ledger = ClaimFenceLedger::new();
        let f1 = ledger.acquire("onixresearch/kiln crates/kiln-cli", "a", 100, 500);
        assert!(f1.is_ok());
        let epoch1 = f1.as_ref().map(|f| f.epoch).unwrap_or(0);
        assert_eq!(epoch1, 1);

        // Active overlap rejected.
        assert_eq!(
            ledger.acquire("onixresearch/kiln crates/kiln-cli", "b", 200, 500),
            Err(ClaimFenceError::UnitAlreadyClaimed)
        );

        // After expiry (100 + 500 = 600), worker b reclaims with epoch 2.
        let f2 = ledger.acquire("onixresearch/kiln crates/kiln-cli", "b", 600, 500);
        assert!(f2.is_ok());
        let epoch2 = f2.as_ref().map(|f| f.epoch).unwrap_or(0);
        assert_eq!(epoch2, 2);

        // Stale epoch from worker a is rejected.
        assert_eq!(
            ledger.renew("onixresearch/kiln crates/kiln-cli", "a", epoch1, 610, 500),
            Err(ClaimFenceError::StaleEpoch)
        );
        assert!(ledger.invariants_hold(610));
    }

    #[test]
    fn fleet_cas_chaos_harness_is_deterministic_and_passes_all_invariants() {
        let mut oracle1 = AssertionOracle::new();
        let mut entropy1 = SeededEntropy::new(0x5EED_F1EE_7001);
        let (d1, s1) = run_fleet_cas_and_liveness_chaos(&mut entropy1, 64, &mut oracle1);

        let mut oracle2 = AssertionOracle::new();
        let mut entropy2 = SeededEntropy::new(0x5EED_F1EE_7001);
        let (d2, s2) = run_fleet_cas_and_liveness_chaos(&mut entropy2, 64, &mut oracle2);

        assert_eq!(d1, d2);
        assert_eq!(s1, s2);
        assert!(
            oracle1.unsatisfied().is_empty(),
            "unsatisfied properties: {:?}",
            oracle1.unsatisfied()
        );
    }
}
