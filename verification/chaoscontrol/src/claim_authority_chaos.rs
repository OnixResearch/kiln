//! ChaosControl-guided adversarial harness for `kiln_fleet_core::claims::FleetClaimRegistry`
//! and `ResourceLease` mutual exclusion, auto-carving, widening/narrowing, waiter cleanup,
//! and whole-repository cap enforcement.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use chaoscontrol_sdk::prelude::*;
use kiln_fleet_core::claims::{
    AUTO_CARVE_GRACE_MS, ClaimCommand, ClaimContext, ClaimOutcome, FleetAgent, FleetClaim,
    FleetClaimRegistry, MAX_OPEN_CLAIMS_PER_HOLDER, MAX_WHOLE_CLAIMS_PER_HOLDER,
    MAX_WHOLE_MACHINE_CLAIMS_PER_HOLDER, MAX_WHOLE_MACHINE_LEASE_MS, MAX_WHOLE_REPO_LEASE_MS,
    MAX_WHOLE_REPO_RENEWALS, MIN_CLAIM_LEASE_MS, MS_PER_MINUTE, ResourceLeaseRequest,
    ResourceLockMode, ResourceLockRequest, acquire_resource_leases, decide, release_resource_lease,
    renew_resource_lease, sweep_resource_leases,
};
use kiln_fleet_core::scope::{FleetScope, parse_scope};
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

const REPO: &str = "onixresearch/kiln";
const MACHINE: &str = "aspen3";
const PATHS: [&str; 6] = [
    ".",
    "crates/a",
    "crates/a/sub",
    "crates/b",
    "crates/c",
    "crates/d",
];
const RESOURCES: [&str; 2] = ["deploy/aspen3", "gpu/pool"];

fn agent(idx: usize) -> FleetAgent {
    let (tool, host, session) = match idx % 4 {
        0 => ("antigravity", "britton-desktop", "sess-alpha"),
        1 => ("omp", "aspen3", "sess-beta"),
        2 => ("claude", "britton-desktop", "sess-gamma"),
        _ => ("codex", "aspen3", "sess-delta"),
    };
    FleetAgent {
        tool: tool.to_owned(),
        host: host.to_owned(),
        session: session.to_owned(),
    }
}

fn scope_for(idx: usize) -> Option<FleetScope> {
    if idx == 6 {
        parse_scope(MACHINE, "system").ok()
    } else {
        let path = PATHS.get(idx % PATHS.len()).copied().unwrap_or("crates/a");
        parse_scope(REPO, path).ok()
    }
}

fn claims_conflict(left: &FleetClaim, right: &FleetClaim) -> bool {
    let right_hits_left = right.all_scopes().any(|scope| left.overlaps_scope(scope));
    let left_hits_right = left.all_scopes().any(|scope| right.overlaps_scope(scope));
    right_hits_left && left_hits_right
}

fn path_contains(outer: &str, inner: &str) -> bool {
    match inner.strip_prefix(outer) {
        Some("") => true,
        Some(rest) => outer.ends_with('/') || rest.starts_with('/'),
        None => false,
    }
}

fn path_overlaps(left: &str, right: &str) -> bool {
    path_contains(left, right) || path_contains(right, left)
}

fn unit_protected_by(entries: &[String], unit: &str) -> bool {
    entries.iter().any(|entry| path_overlaps(entry, unit))
}

fn verify_registry_invariants(
    registry: &FleetClaimRegistry,
    now_ms: u64,
    prev_next_fence: u64,
    step: usize,
    oracle: &mut AssertionOracle,
) {
    let live_claims: Vec<&FleetClaim> = registry.live(now_ms).collect();

    // Invariant 1: No two live claims belonging to DIFFERENT holders may overlap.
    let mut pairwise_disjoint = true;
    let mut conflict_pair: Option<(String, String)> = None;
    for (i, left) in live_claims.iter().enumerate() {
        for right in live_claims.iter().skip(i + 1) {
            if left.holder != right.holder && claims_conflict(left, right) {
                pairwise_disjoint = false;
                conflict_pair = Some((
                    format!(
                        "{}:{} (extra={:?}, carved={:?})",
                        left.holder.session,
                        left.scope.text(),
                        left.extra_scopes.len(),
                        left.carved_units
                    ),
                    format!(
                        "{}:{} (extra={:?}, carved={:?})",
                        right.holder.session,
                        right.scope.text(),
                        right.extra_scopes.len(),
                        right.carved_units
                    ),
                ));
                break;
            }
        }
        if !pairwise_disjoint {
            break;
        }
    }
    cc_assert_always!(
        pairwise_disjoint,
        "kiln.claim_authority.pairwise_disjoint_live_holders",
        &json!({ "step": step, "now_ms": now_ms, "conflict": conflict_pair })
    );
    oracle.record(
        "kiln.claim_authority.pairwise_disjoint_live_holders",
        PropertyKind::Always,
        pairwise_disjoint,
    );

    // Invariant 2: Holder bounds & whole-repo / whole-machine lease caps must never be exceeded.
    let mut per_holder: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    let mut caps_ok = true;
    for claim in &live_claims {
        let entry = per_holder
            .entry(claim.holder.session.as_str())
            .or_insert((0, 0, 0));
        entry.0 = entry.0.saturating_add(1);
        if claim.scope.is_whole() {
            entry.1 = entry.1.saturating_add(1);
        }
        if claim.scope.is_whole_machine() {
            entry.2 = entry.2.saturating_add(1);
        }
        if claim.scope.is_whole_repo()
            && (claim.renew_count > MAX_WHOLE_REPO_RENEWALS
                || claim.expires_ms.saturating_sub(now_ms) > MAX_WHOLE_REPO_LEASE_MS)
        {
            caps_ok = false;
        }
        if claim.scope.is_whole_machine()
            && claim.expires_ms.saturating_sub(now_ms) > MAX_WHOLE_MACHINE_LEASE_MS
        {
            caps_ok = false;
        }
    }
    for (total, whole, whole_machine) in per_holder.values().copied() {
        if total > MAX_OPEN_CLAIMS_PER_HOLDER
            || whole > MAX_WHOLE_CLAIMS_PER_HOLDER
            || whole_machine > MAX_WHOLE_MACHINE_CLAIMS_PER_HOLDER
        {
            caps_ok = false;
        }
    }
    cc_assert_always!(
        caps_ok,
        "kiln.claim_authority.holder_bounds_and_whole_caps",
        &json!({ "step": step, "now_ms": now_ms })
    );
    oracle.record(
        "kiln.claim_authority.holder_bounds_and_whole_caps",
        PropertyKind::Always,
        caps_ok,
    );

    // Invariant 3: Fences are strictly monotonic and unique across all claims & resource leases.
    let mut fences = BTreeSet::new();
    let mut fences_ok = registry.next_fence >= prev_next_fence;
    for claim in registry.claims.values() {
        if claim.fence >= registry.next_fence || !fences.insert(claim.fence) {
            fences_ok = false;
        }
    }
    for lease in registry.resource_leases.values() {
        if lease.fence >= registry.next_fence || !fences.insert(lease.fence) {
            fences_ok = false;
        }
    }
    cc_assert_always!(
        fences_ok,
        "kiln.claim_authority.fences_strictly_monotonic",
        &json!({ "step": step, "next_fence": registry.next_fence, "prev": prev_next_fence })
    );
    oracle.record(
        "kiln.claim_authority.fences_strictly_monotonic",
        PropertyKind::Always,
        fences_ok,
    );

    // Invariant 4: Resource lease exclusive & counting-permit invariants.
    let mut exclusive_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut counting_state: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
    let mut resource_ok = true;
    for lease in registry
        .resource_leases
        .values()
        .filter(|l| l.is_live(now_ms))
    {
        for req in &lease.resources {
            match req.mode {
                ResourceLockMode::Exclusive => {
                    if counting_state.contains_key(req.resource.as_str()) {
                        resource_ok = false;
                    }
                    let count = exclusive_counts.entry(req.resource.as_str()).or_insert(0);
                    *count = count.saturating_add(1);
                    if *count > 1 {
                        resource_ok = false;
                    }
                }
                ResourceLockMode::Counting { limit } => {
                    if exclusive_counts.contains_key(req.resource.as_str()) {
                        resource_ok = false;
                    }
                    let entry = counting_state
                        .entry(req.resource.as_str())
                        .or_insert((limit.get(), 0));
                    if entry.0 != limit.get() {
                        resource_ok = false;
                    }
                    entry.1 = entry.1.saturating_add(1);
                    if entry.1 > entry.0 {
                        resource_ok = false;
                    }
                }
            }
        }
    }
    cc_assert_always!(
        resource_ok,
        "kiln.resource_lease.exclusive_and_counting_safety",
        &json!({ "step": step, "now_ms": now_ms })
    );
    oracle.record(
        "kiln.resource_lease.exclusive_and_counting_safety",
        PropertyKind::Always,
        resource_ok,
    );
}

#[allow(clippy::too_many_lines)]
pub fn run_claim_authority_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut registry = FleetClaimRegistry::default();
    let mut now_ms: u64 = 1_733_100_000_000;
    let mut hasher = blake3::Hasher::new();

    let mut saw_carve = false;
    let mut saw_widen_or_narrow = false;
    let mut saw_waiter_sweep = false;
    let mut saw_resource_contention = false;

    for step in 0..steps {
        let prev_next_fence = registry.next_fence;

        // Advance logical clock: keep claims live long enough for multi-step interactions
        // (acquire -> touch -> waiter -> carve -> sweep -> renew/widen/narrow) while still
        // testing grace periods and expiry.
        match entropy.choose(10) {
            0..=3 => {}
            4..=6 => now_ms = now_ms.saturating_add(MS_PER_MINUTE),
            7..=8 => now_ms = now_ms.saturating_add(AUTO_CARVE_GRACE_MS.saturating_add(1)),
            _ => now_ms = now_ms.saturating_add(MAX_WHOLE_REPO_LEASE_MS.saturating_add(1)),
        }

        let ctx = ClaimContext {
            now_ms,
            attempts: &[],
            foreign: &[],
            coordinator: "britton-desktop",
        };
        let holder = agent(entropy.choose(4));

        match entropy.choose(12) {
            // 0..=1: AcquireSet (single, multi-scope, or force_whole `.`)
            0 | 1 => {
                let want_whole = entropy.choose(3) == 0;
                let scopes: Vec<FleetScope> = if want_whole {
                    scope_for(0).into_iter().collect()
                } else {
                    let s1 = scope_for(1 + entropy.choose(5));
                    let s2 = if entropy.choose(2) == 0 {
                        scope_for(1 + entropy.choose(5))
                    } else {
                        None
                    };
                    s1.into_iter().chain(s2).collect()
                };
                let pinned: Vec<String> = if entropy.choose(3) == 0 {
                    vec![
                        PATHS
                            .get(1 + entropy.choose(5))
                            .copied()
                            .unwrap_or("crates/a")
                            .to_owned(),
                    ]
                } else {
                    Vec::new()
                };
                let lease_ms = if want_whole {
                    MAX_WHOLE_REPO_LEASE_MS
                } else {
                    MIN_CLAIM_LEASE_MS.saturating_mul(10)
                };
                let cmd = ClaimCommand::AcquireSet {
                    scopes,
                    holder,
                    purpose: format!("chaos-set-{step}"),
                    lease_ms,
                    attempt: None,
                    force_whole: want_whole,
                    whole_reason: want_whole.then(|| "repo-wide refactor".to_owned()),
                    pinned,
                    known_units: vec!["crates/a".to_owned(), "crates/b".to_owned()],
                    holder_pid: None,
                    rex_block_id: None,
                };
                if let Ok((next, outcome, effects)) = decide(&registry, cmd, &ctx) {
                    if !effects.is_empty()
                        && next
                            .claims
                            .values()
                            .any(|claim| !claim.carved_units.is_empty())
                    {
                        saw_carve = true;
                    }
                    if matches!(outcome, ClaimOutcome::Widened(_)) {
                        saw_widen_or_narrow = true;
                    }
                    registry = next;
                }
            }
            // 2: Single Acquire (including whole-machine system claims)
            2 => {
                if let Some(scope) = scope_for(entropy.choose(7)) {
                    let lease_ms = if scope.is_whole_repo() {
                        MAX_WHOLE_REPO_LEASE_MS
                    } else if scope.is_whole_machine() {
                        MAX_WHOLE_MACHINE_LEASE_MS
                    } else {
                        MIN_CLAIM_LEASE_MS.saturating_mul(15)
                    };
                    let cmd = ClaimCommand::Acquire {
                        scope,
                        holder,
                        purpose: format!("chaos-acq-{step}"),
                        lease_ms,
                        attempt: None,
                    };
                    if let Ok((next, _, _)) = decide(&registry, cmd, &ctx) {
                        registry = next;
                    }
                }
            }
            // 3: ReportTouched on an open live claim
            3 => {
                let live: Vec<FleetClaim> = registry.live(now_ms).cloned().collect();
                if let Some(target) = live.get(entropy.choose(live.len().max(1))) {
                    let file = format!(
                        "{}/mod.rs",
                        PATHS
                            .get(1 + entropy.choose(5))
                            .copied()
                            .unwrap_or("crates/a")
                    );
                    let cmd = ClaimCommand::ReportTouched {
                        identity: target.identity.clone(),
                        fence: target.fence,
                        files: vec![file],
                        pinned: Vec::new(),
                    };
                    if let Ok((next, _, _)) = decide(&registry, cmd, &ctx) {
                        registry = next;
                    }
                }
            }
            // 4: RegisterWaiter from a different holder against a live claim
            4 => {
                let live: Vec<FleetClaim> = registry.live(now_ms).cloned().collect();
                if let Some(target) = live.get(entropy.choose(live.len().max(1))) {
                    let waiter_agent = (0..4)
                        .map(agent)
                        .find(|cand| *cand != target.holder)
                        .unwrap_or_else(|| agent(0));
                    if let Some(req_scope) = scope_for(1 + entropy.choose(5)) {
                        let cmd = ClaimCommand::RegisterWaiter {
                            claim_identity: target.identity.clone(),
                            waiter: waiter_agent,
                            requested_scope: req_scope,
                        };
                        if let Ok((next, _, _)) = decide(&registry, cmd, &ctx) {
                            registry = next;
                        }
                    }
                }
            }
            // 5: Renew (exercises whole-repo renewal cap & auto_narrow_whole!)
            5 => {
                let live: Vec<FleetClaim> = registry.live(now_ms).cloned().collect();
                if let Some(target) = live.get(entropy.choose(live.len().max(1))) {
                    let lease_ms = if target.scope.is_whole_repo() {
                        MAX_WHOLE_REPO_LEASE_MS
                    } else if target.scope.is_whole_machine() {
                        MAX_WHOLE_MACHINE_LEASE_MS
                    } else {
                        MIN_CLAIM_LEASE_MS.saturating_mul(15)
                    };
                    let cmd = ClaimCommand::Renew {
                        identity: target.identity.clone(),
                        fence: target.fence,
                        lease_ms,
                    };
                    if let Ok((next, outcome, _)) = decide(&registry, cmd, &ctx) {
                        if matches!(outcome, ClaimOutcome::Narrowed(_)) {
                            saw_widen_or_narrow = true;
                        }
                        registry = next;
                    }
                }
            }
            // 6: Widen (verifies widen preserves ALL prior scopes including extra_scopes!)
            6 => {
                let live: Vec<FleetClaim> = registry.live(now_ms).cloned().collect();
                if let Some(target) = live.get(entropy.choose(live.len().max(1))) {
                    let widen_scope = match entropy.choose(2) {
                        0 => parse_scope(REPO, "crates/a").ok(),
                        _ => parse_scope(REPO, ".").ok(),
                    };
                    if let Some(new_scope) = widen_scope {
                        let lease_ms = if new_scope.is_whole_repo() {
                            MAX_WHOLE_REPO_LEASE_MS
                        } else {
                            MIN_CLAIM_LEASE_MS.saturating_mul(15)
                        };
                        let cmd = ClaimCommand::Widen {
                            identity: target.identity.clone(),
                            fence: target.fence,
                            new_scope,
                            lease_ms,
                        };
                        if let Ok((next, outcome, _)) = decide(&registry, cmd, &ctx) {
                            if let ClaimOutcome::Widened(ref new_claim) = outcome {
                                saw_widen_or_narrow = true;
                                let preserves_all = target
                                    .all_scopes()
                                    .all(|old_s| new_claim.covers_scope(old_s));
                                cc_assert_always!(
                                    preserves_all,
                                    "kiln.claim_authority.widen_preserves_all_prior_scopes",
                                    &json!({
                                        "step": step,
                                        "old_primary": target.scope.text(),
                                        "old_extra_len": target.extra_scopes.len(),
                                        "new_primary": new_claim.scope.text(),
                                        "new_extra_len": new_claim.extra_scopes.len(),
                                    })
                                );
                                oracle.record(
                                    "kiln.claim_authority.widen_preserves_all_prior_scopes",
                                    PropertyKind::Always,
                                    preserves_all,
                                );
                                let no_orphan_waiters = !next
                                    .waiters
                                    .iter()
                                    .any(|w| w.claim_identity == target.identity);
                                cc_assert_always!(
                                    no_orphan_waiters,
                                    "kiln.claim_authority.resize_clears_retired_waiters",
                                    &json!({ "step": step, "op": "widen" })
                                );
                                oracle.record(
                                    "kiln.claim_authority.resize_clears_retired_waiters",
                                    PropertyKind::Always,
                                    no_orphan_waiters,
                                );
                            }
                            registry = next;
                        }
                    }
                }
            }
            // 7: Narrow
            7 => {
                let live: Vec<FleetClaim> = registry.live(now_ms).cloned().collect();
                if let Some(target) = live.get(entropy.choose(live.len().max(1)))
                    && let Some(new_scope) = scope_for(1 + entropy.choose(5))
                {
                    let cmd = ClaimCommand::Narrow {
                        identity: target.identity.clone(),
                        fence: target.fence,
                        new_scope,
                    };
                    if let Ok((next, outcome, _)) = decide(&registry, cmd, &ctx) {
                        if matches!(outcome, ClaimOutcome::Narrowed(_)) {
                            saw_widen_or_narrow = true;
                            let no_orphan_waiters = !next
                                .waiters
                                .iter()
                                .any(|w| w.claim_identity == target.identity);
                            cc_assert_always!(
                                no_orphan_waiters,
                                "kiln.claim_authority.resize_clears_retired_waiters",
                                &json!({ "step": step, "op": "narrow" })
                            );
                            oracle.record(
                                "kiln.claim_authority.resize_clears_retired_waiters",
                                PropertyKind::Always,
                                no_orphan_waiters,
                            );
                        }
                        registry = next;
                    }
                }
            }
            // 8: Sweep (checks that sweep_waiters NEVER carves an actively touched unit!)
            8 => {
                let pre_touched: BTreeMap<_, (Vec<String>, Vec<String>)> = registry
                    .live(now_ms)
                    .map(|c| {
                        (
                            c.identity.clone(),
                            (c.touched.clone(), c.carved_units.clone()),
                        )
                    })
                    .collect();
                let had_waiters = !registry.waiters.is_empty();
                if let Ok((next, _, _)) = decide(&registry, ClaimCommand::Sweep, &ctx) {
                    if had_waiters {
                        saw_waiter_sweep = true;
                    }
                    let mut carve_safe = true;
                    for (id, (touched, prev_carved)) in &pre_touched {
                        if let Some(after) = next.claims.get(id) {
                            for unit in &after.carved_units {
                                if !prev_carved.contains(unit) && unit_protected_by(touched, unit) {
                                    carve_safe = false;
                                }
                            }
                        }
                    }
                    cc_assert_always!(
                        carve_safe,
                        "kiln.claim_authority.sweep_carve_respects_touched",
                        &json!({ "step": step, "now_ms": now_ms })
                    );
                    oracle.record(
                        "kiln.claim_authority.sweep_carve_respects_touched",
                        PropertyKind::Always,
                        carve_safe,
                    );
                    registry = next;
                }
            }
            // 9: Release
            9 => {
                let live: Vec<FleetClaim> = registry.live(now_ms).cloned().collect();
                if let Some(target) = live.get(entropy.choose(live.len().max(1))) {
                    let cmd = ClaimCommand::Release {
                        identity: target.identity.clone(),
                        fence: target.fence,
                        note: "chaos release".to_owned(),
                    };
                    if let Ok((next, _, _)) = decide(&registry, cmd, &ctx) {
                        registry = next;
                    }
                }
            }
            // 10..=11: ResourceLease acquire / renew / release / sweep
            _ => match entropy.choose(4) {
                0 | 1 => {
                    let res_name = RESOURCES
                        .get(entropy.choose(RESOURCES.len()))
                        .copied()
                        .unwrap_or("deploy/aspen3")
                        .to_owned();
                    let mode = if res_name == "gpu/pool" {
                        ResourceLockMode::Counting {
                            limit: NonZeroU32::new(2).unwrap_or(NonZeroU32::MIN),
                        }
                    } else {
                        ResourceLockMode::Exclusive
                    };
                    let req = ResourceLeaseRequest {
                        resources: vec![ResourceLockRequest {
                            resource: res_name,
                            mode,
                        }],
                        holder,
                        purpose: format!("chaos-res-{step}"),
                        lease_ms: MIN_CLAIM_LEASE_MS.saturating_mul(30),
                        attempt: None,
                    };
                    match acquire_resource_leases(&registry, req, now_ms) {
                        Ok((next, _)) => registry = next,
                        Err(_) => saw_resource_contention = true,
                    }
                }
                2 => {
                    let live_res: Vec<_> = registry
                        .resource_leases
                        .values()
                        .filter(|l| l.is_live(now_ms))
                        .cloned()
                        .collect();
                    if let Some(lease) = live_res.get(entropy.choose(live_res.len().max(1))) {
                        if entropy.choose(2) == 0 {
                            if let Ok((next, _)) = renew_resource_lease(
                                &registry,
                                &lease.identity,
                                lease.fence,
                                MIN_CLAIM_LEASE_MS.saturating_mul(5),
                                now_ms,
                            ) {
                                registry = next;
                            }
                        } else if let Ok((next, _)) = release_resource_lease(
                            &registry,
                            &lease.identity,
                            lease.fence,
                            "done".to_owned(),
                            now_ms,
                        ) {
                            registry = next;
                        }
                    }
                }
                _ => {
                    let (next, _) = sweep_resource_leases(&registry, now_ms);
                    registry = next;
                }
            },
        }

        verify_registry_invariants(&registry, now_ms, prev_next_fence, step, oracle);
        hasher.update(&registry.next_fence.to_le_bytes());
    }

    cc_assert_sometimes!(
        saw_carve,
        "kiln.claim_authority.carve_exercised",
        &json!({ "saw_carve": saw_carve })
    );
    oracle.record(
        "kiln.claim_authority.carve_exercised",
        PropertyKind::Sometimes,
        saw_carve,
    );

    cc_assert_sometimes!(
        saw_widen_or_narrow,
        "kiln.claim_authority.resize_exercised",
        &json!({ "saw_widen_or_narrow": saw_widen_or_narrow })
    );
    oracle.record(
        "kiln.claim_authority.resize_exercised",
        PropertyKind::Sometimes,
        saw_widen_or_narrow,
    );

    cc_assert_sometimes!(
        saw_waiter_sweep,
        "kiln.claim_authority.waiter_sweep_exercised",
        &json!({ "saw_waiter_sweep": saw_waiter_sweep })
    );
    oracle.record(
        "kiln.claim_authority.waiter_sweep_exercised",
        PropertyKind::Sometimes,
        saw_waiter_sweep,
    );

    cc_assert_sometimes!(
        saw_resource_contention,
        "kiln.resource_lease.contention_exercised",
        &json!({ "saw_resource_contention": saw_resource_contention })
    );
    oracle.record(
        "kiln.resource_lease.contention_exercised",
        PropertyKind::Sometimes,
        saw_resource_contention,
    );

    cc_assert_reachable!(
        "kiln.claim_authority.harness_completed",
        &json!({ "steps": steps })
    );
    oracle.record(
        "kiln.claim_authority.harness_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), steps)
}
