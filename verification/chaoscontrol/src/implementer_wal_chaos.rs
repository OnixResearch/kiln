//! Deterministic multi-seed ChaosControl harness exercising the real SQLite WAL
//! [`kiln_implementer::Implementer`] shell.
//!
//! Exercises:
//! - Real on-disk SQLite WAL claims (`Acquire`, `Renew`, `Widen`, `Narrow`,
//!   `ReportTouched`, `Release`, `Sweep`) with overlapping-scope exclusion and
//!   strictly monotonic fences.
//! - Stale-fence rejection fail-closed (`fleet_claim_stale`).
//! - Finalizer lifecycle (`Attach`, `RequestFinish`, `FailAttempt`, `Complete`,
//!   `OperatorForceClear`) persisted in SQLite WAL.
//! - Watch-log monotonic `rv` ordering, cursor-ahead rejection, and normalized
//!   fleet table parity (`verify_normalized_fleet_parity`).
//! - Abrupt drop + SQLite WAL reopen recovery verifying zero state or fence
//!   regression across crashes.

// r[impl kiln.assurance.chaoscontrol_real_shells]

use std::collections::{BTreeMap, BTreeSet};

use chaoscontrol_sdk::prelude::*;
use kiln_fleet_core::claims::{
    ClaimCommand, ClaimOutcome, FleetAgent, FleetClaim, MIN_CLAIM_LEASE_MS,
};
use kiln_fleet_core::finalizers::{
    AttemptLifecyclePhase, FinalizerCommand, FinalizerKey, FinalizerState, TargetOutcome,
};
use kiln_fleet_core::scope::{FleetScope, contains_scope, parse_scope};
use kiln_fleet_core::watch::WatchError;
use kiln_impl_core::Enrollment;
use kiln_implementer::{DualWriteMode, Implementer};
use kiln_types::ContentId;
use serde_json::json;
use tempfile::TempDir;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

const WAL_COORDINATOR: &str = "chaos-wal-coordinator";
const WAL_REPO: &str = "onixresearch/kiln";
const WAL_BASE_EPOCH_MS: u64 = 1_760_000_000_000;
const WAL_DEFAULT_LEASE_MS: u64 = 10 * MIN_CLAIM_LEASE_MS;

#[derive(Clone, Debug)]
struct TrackedClaim {
    identity: ContentId,
    fence: u64,
    scope_index: usize,
    holder_index: usize,
}

#[derive(Clone, Debug)]
struct WalHarnessState {
    now_ms: u64,
    last_fence_seen: u64,
    last_watch_rv: u64,
    tracked_claims: Vec<TrackedClaim>,
    stale_fences: Vec<(ContentId, u64)>,
    finalizer_attempts: Vec<String>,
    saw_acquire: bool,
    saw_overlap_conflict: bool,
    saw_renew: bool,
    saw_widen_or_narrow: bool,
    saw_stale_fence_rejected: bool,
    saw_finalizer_drain: bool,
    saw_crash_reopen: bool,
    saw_watch_delta: bool,
}

impl WalHarnessState {
    fn new() -> Self {
        Self {
            now_ms: WAL_BASE_EPOCH_MS,
            last_fence_seen: 0,
            last_watch_rv: 0,
            tracked_claims: Vec::new(),
            stale_fences: Vec::new(),
            finalizer_attempts: Vec::new(),
            saw_acquire: false,
            saw_overlap_conflict: false,
            saw_renew: false,
            saw_widen_or_narrow: false,
            saw_stale_fence_rejected: false,
            saw_finalizer_drain: false,
            saw_crash_reopen: false,
            saw_watch_delta: false,
        }
    }
}

fn default_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from([WAL_REPO.to_owned()]),
        actors: BTreeSet::from(["chaos-operator".to_owned()]),
    }
}

fn candidate_scopes() -> [(&'static str, &'static str); 6] {
    [
        ("onixresearch/kiln", "crates/kiln-cli"),
        ("onixresearch/kiln", "crates/kiln-cli/src"),
        ("onixresearch/kiln", "crates/kiln-fleet"),
        ("onixresearch/kiln", "crates/kiln-fleet/src"),
        ("onixresearch/kiln", "crates/kiln-sim"),
        ("onixresearch/kiln", "crates/kiln-web-service"),
    ]
}

fn make_agent(idx: usize) -> FleetAgent {
    FleetAgent {
        tool: "chaos-agent".to_owned(),
        host: format!("aspen{}", (idx % 3).saturating_add(1)),
        session: format!("sess-{idx}"),
    }
}

fn scope_at(idx: usize) -> Option<FleetScope> {
    let scopes = candidate_scopes();
    let &(target, path) = scopes.get(idx % scopes.len())?;
    parse_scope(target, path).ok()
}

/// Pairwise exclusion check across all live SQLite-persisted claims at `now_ms`.
fn live_claims_mutually_exclusive(claims: &[FleetClaim], now_ms: u64) -> bool {
    let live: Vec<&FleetClaim> = claims.iter().filter(|c| c.is_live(now_ms)).collect();
    for (i, left) in live.iter().enumerate() {
        for right in live.iter().skip(i.saturating_add(1)) {
            if left.holder == right.holder {
                continue;
            }
            if contains_scope(&left.scope, &right.scope)
                || contains_scope(&right.scope, &left.scope)
            {
                return false;
            }
        }
    }
    true
}

/// Point-in-time SQLite WAL snapshot compared across an abrupt drop + reopen.
pub struct WalReopenSnapshot<'a> {
    pub claims: &'a BTreeMap<ContentId, FleetClaim>,
    pub finalizers: &'a BTreeMap<String, FinalizerState>,
    pub head_rv: u64,
    pub next_fence: u64,
}

/// Evaluate SQLite WAL crash/reopen durability invariants between a snapshot
/// taken before abrupt drop and a snapshot read back after reopening.
#[must_use]
pub fn evaluate_wal_reopen_invariants(
    before: &WalReopenSnapshot<'_>,
    after: &WalReopenSnapshot<'_>,
) -> bool {
    before.claims == after.claims
        && before.finalizers == after.finalizers
        && after.head_rv >= before.head_rv
        && after.next_fence >= before.next_fence
}

fn record_wal_reopen_check(
    before: &WalReopenSnapshot<'_>,
    after: &WalReopenSnapshot<'_>,
    oracle: &mut AssertionOracle,
) -> bool {
    let ok = evaluate_wal_reopen_invariants(before, after);
    cc_assert_always!(
        ok,
        "kiln.implementer_wal.crash_reopen_durability_exact",
        &json!({
            "before_claims": before.claims.len(),
            "after_claims": after.claims.len(),
            "before_finalizers": before.finalizers.len(),
            "after_finalizers": after.finalizers.len(),
            "before_head_rv": before.head_rv,
            "after_head_rv": after.head_rv,
            "before_next_fence": before.next_fence,
            "after_next_fence": after.next_fence,
        })
    );
    oracle.record(
        "kiln.implementer_wal.crash_reopen_durability_exact",
        PropertyKind::Always,
        ok,
    );
    ok
}

fn check_watch_and_parity(
    implementer: &mut Implementer,
    state: &mut WalHarnessState,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let watch_result = implementer.fleet_watch_since(state.last_watch_rv);
    let watch_ok = match watch_result {
        Ok(Ok((head_rv, events))) => {
            let mut monotonic = head_rv >= state.last_watch_rv;
            let mut prev = state.last_watch_rv;
            for ev in &events {
                if ev.rv <= prev {
                    monotonic = false;
                }
                prev = ev.rv;
                hasher.update(&ev.rv.to_le_bytes());
                hasher.update(ev.key.as_bytes());
            }
            if !events.is_empty() {
                state.saw_watch_delta = true;
            }
            state.last_watch_rv = head_rv;
            monotonic
        }
        Ok(Err(WatchError::TooOld {
            current_head_rv, ..
        })) => {
            state.last_watch_rv = current_head_rv;
            true
        }
        Ok(Err(WatchError::CursorAhead { .. } | WatchError::InvalidEvent { .. })) | Err(_) => false,
    };
    cc_assert_always!(
        watch_ok,
        "kiln.implementer_wal.watch_log_strictly_monotonic",
        &json!({ "head_rv": state.last_watch_rv })
    );
    oracle.record(
        "kiln.implementer_wal.watch_log_strictly_monotonic",
        PropertyKind::Always,
        watch_ok,
    );

    // Probing a cursor strictly ahead of head_rv must ALWAYS fail closed.
    let ahead_rv = state.last_watch_rv.saturating_add(7);
    let ahead_rejected = matches!(
        implementer.fleet_watch_since(ahead_rv),
        Ok(Err(WatchError::CursorAhead { .. }))
    );
    cc_assert_always!(
        ahead_rejected,
        "kiln.implementer_wal.watch_cursor_ahead_rejected",
        &json!({ "ahead_rv": ahead_rv })
    );
    oracle.record(
        "kiln.implementer_wal.watch_cursor_ahead_rejected",
        PropertyKind::Always,
        ahead_rejected,
    );

    let parity_ok = implementer
        .verify_normalized_fleet_parity()
        .is_ok_and(|report| report.in_sync);
    cc_assert_always!(
        parity_ok,
        "kiln.implementer_wal.normalized_table_parity",
        &json!({ "head_rv": state.last_watch_rv })
    );
    oracle.record(
        "kiln.implementer_wal.normalized_table_parity",
        PropertyKind::Always,
        parity_ok,
    );
}

fn step_acquire(
    implementer: &mut Implementer,
    entropy: &mut dyn ChaosEntropy,
    state: &mut WalHarnessState,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let scope_idx = entropy.choose(candidate_scopes().len());
    let holder_idx = entropy.choose(4);
    let Some(scope) = scope_at(scope_idx) else {
        return;
    };
    let cmd = ClaimCommand::Acquire {
        scope,
        holder: make_agent(holder_idx),
        purpose: format!("chaos-wal-acquire-{scope_idx}-{holder_idx}"),
        lease_ms: WAL_DEFAULT_LEASE_MS,
        attempt: None,
    };
    if let Ok((outcome, _effects)) =
        implementer.fleet_claim(cmd, state.now_ms, WAL_COORDINATOR, &[])
    {
        match outcome {
            ClaimOutcome::Granted(claim) => {
                let monotonic = claim.fence > state.last_fence_seen;
                cc_assert_always!(
                    monotonic,
                    "kiln.implementer_wal.fence_strictly_monotonic",
                    &json!({ "prev": state.last_fence_seen, "next": claim.fence })
                );
                oracle.record(
                    "kiln.implementer_wal.fence_strictly_monotonic",
                    PropertyKind::Always,
                    monotonic,
                );
                state.last_fence_seen = claim.fence;
                state.saw_acquire = true;
                hasher.update(b"granted");
                hasher.update(&claim.fence.to_le_bytes());
                state.tracked_claims.push(TrackedClaim {
                    identity: claim.identity,
                    fence: claim.fence,
                    scope_index: scope_idx,
                    holder_index: holder_idx,
                });
            }
            ClaimOutcome::Existing(claim) => {
                hasher.update(b"existing");
                hasher.update(&claim.fence.to_le_bytes());
            }
            ClaimOutcome::Conflict(_conflict) => {
                state.saw_overlap_conflict = true;
                hasher.update(b"conflict");
            }
            _ => {}
        }
    }
}

fn step_renew_or_touched(
    implementer: &mut Implementer,
    entropy: &mut dyn ChaosEntropy,
    state: &mut WalHarnessState,
    hasher: &mut blake3::Hasher,
) {
    if state.tracked_claims.is_empty() {
        return;
    }
    let idx = entropy.choose(state.tracked_claims.len());
    let Some(entry) = state.tracked_claims.get(idx).cloned() else {
        return;
    };
    if entropy.choose(2) == 0 {
        let cmd = ClaimCommand::Renew {
            identity: entry.identity.clone(),
            fence: entry.fence,
            lease_ms: WAL_DEFAULT_LEASE_MS,
        };
        if let Ok((ClaimOutcome::Renewed(claim), _)) =
            implementer.fleet_claim(cmd, state.now_ms, WAL_COORDINATOR, &[])
        {
            state.saw_renew = true;
            hasher.update(b"renewed");
            hasher.update(&claim.fence.to_le_bytes());
            hasher.update(&claim.expires_ms.to_le_bytes());
        }
    } else {
        let cmd = ClaimCommand::ReportTouched {
            identity: entry.identity,
            fence: entry.fence,
            files: vec![format!("crates/kiln-cli/src/file_{}.rs", entry.scope_index)],
            pinned: Vec::new(),
        };
        if let Ok((ClaimOutcome::Touched(claim), _)) =
            implementer.fleet_claim(cmd, state.now_ms, WAL_COORDINATOR, &[])
        {
            hasher.update(b"touched");
            hasher.update(&(claim.touched.len() as u64).to_le_bytes());
        }
    }
}

fn step_widen_or_narrow(
    implementer: &mut Implementer,
    entropy: &mut dyn ChaosEntropy,
    state: &mut WalHarnessState,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    if state.tracked_claims.is_empty() {
        return;
    }
    let idx = entropy.choose(state.tracked_claims.len());
    let Some(entry) = state.tracked_claims.get(idx).cloned() else {
        return;
    };
    // Scopes 0/1 are parent/child (`crates/kiln-cli` vs `crates/kiln-cli/src`),
    // scopes 2/3 are parent/child (`crates/kiln-fleet` vs `crates/kiln-fleet/src`).
    let (is_widen, target_idx) = match entry.scope_index {
        1 => (true, 0),
        0 => (false, 1),
        3 => (true, 2),
        2 => (false, 3),
        _ => return,
    };
    let Some(new_scope) = scope_at(target_idx) else {
        return;
    };
    let cmd = if is_widen {
        ClaimCommand::Widen {
            identity: entry.identity.clone(),
            fence: entry.fence,
            new_scope,
            lease_ms: WAL_DEFAULT_LEASE_MS,
        }
    } else {
        ClaimCommand::Narrow {
            identity: entry.identity.clone(),
            fence: entry.fence,
            new_scope,
        }
    };
    if let Ok((outcome, _)) = implementer.fleet_claim(cmd, state.now_ms, WAL_COORDINATOR, &[]) {
        match outcome {
            ClaimOutcome::Widened(claim) | ClaimOutcome::Narrowed(claim) => {
                let monotonic = claim.fence >= entry.fence;
                cc_assert_always!(
                    monotonic,
                    "kiln.implementer_wal.resize_fence_non_decreasing",
                    &json!({ "old_fence": entry.fence, "new_fence": claim.fence })
                );
                oracle.record(
                    "kiln.implementer_wal.resize_fence_non_decreasing",
                    PropertyKind::Always,
                    monotonic,
                );
                if claim.fence > entry.fence {
                    state
                        .stale_fences
                        .push((entry.identity.clone(), entry.fence));
                    state.last_fence_seen = state.last_fence_seen.max(claim.fence);
                }
                if let Some(slot) = state.tracked_claims.get_mut(idx) {
                    slot.fence = claim.fence;
                    slot.scope_index = target_idx;
                }
                state.saw_widen_or_narrow = true;
                hasher.update(if is_widen { b"widened" } else { b"narrowed" });
                hasher.update(&claim.fence.to_le_bytes());
            }
            ClaimOutcome::Conflict(_) => {
                state.saw_overlap_conflict = true;
                hasher.update(b"resize_conflict");
            }
            _ => {}
        }
    }
}

fn step_release_and_stale_probe(
    implementer: &mut Implementer,
    entropy: &mut dyn ChaosEntropy,
    state: &mut WalHarnessState,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    // First probe any recorded stale fence (from release/resize/bogus fence).
    if let Some((stale_id, stale_fence)) = state.stale_fences.last().cloned() {
        let stale_cmd = ClaimCommand::Renew {
            identity: stale_id,
            fence: stale_fence,
            lease_ms: WAL_DEFAULT_LEASE_MS,
        };
        let rejected = implementer
            .fleet_claim(stale_cmd, state.now_ms, WAL_COORDINATOR, &[])
            .is_err();
        cc_assert_always!(
            rejected,
            "kiln.implementer_wal.stale_fence_rejected_fail_closed",
            &json!({ "stale_fence": stale_fence })
        );
        oracle.record(
            "kiln.implementer_wal.stale_fence_rejected_fail_closed",
            PropertyKind::Always,
            rejected,
        );
        state.saw_stale_fence_rejected |= rejected;
        hasher.update(&[u8::from(rejected)]);
    }

    if state.tracked_claims.is_empty() {
        return;
    }
    let idx = entropy.choose(state.tracked_claims.len());
    let Some(entry) = state.tracked_claims.get(idx).cloned() else {
        return;
    };
    // Probe wrong fence (fence + 99) before real release: MUST fail closed!
    let wrong_fence = entry.fence.saturating_add(99);
    let wrong_rejected = implementer
        .fleet_claim(
            ClaimCommand::Release {
                identity: entry.identity.clone(),
                fence: wrong_fence,
                note: "wrong-fence-probe".to_owned(),
            },
            state.now_ms,
            WAL_COORDINATOR,
            &[],
        )
        .is_err();
    cc_assert_always!(
        wrong_rejected,
        "kiln.implementer_wal.wrong_fence_release_rejected",
        &json!({ "expected_fence": entry.fence, "wrong_fence": wrong_fence })
    );
    oracle.record(
        "kiln.implementer_wal.wrong_fence_release_rejected",
        PropertyKind::Always,
        wrong_rejected,
    );
    state.saw_stale_fence_rejected |= wrong_rejected;

    // Now release with the real fence.
    let cmd = ClaimCommand::Release {
        identity: entry.identity.clone(),
        fence: entry.fence,
        note: format!("release-holder-{}", entry.holder_index),
    };
    if let Ok((ClaimOutcome::Released(claim), _)) =
        implementer.fleet_claim(cmd, state.now_ms, WAL_COORDINATOR, &[])
    {
        state.stale_fences.push((entry.identity, entry.fence));
        let _ = state.tracked_claims.swap_remove(idx);
        hasher.update(b"released");
        hasher.update(&claim.fence.to_le_bytes());
    }
}

fn step_finalizer_lifecycle(
    implementer: &mut Implementer,
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    state: &mut WalHarnessState,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let attempt_id = if state.finalizer_attempts.len() < 3 && entropy.choose(2) == 0 {
        let id = format!("wal-attempt-{}", state.finalizer_attempts.len());
        state.finalizer_attempts.push(id.clone());
        id
    } else if let Some(existing) = state
        .finalizer_attempts
        .get(entropy.choose(state.finalizer_attempts.len().max(1)))
    {
        existing.clone()
    } else {
        let id = "wal-attempt-0".to_owned();
        state.finalizer_attempts.push(id.clone());
        id
    };

    let current = implementer
        .fleet_finalizers()
        .ok()
        .and_then(|map| map.get(&attempt_id).cloned())
        .unwrap_or_default();

    let cmd = match current.phase {
        AttemptLifecyclePhase::Running => {
            if current.pending.len() < 2 {
                let key = if current.pending.contains(&FinalizerKey::WorktreePruned) {
                    FinalizerKey::ClaimReleased
                } else {
                    FinalizerKey::WorktreePruned
                };
                FinalizerCommand::Attach { key }
            } else {
                FinalizerCommand::RequestFinish {
                    target: if step.is_multiple_of(2) {
                        TargetOutcome::Succeeded
                    } else {
                        TargetOutcome::Cancelled
                    },
                    now_ms: state.now_ms,
                }
            }
        }
        AttemptLifecyclePhase::Terminating { .. } => {
            let Some(&key) = current.pending.iter().next() else {
                return;
            };
            match entropy.choose(3) {
                0 => FinalizerCommand::FailAttempt {
                    key,
                    error: format!("transient-io-error-step-{step}"),
                    now_ms: state.now_ms,
                },
                1 => FinalizerCommand::Complete {
                    key,
                    now_ms: state.now_ms,
                },
                _ => FinalizerCommand::OperatorForceClear {
                    key,
                    operator: "chaos-operator".to_owned(),
                    reason: "chaos-force-clear".to_owned(),
                    now_ms: state.now_ms,
                },
            }
        }
        AttemptLifecyclePhase::FinalizerStuck { stuck_key, .. } => {
            FinalizerCommand::OperatorForceClear {
                key: stuck_key,
                operator: "chaos-operator".to_owned(),
                reason: "clear-stuck-finalizer".to_owned(),
                now_ms: state.now_ms,
            }
        }
        AttemptLifecyclePhase::Terminal { .. } => return,
    };

    if let Ok((next_state, _effects, rv)) =
        implementer.fleet_step_finalizer(&attempt_id, cmd, state.now_ms)
    {
        let terminal_only_when_cleared =
            !next_state.phase.is_terminal() || next_state.pending.is_empty();
        cc_assert_always!(
            terminal_only_when_cleared,
            "kiln.implementer_wal.finalizer_terminal_only_when_all_cleared",
            &json!({ "attempt": attempt_id, "rv": rv })
        );
        oracle.record(
            "kiln.implementer_wal.finalizer_terminal_only_when_all_cleared",
            PropertyKind::Always,
            terminal_only_when_cleared,
        );
        if next_state.phase.is_terminal() {
            state.saw_finalizer_drain = true;
        }
        hasher.update(b"fin");
        hasher.update(&rv.to_le_bytes());
    }
}

/// Run the deterministic multi-seed real SQLite WAL [`Implementer`] chaos harness.
pub fn run_implementer_wal_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let bounded_steps = steps.clamp(12, 48);

    let Ok(temp_dir) = TempDir::new() else {
        cc_assert_always!(
            false,
            "kiln.implementer_wal.tempdir_available",
            &json!({ "error": "TempDir::new failed" })
        );
        oracle.record(
            "kiln.implementer_wal.tempdir_available",
            PropertyKind::Always,
            false,
        );
        return ("tempdir-error".to_owned(), 0);
    };
    let db_path = temp_dir.path().join("implementer_wal_chaos.sqlite3");
    let Ok(mut implementer) = Implementer::open_wal(&db_path, default_enrollment()) else {
        cc_assert_always!(
            false,
            "kiln.implementer_wal.open_wal_succeeded",
            &json!({ "error": "Implementer::open_wal failed" })
        );
        oracle.record(
            "kiln.implementer_wal.open_wal_succeeded",
            PropertyKind::Always,
            false,
        );
        return ("open-wal-error".to_owned(), 0);
    };
    implementer.set_dual_write_mode(DualWriteMode::Enabled);

    let mut state = WalHarnessState::new();

    for step in 0..bounded_steps {
        let dt_ms = u64::try_from(entropy.choose(60_000).saturating_add(1_000)).unwrap_or(1_000);
        state.now_ms = state.now_ms.saturating_add(dt_ms);

        // Deterministic operation schedule ensuring all real-shell surfaces fire.
        let op = match step {
            0 | 1 => 0, // acquire claims (exercises grant & contention)
            2 => 1,     // renew/touched
            3 => 2,     // widen/narrow
            4..=8 => 4, // drive a finalizer lifecycle through attach -> finish -> clear
            _ => entropy.choose(6),
        };

        match op {
            0 => step_acquire(&mut implementer, entropy, &mut state, oracle, &mut hasher),
            1 => step_renew_or_touched(&mut implementer, entropy, &mut state, &mut hasher),
            2 => step_widen_or_narrow(&mut implementer, entropy, &mut state, oracle, &mut hasher),
            3 => step_release_and_stale_probe(
                &mut implementer,
                entropy,
                &mut state,
                oracle,
                &mut hasher,
            ),
            4 => step_finalizer_lifecycle(
                &mut implementer,
                entropy,
                step,
                &mut state,
                oracle,
                &mut hasher,
            ),
            _ => {
                // Advance time occasionally past lease expiry and run Sweep.
                if entropy.choose(3) == 0 {
                    state.now_ms = state.now_ms.saturating_add(WAL_DEFAULT_LEASE_MS);
                }
                if let Ok((ClaimOutcome::Swept(swept_ids), _)) =
                    implementer.fleet_claim(ClaimCommand::Sweep, state.now_ms, WAL_COORDINATOR, &[])
                {
                    hasher.update(b"sweep");
                    hasher.update(&(swept_ids.len() as u64).to_le_bytes());
                    for id in &swept_ids {
                        if let Some(pos) =
                            state.tracked_claims.iter().position(|c| &c.identity == id)
                        {
                            let removed = state.tracked_claims.swap_remove(pos);
                            state.stale_fences.push((removed.identity, removed.fence));
                        }
                    }
                }
            }
        }

        // Check global live-claim exclusion invariant on real SQLite state.
        if let Ok(fleet) = implementer.fleet_state() {
            let all_claims: Vec<FleetClaim> = fleet.claims.claims.values().cloned().collect();
            let exclusive = live_claims_mutually_exclusive(&all_claims, state.now_ms);
            cc_assert_always!(
                exclusive,
                "kiln.implementer_wal.live_claims_mutually_exclusive",
                &json!({ "step": step, "claim_count": all_claims.len() })
            );
            oracle.record(
                "kiln.implementer_wal.live_claims_mutually_exclusive",
                PropertyKind::Always,
                exclusive,
            );
        }

        // Periodic abrupt drop + SQLite WAL reopen recovery check.
        if step > 0 && (step % 11 == 0 || step.saturating_add(1) == bounded_steps) {
            let before_fleet = implementer.fleet_state().ok();
            let before_head_rv = implementer.fleet_head_rv().unwrap_or(0);
            drop(implementer);

            let Ok(mut reopened) = Implementer::open_wal(&db_path, default_enrollment()) else {
                cc_assert_always!(
                    false,
                    "kiln.implementer_wal.reopen_wal_succeeded",
                    &json!({ "step": step })
                );
                oracle.record(
                    "kiln.implementer_wal.reopen_wal_succeeded",
                    PropertyKind::Always,
                    false,
                );
                return ("reopen-error".to_owned(), step);
            };
            reopened.set_dual_write_mode(DualWriteMode::Enabled);
            let after_fleet = reopened.fleet_state().ok();
            let after_head_rv = reopened.fleet_head_rv().unwrap_or(0);
            if let (Some(before), Some(after)) = (before_fleet, after_fleet) {
                let before_snap = WalReopenSnapshot {
                    claims: &before.claims.claims,
                    finalizers: &before.finalizers,
                    head_rv: before_head_rv,
                    next_fence: before.claims.next_fence,
                };
                let after_snap = WalReopenSnapshot {
                    claims: &after.claims.claims,
                    finalizers: &after.finalizers,
                    head_rv: after_head_rv,
                    next_fence: after.claims.next_fence,
                };
                let durable = record_wal_reopen_check(&before_snap, &after_snap, oracle);
                state.saw_crash_reopen |= durable;
                hasher.update(b"reopen");
                hasher.update(&after_head_rv.to_le_bytes());
                hasher.update(&after.claims.next_fence.to_le_bytes());
            }
            check_watch_and_parity(&mut reopened, &mut state, oracle, &mut hasher);
            implementer = reopened;
        }
    }

    cc_assert_sometimes!(
        state.saw_acquire,
        "kiln.implementer_wal.acquire_exercised",
        &json!({ "saw": state.saw_acquire })
    );
    oracle.record(
        "kiln.implementer_wal.acquire_exercised",
        PropertyKind::Sometimes,
        state.saw_acquire,
    );

    cc_assert_sometimes!(
        state.saw_overlap_conflict,
        "kiln.implementer_wal.overlap_conflict_exercised",
        &json!({ "saw": state.saw_overlap_conflict })
    );
    oracle.record(
        "kiln.implementer_wal.overlap_conflict_exercised",
        PropertyKind::Sometimes,
        state.saw_overlap_conflict,
    );

    cc_assert_sometimes!(
        state.saw_renew,
        "kiln.implementer_wal.renew_exercised",
        &json!({ "saw": state.saw_renew })
    );
    oracle.record(
        "kiln.implementer_wal.renew_exercised",
        PropertyKind::Sometimes,
        state.saw_renew,
    );

    cc_assert_sometimes!(
        state.saw_widen_or_narrow,
        "kiln.implementer_wal.widen_narrow_exercised",
        &json!({ "saw": state.saw_widen_or_narrow })
    );
    oracle.record(
        "kiln.implementer_wal.widen_narrow_exercised",
        PropertyKind::Sometimes,
        state.saw_widen_or_narrow,
    );

    cc_assert_sometimes!(
        state.saw_stale_fence_rejected,
        "kiln.implementer_wal.stale_fence_rejected_exercised",
        &json!({ "saw": state.saw_stale_fence_rejected })
    );
    oracle.record(
        "kiln.implementer_wal.stale_fence_rejected_exercised",
        PropertyKind::Sometimes,
        state.saw_stale_fence_rejected,
    );

    cc_assert_sometimes!(
        state.saw_finalizer_drain,
        "kiln.implementer_wal.finalizer_drain_exercised",
        &json!({ "saw": state.saw_finalizer_drain })
    );
    oracle.record(
        "kiln.implementer_wal.finalizer_drain_exercised",
        PropertyKind::Sometimes,
        state.saw_finalizer_drain,
    );

    cc_assert_sometimes!(
        state.saw_crash_reopen && state.saw_watch_delta,
        "kiln.implementer_wal.crash_reopen_and_watch_exercised",
        &json!({
            "reopen": state.saw_crash_reopen,
            "watch_delta": state.saw_watch_delta,
        })
    );
    oracle.record(
        "kiln.implementer_wal.crash_reopen_and_watch_exercised",
        PropertyKind::Sometimes,
        state.saw_crash_reopen && state.saw_watch_delta,
    );

    cc_assert_reachable!(
        "kiln.implementer_wal.harness_completed",
        &json!({ "steps": bounded_steps })
    );
    oracle.record(
        "kiln.implementer_wal.harness_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), bounded_steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SeededEntropy;

    // r[verify kiln.assurance.chaoscontrol_real_shells]
    #[test]
    fn implementer_wal_chaos_is_deterministic_across_seeds() {
        let mut oracle_a = AssertionOracle::new();
        let mut oracle_b = AssertionOracle::new();
        for seed in 1_u64..=4 {
            let mut e1 = SeededEntropy::new(seed ^ 0xA11E_5A17);
            let mut e2 = SeededEntropy::new(seed ^ 0xA11E_5A17);
            let (d1, s1) = run_implementer_wal_chaos(&mut e1, 36, &mut oracle_a);
            let (d2, s2) = run_implementer_wal_chaos(&mut e2, 36, &mut oracle_b);
            assert_eq!(
                d1, d2,
                "WAL digest must replay deterministically for seed {seed}"
            );
            assert_eq!(s1, s2);
        }
        assert!(
            oracle_a.unsatisfied().is_empty(),
            "unsatisfied WAL properties: {:?}",
            oracle_a.unsatisfied()
        );
        assert_eq!(oracle_a.tallies(), oracle_b.tallies());
    }

    // r[verify kiln.assurance.chaoscontrol_real_shells.scenario]
    #[test]
    fn implementer_wal_negative_fence_regression_fails_closed() {
        let mut oracle = AssertionOracle::new();
        let empty_claims = BTreeMap::new();
        let empty_finalizers = BTreeMap::new();
        // Inject a synthetic WAL reopen fence regression (next_fence dropped from 5 -> 3).
        let before = WalReopenSnapshot {
            claims: &empty_claims,
            finalizers: &empty_finalizers,
            head_rv: 10,
            next_fence: 5,
        };
        let after = WalReopenSnapshot {
            claims: &empty_claims,
            finalizers: &empty_finalizers,
            head_rv: 10,
            next_fence: 3,
        };
        let ok = record_wal_reopen_check(&before, &after, &mut oracle);
        assert!(!ok, "fence regression across WAL reopen must fail closed");
        assert!(
            oracle
                .unsatisfied()
                .iter()
                .any(|name| name == "kiln.implementer_wal.crash_reopen_durability_exact"),
            "oracle must record unsatisfied durability invariant"
        );
    }
}
