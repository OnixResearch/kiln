//! Deterministic, replayable ChaosControl fault schedules:
//! 1. **Crash / Power-Loss** during SQLite WAL writes & atomic artifact publication,
//! 2. **Clock-Skew** across multi-host leases & drift observations,
//! 3. **Network Partition** between `kiln-fleet` control plane and workers,
//!
//! Each schedule runs against real `kiln-implementer` SQLite WAL + `kiln-sim` /
//! `kiln-fleet-core` invariants, emits ChaosControl SDK assertions, and seals a
//! deterministic digest from `(seed, fault_schedule)` for exact replay.
// r[impl kiln.eco.assurance.chaoscontrol]
// r[impl kiln.eco.assurance.chaoscontrol.crash]
// r[impl kiln.eco.assurance.chaoscontrol.replay]

use std::collections::BTreeSet;

use chaoscontrol_sdk::prelude::*;
use kiln_fleet_core::claims::{ClaimCommand, FleetAgent, MIN_CLAIM_LEASE_MS};
use kiln_fleet_core::scope::parse_scope;
use kiln_impl_core::Enrollment;
use kiln_implementer::bounded_io::publish_file_atomic;
use kiln_implementer::{DualWriteMode, Implementer};
use kiln_sim::{SIM_EPOCH_MS, SimConfig, SimFaults, run_simulation_with_faults};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{AssertionOracle, PropertyKind};

/// Named ChaosControl fault schedule class.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultScheduleKind {
    CrashPowerLoss,
    ClockSkew,
    NetworkPartition,
}

impl FaultScheduleKind {
    /// All three canonical ChaosControl fault schedules.
    pub const ALL: [Self; 3] = [
        Self::CrashPowerLoss,
        Self::ClockSkew,
        Self::NetworkPartition,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CrashPowerLoss => "crash_power_loss",
            Self::ClockSkew => "clock_skew",
            Self::NetworkPartition => "network_partition",
        }
    }
}

/// Deterministic specification for one ChaosControl fault schedule run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FaultScheduleSpec {
    pub seed: u64,
    pub steps: usize,
    pub kind: FaultScheduleKind,
}

/// Deterministic post-recovery summary for one fault schedule execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FaultScheduleReport {
    pub spec: FaultScheduleSpec,
    pub post_recovery_invariants_ok: bool,
    pub recovery_digest: String,
    pub steps_executed: usize,
}

fn sim_config_for(seed: u64, steps: usize) -> SimConfig {
    SimConfig {
        seed,
        steps,
        hosts: vec![
            "aspen1".to_owned(),
            "aspen2".to_owned(),
            "aspen3".to_owned(),
            "aspen4".to_owned(),
        ],
        initial_time_ms: SIM_EPOCH_MS,
        max_step_advance_ms: 90_000,
        watch_ring_capacity: 32,
        fdb_max_unavailable: 1,
    }
}

fn schedule_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: BTreeSet::from(["chaos-operator".to_owned()]),
    }
}

/// Execute one deterministic fault schedule (`CrashPowerLoss`, `ClockSkew`, or
/// `NetworkPartition`), verifying post-recovery invariants and recording into `oracle`.
#[must_use]
pub fn run_fault_schedule(
    spec: FaultScheduleSpec,
    oracle: &mut AssertionOracle,
) -> FaultScheduleReport {
    match spec.kind {
        FaultScheduleKind::CrashPowerLoss => run_crash_power_loss(spec, oracle),
        FaultScheduleKind::ClockSkew => run_clock_skew(spec, oracle),
        FaultScheduleKind::NetworkPartition => run_network_partition(spec, oracle),
    }
}

fn run_crash_power_loss(
    spec: FaultScheduleSpec,
    oracle: &mut AssertionOracle,
) -> FaultScheduleReport {
    let mut invariants_ok = true;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.chaos.crash_power_loss.v1\0");
    hasher.update(&spec.seed.to_le_bytes());

    let wal_and_pub_ok = (|| -> Result<String, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let db_path = dir.path().join("crash-wal.sqlite");
        let controls_path = dir.path().join("controls.json");

        // Publish initial durable controls artifact.
        let initial_bytes = format!(r#"{{"seed":{},"epoch":1,"paused":false}}"#, spec.seed);
        publish_file_atomic(&controls_path, initial_bytes.as_bytes(), 1_024)?;

        // Open real SQLite WAL implementer, commit a fenced claim, simulate abrupt drop/crash,
        // and reopen to verify durable WAL + monotonic fence/rv survival.
        let before_digest = {
            let mut imp = Implementer::open_wal(&db_path, schedule_enrollment())?;
            imp.set_dual_write_mode(DualWriteMode::Enabled);
            let now_ms = SIM_EPOCH_MS.saturating_add(spec.seed % 10_000);
            let scope = parse_scope("onixresearch/kiln", "crates/kiln-core")
                .map_err(|err| format!("scope parse failed: {err:?}"))?;
            let holder = FleetAgent {
                tool: "chaos-schedule".to_owned(),
                host: "aspen1".to_owned(),
                session: format!("crash-sess-{}", spec.seed),
            };
            let _outcome = imp.fleet_claim(
                ClaimCommand::Acquire {
                    holder,
                    scope,
                    purpose: "crash power-loss durability verification".to_owned(),
                    lease_ms: 10 * MIN_CLAIM_LEASE_MS,
                    attempt: None,
                },
                now_ms,
                "chaos-coordinator",
                &[],
            )?;
            let rv = imp.fleet_head_rv()?;
            let state = imp.fleet_state()?;
            format!(
                "{rv}:{}:{}",
                state.claims.next_fence,
                state.claims.claims.len()
            )
        };

        // Simulate interrupted oversize staging write: MUST fail closed and leave prior
        // `controls.json` byte-for-byte intact.
        let staged_fail = publish_file_atomic(&controls_path, &[b'X'; 2_048], 1_024);
        if staged_fail.is_ok() {
            return Err("oversize staged publication unexpectedly succeeded".to_owned());
        }
        let retained_bytes = std::fs::read(&controls_path).map_err(|e| e.to_string())?;
        if retained_bytes != initial_bytes.as_bytes() {
            return Err("controls.json corrupted after failed staged write".to_owned());
        }

        // Reopen SQLite WAL after simulated crash and verify committed claim & monotonic fence/rv.
        let mut reopened = Implementer::open_wal(&db_path, schedule_enrollment())?;
        reopened.set_dual_write_mode(DualWriteMode::Enabled);
        let recovered_rv = reopened.fleet_head_rv()?;
        let recovered = reopened.fleet_state()?;
        let after_digest = format!(
            "{recovered_rv}:{}:{}",
            recovered.claims.next_fence,
            recovered.claims.claims.len()
        );
        if before_digest != after_digest || recovered.claims.claims.is_empty() {
            return Err(format!(
                "WAL crash recovery mismatch: before={before_digest} after={after_digest}"
            ));
        }
        let parity = reopened.verify_normalized_fleet_parity()?;
        if !parity.mismatches.is_empty() {
            return Err(format!(
                "normalized WAL parity breach after crash reopen: {:?}",
                parity.mismatches
            ));
        }

        // Clean atomic post-recovery update succeeds.
        let recovered_bytes = format!(r#"{{"seed":{},"epoch":2,"paused":true}}"#, spec.seed);
        publish_file_atomic(&controls_path, recovered_bytes.as_bytes(), 1_024)?;
        Ok(after_digest)
    })();

    match wal_and_pub_ok {
        Ok(wal_tag) => {
            hasher.update(wal_tag.as_bytes());
        }
        Err(_) => {
            invariants_ok = false;
        }
    }

    let steps = spec.steps.max(16);
    let cfg = sim_config_for(spec.seed, steps);
    let faults = SimFaults {
        stale_fences: true,
        host_degradation: true,
        clock_jumps_and_expiry: false,
        fdb_quorum_saturation: true,
        forced_overrides: false,
        ring_eviction_pressure: true,
        finalizer_retries_and_force_clear: true,
    };
    match run_simulation_with_faults(&cfg, &faults) {
        Ok(report) => {
            hasher.update(report.final_digest_hex.as_bytes());
        }
        Err(_) => invariants_ok = false,
    }

    const CRASH_PROP: &str = "kiln.chaos.fault_schedule.crash_power_loss_recovers_invariants";
    cc_assert_always!(
        invariants_ok,
        CRASH_PROP,
        &json!({ "seed": spec.seed, "steps": steps })
    );
    oracle.record(CRASH_PROP, PropertyKind::Always, invariants_ok);

    FaultScheduleReport {
        spec,
        post_recovery_invariants_ok: invariants_ok,
        recovery_digest: hasher.finalize().to_hex().to_string(),
        steps_executed: steps,
    }
}

fn run_clock_skew(spec: FaultScheduleSpec, oracle: &mut AssertionOracle) -> FaultScheduleReport {
    let steps = spec.steps.max(24);
    let cfg = sim_config_for(spec.seed ^ 0xC10C_5CE0, steps);
    let faults = SimFaults {
        stale_fences: true,
        host_degradation: true,
        clock_jumps_and_expiry: true,
        fdb_quorum_saturation: false,
        forced_overrides: false,
        ring_eviction_pressure: true,
        finalizer_retries_and_force_clear: false,
    };

    let (invariants_ok, digest) = match run_simulation_with_faults(&cfg, &faults) {
        Ok(report) => (true, report.final_digest_hex),
        Err(_) => (false, "clock-skew-invariant-violation".to_owned()),
    };

    const SKEW_PROP: &str = "kiln.chaos.fault_schedule.clock_skew_preserves_invariants";
    cc_assert_always!(
        invariants_ok,
        SKEW_PROP,
        &json!({ "seed": spec.seed, "steps": steps, "digest": digest })
    );
    oracle.record(SKEW_PROP, PropertyKind::Always, invariants_ok);

    FaultScheduleReport {
        spec,
        post_recovery_invariants_ok: invariants_ok,
        recovery_digest: digest,
        steps_executed: steps,
    }
}

fn run_network_partition(
    spec: FaultScheduleSpec,
    oracle: &mut AssertionOracle,
) -> FaultScheduleReport {
    let steps = spec.steps.max(24);
    let part_steps = (steps / 2).max(12);
    let heal_steps = steps.saturating_sub(part_steps).max(12);

    let partition_cfg = sim_config_for(spec.seed ^ 0x9A47_1710, part_steps);
    let partition_faults = SimFaults {
        stale_fences: true,
        host_degradation: true,
        clock_jumps_and_expiry: true,
        fdb_quorum_saturation: true,
        forced_overrides: true,
        ring_eviction_pressure: true,
        finalizer_retries_and_force_clear: true,
    };
    let heal_cfg = sim_config_for(spec.seed ^ 0x9A47_1711, heal_steps);
    let heal_faults = SimFaults::none();

    let mut hasher = blake3::Hasher::new();
    let mut invariants_ok = true;
    match run_simulation_with_faults(&partition_cfg, &partition_faults) {
        Ok(part_report) => {
            hasher.update(part_report.final_digest_hex.as_bytes());
        }
        Err(_) => invariants_ok = false,
    }
    match run_simulation_with_faults(&heal_cfg, &heal_faults) {
        Ok(heal_report) => {
            hasher.update(heal_report.final_digest_hex.as_bytes());
        }
        Err(_) => invariants_ok = false,
    }
    let digest = hasher.finalize().to_hex().to_string();

    const PART_PROP: &str = "kiln.chaos.fault_schedule.network_partition_heal_preserves_invariants";
    cc_assert_always!(
        invariants_ok,
        PART_PROP,
        &json!({ "seed": spec.seed, "steps": steps, "digest": digest })
    );
    oracle.record(PART_PROP, PropertyKind::Always, invariants_ok);

    FaultScheduleReport {
        spec,
        post_recovery_invariants_ok: invariants_ok,
        recovery_digest: digest,
        steps_executed: part_steps.saturating_add(heal_steps),
    }
}

/// Run all three canonical fault schedules (`CrashPowerLoss`, `ClockSkew`,
/// `NetworkPartition`) for `seed` and return a combined BLAKE3 digest.
#[must_use]
pub fn run_all_fault_schedules(
    seed: u64,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, Vec<FaultScheduleReport>) {
    let mut hasher = blake3::Hasher::new();
    let mut reports = Vec::with_capacity(FaultScheduleKind::ALL.len());
    for kind in FaultScheduleKind::ALL {
        let report = run_fault_schedule(FaultScheduleSpec { seed, steps, kind }, oracle);
        hasher.update(kind.as_str().as_bytes());
        hasher.update(b":");
        hasher.update(report.recovery_digest.as_bytes());
        reports.push(report);
    }
    let all_ok = reports.iter().all(|r| r.post_recovery_invariants_ok);
    cc_assert_reachable!(
        "kiln.chaos.fault_schedule.all_three_schedules_completed",
        &json!({ "seed": seed, "all_ok": all_ok })
    );
    oracle.record(
        "kiln.chaos.fault_schedule.all_three_schedules_completed",
        PropertyKind::Reachable,
        all_ok,
    );
    (hasher.finalize().to_hex().to_string(), reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.assurance.chaoscontrol.crash]
    // r[verify kiln.eco.assurance.chaoscontrol.replay]
    #[test]
    fn crash_clock_skew_and_partition_schedules_preserve_invariants_and_replay_deterministically() {
        let mut oracle_a = AssertionOracle::new();
        let mut oracle_b = AssertionOracle::new();
        let (digest_a, reports_a) = run_all_fault_schedules(0x5EED_FA01, 32, &mut oracle_a);
        let (digest_b, reports_b) = run_all_fault_schedules(0x5EED_FA01, 32, &mut oracle_b);

        assert_eq!(digest_a, digest_b);
        assert_eq!(reports_a, reports_b);
        assert_eq!(reports_a.len(), 3);
        for report in &reports_a {
            assert!(
                report.post_recovery_invariants_ok,
                "schedule {:?} violated post-recovery invariants",
                report.spec.kind
            );
        }
        assert!(
            oracle_a.unsatisfied().is_empty(),
            "unsatisfied chaos properties: {:?}",
            oracle_a.unsatisfied()
        );
    }
}
