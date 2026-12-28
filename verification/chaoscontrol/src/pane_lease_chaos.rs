//! ChaosControl-guided adversarial harness for `kiln_fleet_core::multi_user::PaneLeaseRegistry`.
//!
//! Exercises concurrent principals, force-admin steals, observer heartbeats,
//! presence records, lease expiry, capacity pressure, and clock-edge saturation
//! (`u64::MAX`), verifying strict floor-control & monotonicity invariants.

use std::collections::BTreeMap;

use chaoscontrol_sdk::prelude::*;
use kiln_fleet_core::multi_user::{
    DEFAULT_PANE_LEASE_MS, MAX_TRACKED_PANES, PaneLeaseAcquireInput, PaneLeaseRegistry,
};
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

const PRINCIPALS: [&str; 4] = [
    "alice@onix.dev",
    "bob@onix.dev",
    "carol@onix.dev",
    "admin@onix.dev",
];
const MACHINES: [&str; 2] = ["britton-desktop", "aspen3"];
const PANES: [&str; 3] = ["t11", "w1:p1", "block:01234567-89ab-cdef-0123-456789abcde1"];

pub fn run_pane_lease_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut reg = PaneLeaseRegistry::new();
    let mut now_ms: u64 = 1_733_000_000_000;
    let mut high_water_fence: BTreeMap<(String, String), u64> = BTreeMap::new();
    let mut hasher = blake3::Hasher::new();

    let mut saw_conflict = false;
    let mut saw_admin_steal = false;
    let mut saw_clock_edge = false;

    for step in 0..steps {
        let m_idx = entropy.choose(MACHINES.len());
        let p_idx = entropy.choose(PANES.len());
        let u_idx = entropy.choose(PRINCIPALS.len());
        let machine = MACHINES.get(m_idx).copied().unwrap_or("britton-desktop");
        let pane_id = PANES.get(p_idx).copied().unwrap_or("t11");
        let principal = PRINCIPALS.get(u_idx).copied().unwrap_or("alice@onix.dev");
        let key = (machine.to_owned(), pane_id.to_owned());

        // Advance clock: small step, lease expiry jump, zero advance, or transient u64::MAX saturation probe.
        let call_now_ms = match entropy.choose(8) {
            0 => now_ms,
            1..=4 => {
                now_ms = now_ms.saturating_add(5_000);
                now_ms
            }
            5..=6 => {
                now_ms = now_ms.saturating_add(DEFAULT_PANE_LEASE_MS.saturating_add(1));
                now_ms
            }
            _ => {
                saw_clock_edge = true;
                u64::MAX
            }
        };

        let op = entropy.choose(6);
        match op {
            0 | 1 => {
                let force_admin = u_idx == 3 && entropy.choose(2) == 1;
                let ttl_ms = match entropy.choose(4) {
                    0 => None,
                    1 => Some(0),
                    2 => Some(15_000),
                    _ => Some(u64::MAX),
                };
                let pre_state = reg.state(machine, pane_id, call_now_ms);
                let res = reg.acquire(&PaneLeaseAcquireInput {
                    machine,
                    pane_id,
                    principal,
                    holder_machine: machine,
                    ttl_ms,
                    force_admin,
                    now_ms: call_now_ms,
                });
                match res {
                    Ok(dto) => {
                        if force_admin
                            && pre_state
                                .controller
                                .as_deref()
                                .is_some_and(|h| h != principal)
                        {
                            saw_admin_steal = true;
                        }
                        // Invariant 1: a successfully acquired lease MUST be active immediately
                        // at the acquisition timestamp (controller == Some(principal), fence > 0).
                        let active_now =
                            dto.controller.as_deref() == Some(principal) && dto.fence > 0;
                        cc_assert_always!(
                            active_now,
                            "kiln.pane_lease.acquired_lease_is_immediately_active",
                            &json!({
                                "step": step,
                                "now_ms": call_now_ms,
                                "principal": principal,
                                "dto_controller": dto.controller,
                                "dto_fence": dto.fence,
                                "dto_expires_ms": dto.expires_ms,
                            })
                        );
                        oracle.record(
                            "kiln.pane_lease.acquired_lease_is_immediately_active",
                            PropertyKind::Always,
                            active_now,
                        );

                        // Invariant 2: if lease is active, another non-admin principal at the same
                        // timestamp MUST be refused with Conflict (mutual exclusion).
                        let other_idx = (u_idx + 1) % PRINCIPALS.len();
                        let other = PRINCIPALS.get(other_idx).copied().unwrap_or("bob@onix.dev");
                        if active_now {
                            let race = reg.acquire(&PaneLeaseAcquireInput {
                                machine,
                                pane_id,
                                principal: other,
                                holder_machine: machine,
                                ttl_ms: Some(10_000),
                                force_admin: false,
                                now_ms: call_now_ms,
                            });
                            let excluded = race.is_err();
                            if excluded {
                                saw_conflict = true;
                            }
                            cc_assert_always!(
                                excluded,
                                "kiln.pane_lease.exclusive_control_safety",
                                &json!({
                                    "step": step,
                                    "holder": principal,
                                    "challenger": other,
                                    "now_ms": call_now_ms,
                                })
                            );
                            oracle.record(
                                "kiln.pane_lease.exclusive_control_safety",
                                PropertyKind::Always,
                                excluded,
                            );
                        }

                        let prev = high_water_fence.get(&key).copied().unwrap_or(0);
                        let mono = dto.fence >= prev;
                        cc_assert_always!(
                            mono,
                            "kiln.pane_lease.fence_monotonic",
                            &json!({ "prev": prev, "cur": dto.fence, "op": "acquire" })
                        );
                        oracle.record(
                            "kiln.pane_lease.fence_monotonic",
                            PropertyKind::Always,
                            mono,
                        );
                        if dto.fence > prev {
                            high_water_fence.insert(key.clone(), dto.fence);
                        }
                        hasher.update(&dto.fence.to_le_bytes());
                    }
                    Err(_) => {
                        saw_conflict = true;
                    }
                }
            }
            2 => {
                let force_admin = u_idx == 3 && entropy.choose(2) == 1;
                if let Ok(dto) = reg.release(machine, pane_id, principal, force_admin, call_now_ms)
                {
                    let prev = high_water_fence.get(&key).copied().unwrap_or(0);
                    let mono = dto.fence >= prev;
                    cc_assert_always!(
                        mono,
                        "kiln.pane_lease.fence_monotonic",
                        &json!({ "prev": prev, "cur": dto.fence, "op": "release" })
                    );
                    oracle.record(
                        "kiln.pane_lease.fence_monotonic",
                        PropertyKind::Always,
                        mono,
                    );
                }
            }
            3 => {
                let _ = reg.record_observer(machine, pane_id, principal, call_now_ms);
            }
            4 => {
                let _ = reg.check_control(machine, pane_id, principal, machine, call_now_ms);
            }
            _ => {
                reg.sweep_expired(call_now_ms);
            }
        }

        // Invariant 3: state() fence after any operation (including release/sweep) must never
        // regress below a previously observed non-zero fence for the same pane!
        let cur_state = reg.state(machine, pane_id, call_now_ms);
        let prev_hw = high_water_fence.get(&key).copied().unwrap_or(0);
        let state_mono = cur_state.fence >= prev_hw;
        cc_assert_always!(
            state_mono,
            "kiln.pane_lease.state_fence_never_regresses",
            &json!({
                "step": step,
                "machine": machine,
                "pane_id": pane_id,
                "prev_fence": prev_hw,
                "state_fence": cur_state.fence,
            })
        );
        oracle.record(
            "kiln.pane_lease.state_fence_never_regresses",
            PropertyKind::Always,
            state_mono,
        );

        let bounded =
            usize::try_from(reg.tracked_pane_count()).unwrap_or(usize::MAX) <= MAX_TRACKED_PANES;
        cc_assert_always!(
            bounded,
            "kiln.pane_lease.tracked_bounds",
            &json!({ "tracked": reg.tracked_pane_count() })
        );
        oracle.record(
            "kiln.pane_lease.tracked_bounds",
            PropertyKind::Always,
            bounded,
        );
    }

    cc_assert_sometimes!(
        saw_conflict,
        "kiln.pane_lease.conflict_exercised",
        &json!({ "saw_conflict": saw_conflict })
    );
    oracle.record(
        "kiln.pane_lease.conflict_exercised",
        PropertyKind::Sometimes,
        saw_conflict,
    );

    cc_assert_sometimes!(
        saw_admin_steal,
        "kiln.pane_lease.admin_steal_exercised",
        &json!({ "saw_admin_steal": saw_admin_steal })
    );
    oracle.record(
        "kiln.pane_lease.admin_steal_exercised",
        PropertyKind::Sometimes,
        saw_admin_steal,
    );

    cc_assert_sometimes!(
        saw_clock_edge,
        "kiln.pane_lease.clock_saturation_exercised",
        &json!({ "saw_clock_edge": saw_clock_edge })
    );
    oracle.record(
        "kiln.pane_lease.clock_saturation_exercised",
        PropertyKind::Sometimes,
        saw_clock_edge,
    );

    cc_assert_reachable!(
        "kiln.pane_lease.harness_completed",
        &json!({ "steps": steps })
    );
    oracle.record(
        "kiln.pane_lease.harness_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), steps)
}
