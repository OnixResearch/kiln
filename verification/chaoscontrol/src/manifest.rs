//! Typed loader, validator, and scenario runner for Kiln's deterministic
//! x86_64 KVM VMM ChaosControl guest image and runner configuration
//! (`verification/chaoscontrol/vmm-runner.ncl` -> `vmm-runner.json`).
//!
//! Enforces the single-vCPU (`REQUIRED_VCPUS == 1`) determinism contract,
//! real-shell binary coverage (`kiln-fleet`, `kiln-implementer` SQLite WAL,
//! `onix-deploy`, `kiln-microvm-guest`), and deterministic `(seed, fault_schedule)`
//! replay pairing all scenarios with `kiln-sim` safety invariants.

// r[impl kiln.eco.assurance.chaoscontrol]
// r[impl kiln.eco.assurance.chaoscontrol.crash]
// r[impl kiln.eco.assurance.chaoscontrol.replay]

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::fault_schedules::{
    FaultScheduleKind, FaultScheduleReport, FaultScheduleSpec, run_fault_schedule,
};
use crate::run_mode::{CAMPAIGN_FLAG, KVM_PREFLIGHT_FLAG, NEGATIVE_FAULT_FLAG};
use crate::{AssertionOracle, EVIDENCE_SCHEMA, REQUIRED_VCPUS};

/// Schema identifier for the ChaosControl x86_64 KVM VMM runner manifest.
pub const VMM_RUNNER_SCHEMA: &str = "kiln.chaoscontrol-vmm-runner.v1";

/// Required guest binaries bundled into the ChaosControl KVM guest image.
pub const REQUIRED_GUEST_BINARIES: [&str; 5] = [
    "kiln-chaos-guest",
    "kiln-fleet",
    "kiln-implementer",
    "onix-deploy",
    "kiln-microvm-guest",
];

/// Required real-shell targets covered across the VMM scenario matrix.
pub const REQUIRED_SHELL_TARGETS: [&str; 4] =
    ["kiln-fleet", "sqlite-wal", "onix-deploy", "microvm-worker"];

/// Required `kiln-sim` safety and replay invariants paired with every VMM suite.
pub const REQUIRED_SIM_INVARIANTS: [&str; 5] = [
    "claim_exclusivity",
    "monotonic_fence_and_rv",
    "fdb_quorum_budget",
    "finalizer_terminal_safety",
    "deterministic_replay",
];

/// Embedded canonical JSON manifest exported from `vmm-runner.ncl`.
pub const CANONICAL_VMM_RUNNER_JSON: &str = include_str!("../vmm-runner.json");

/// Top-level x86_64 KVM VMM guest image & runner configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VmmRunnerManifest {
    pub schema: String,
    pub architecture: String,
    pub vmm: VmmConfig,
    pub guest: GuestImageConfig,
    pub replay: ReplayConfig,
    pub scenarios: Vec<VmmScenarioSpec>,
}

/// Deterministic KVM VMM engine parameters.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VmmConfig {
    pub engine: String,
    pub kvm_device: String,
    pub vcpus: u32,
    pub memory_mib: u32,
    pub deterministic_tsc: bool,
    pub snapshot_restore_enabled: bool,
    pub virtual_clock_source: String,
}

/// Guest initramfs/image binary and storage policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GuestImageConfig {
    pub init_binary: String,
    pub pid1_mode: bool,
    pub kernel_cmdline: Vec<String>,
    pub required_binaries: Vec<String>,
    pub storage: GuestStoragePolicy,
    pub preflight_flag: String,
    pub negative_fault_flag: String,
    pub campaign_flag: String,
}

/// Guest SQLite WAL & atomic-publish durability contract.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GuestStoragePolicy {
    pub journal_mode: String,
    pub synchronous: String,
    pub atomic_publish: bool,
}

/// Deterministic `(seed, fault_schedule)` replay and evidence policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReplayConfig {
    pub evidence_schema: String,
    pub seed_schedule_tuple_required: bool,
    pub base_seed: u64,
    pub min_seeds: usize,
    pub steps_per_seed: usize,
}

/// One full-stack KVM chaos scenario pairing real shells with `kiln-sim` invariants.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VmmScenarioSpec {
    pub id: String,
    pub description: String,
    pub fault_schedule: FaultScheduleKind,
    pub target_shells: Vec<String>,
    pub kiln_sim_invariants: Vec<String>,
    pub seed: u64,
    pub steps: usize,
    pub inject_disk_errors: bool,
    pub inject_clock_jump_ms: u64,
    pub inject_partition_drop_pct: u8,
    pub post_recovery_reopen_sqlite: bool,
}

/// Structured validation failure when a KVM VMM manifest violates determinism
/// or coverage contracts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManifestValidationError {
    pub field: &'static str,
    pub detail: String,
}

impl fmt::Display for ManifestValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid VMM manifest ({}): {}", self.field, self.detail)
    }
}

impl std::error::Error for ManifestValidationError {}

fn err(field: &'static str, detail: impl Into<String>) -> ManifestValidationError {
    ManifestValidationError {
        field,
        detail: detail.into(),
    }
}

/// Parse and validate a [`VmmRunnerManifest`] from JSON.
///
/// # Errors
/// Returns [`ManifestValidationError`] if JSON deserialization or any KVM VMM,
/// guest storage, shell-coverage, invariant-coverage, or replay contract fails.
pub fn parse_and_validate_manifest_json(
    raw_json: &str,
) -> Result<VmmRunnerManifest, ManifestValidationError> {
    let manifest: VmmRunnerManifest =
        serde_json::from_str(raw_json).map_err(|e| err("json", e.to_string()))?;
    validate_vmm_runner_manifest(&manifest)?;
    Ok(manifest)
}

/// Load and validate the canonical checked-in `vmm-runner.json` manifest.
///
/// # Errors
/// Returns [`ManifestValidationError`] if the embedded manifest fails validation.
pub fn load_canonical_manifest() -> Result<VmmRunnerManifest, ManifestValidationError> {
    parse_and_validate_manifest_json(CANONICAL_VMM_RUNNER_JSON)
}

/// Enforce all ChaosControl x86_64 KVM VMM determinism, binary/shell coverage,
/// storage durability, and `kiln-sim` invariant contracts on `manifest`.
///
/// # Errors
/// Returns [`ManifestValidationError`] on the first violated contract.
pub fn validate_vmm_runner_manifest(
    manifest: &VmmRunnerManifest,
) -> Result<(), ManifestValidationError> {
    if manifest.schema != VMM_RUNNER_SCHEMA {
        return Err(err(
            "schema",
            format!("expected `{VMM_RUNNER_SCHEMA}`, got `{}`", manifest.schema),
        ));
    }
    if manifest.architecture != "x86_64" {
        return Err(err(
            "architecture",
            format!("expected `x86_64`, got `{}`", manifest.architecture),
        ));
    }

    validate_vmm_section(&manifest.vmm)?;
    validate_guest_section(&manifest.guest)?;
    validate_replay_section(&manifest.replay)?;
    validate_scenarios_section(&manifest.scenarios)?;
    Ok(())
}

fn validate_vmm_section(vmm: &VmmConfig) -> Result<(), ManifestValidationError> {
    if vmm.engine != "chaoscontrol-kvm" {
        return Err(err(
            "vmm.engine",
            format!("expected `chaoscontrol-kvm`, got `{}`", vmm.engine),
        ));
    }
    if vmm.kvm_device != crate::kvm_preflight::DEV_KVM_PATH {
        return Err(err(
            "vmm.kvm_device",
            format!(
                "expected `{}`, got `{}`",
                crate::kvm_preflight::DEV_KVM_PATH,
                vmm.kvm_device
            ),
        ));
    }
    if vmm.vcpus != REQUIRED_VCPUS {
        return Err(err(
            "vmm.vcpus",
            format!(
                "deterministic KVM contract requires exactly {REQUIRED_VCPUS} vCPU, got {}",
                vmm.vcpus
            ),
        ));
    }
    if !(256..=4096).contains(&vmm.memory_mib) {
        return Err(err(
            "vmm.memory_mib",
            format!("memory_mib {} outside [256, 4096]", vmm.memory_mib),
        ));
    }
    if !vmm.deterministic_tsc {
        return Err(err(
            "vmm.deterministic_tsc",
            "deterministic TSC must be enabled",
        ));
    }
    if !vmm.snapshot_restore_enabled {
        return Err(err(
            "vmm.snapshot_restore_enabled",
            "snapshot/restore must be enabled for deterministic replay",
        ));
    }
    if vmm.virtual_clock_source != "chaoscontrol-vclock" {
        return Err(err(
            "vmm.virtual_clock_source",
            format!(
                "expected `chaoscontrol-vclock`, got `{}`",
                vmm.virtual_clock_source
            ),
        ));
    }
    Ok(())
}

fn validate_guest_section(guest: &GuestImageConfig) -> Result<(), ManifestValidationError> {
    if guest.init_binary != "/bin/kiln-chaos-guest" {
        return Err(err(
            "guest.init_binary",
            format!(
                "expected `/bin/kiln-chaos-guest`, got `{}`",
                guest.init_binary
            ),
        ));
    }
    if !guest.pid1_mode {
        return Err(err(
            "guest.pid1_mode",
            "PID-1 guest mode must be enabled for KVM VMM harness",
        ));
    }
    for required_arg in ["nosmp", "init=/bin/kiln-chaos-guest"] {
        if !guest.kernel_cmdline.iter().any(|arg| arg == required_arg) {
            return Err(err(
                "guest.kernel_cmdline",
                format!("missing required kernel cmdline token `{required_arg}`"),
            ));
        }
    }
    for required_bin in REQUIRED_GUEST_BINARIES {
        if !guest
            .required_binaries
            .iter()
            .any(|bin| bin == required_bin)
        {
            return Err(err(
                "guest.required_binaries",
                format!("missing required guest binary `{required_bin}`"),
            ));
        }
    }
    if guest.storage.journal_mode != "WAL" {
        return Err(err(
            "guest.storage.journal_mode",
            format!("expected `WAL`, got `{}`", guest.storage.journal_mode),
        ));
    }
    if guest.storage.synchronous != "FULL" {
        return Err(err(
            "guest.storage.synchronous",
            format!("expected `FULL`, got `{}`", guest.storage.synchronous),
        ));
    }
    if !guest.storage.atomic_publish {
        return Err(err(
            "guest.storage.atomic_publish",
            "atomic publication must be enabled",
        ));
    }
    if guest.preflight_flag != KVM_PREFLIGHT_FLAG {
        return Err(err("guest.preflight_flag", "preflight flag mismatch"));
    }
    if guest.negative_fault_flag != NEGATIVE_FAULT_FLAG {
        return Err(err(
            "guest.negative_fault_flag",
            "negative fault flag mismatch",
        ));
    }
    if guest.campaign_flag != CAMPAIGN_FLAG {
        return Err(err("guest.campaign_flag", "campaign flag mismatch"));
    }
    Ok(())
}

fn validate_replay_section(replay: &ReplayConfig) -> Result<(), ManifestValidationError> {
    if replay.evidence_schema != EVIDENCE_SCHEMA {
        return Err(err(
            "replay.evidence_schema",
            format!(
                "expected `{EVIDENCE_SCHEMA}`, got `{}`",
                replay.evidence_schema
            ),
        ));
    }
    if !replay.seed_schedule_tuple_required {
        return Err(err(
            "replay.seed_schedule_tuple_required",
            "deterministic (seed, fault_schedule) replay tuple must be required",
        ));
    }
    if replay.base_seed == 0 {
        return Err(err("replay.base_seed", "base_seed must be non-zero"));
    }
    if !(8..=256).contains(&replay.min_seeds) {
        return Err(err(
            "replay.min_seeds",
            format!("min_seeds {} outside [8, 256]", replay.min_seeds),
        ));
    }
    if !(32..=2000).contains(&replay.steps_per_seed) {
        return Err(err(
            "replay.steps_per_seed",
            format!(
                "steps_per_seed {} outside [32, 2000]",
                replay.steps_per_seed
            ),
        ));
    }
    Ok(())
}

fn validate_scenario_targets<'a>(
    scenario: &'a VmmScenarioSpec,
    covered_shells: &mut BTreeSet<&'a str>,
    covered_invariants: &mut BTreeSet<&'a str>,
) -> Result<(), ManifestValidationError> {
    if scenario.target_shells.is_empty() {
        return Err(err(
            "scenarios.target_shells",
            format!("scenario `{}` must declare target_shells", scenario.id),
        ));
    }
    if scenario.kiln_sim_invariants.is_empty() {
        return Err(err(
            "scenarios.kiln_sim_invariants",
            format!(
                "scenario `{}` must declare kiln_sim_invariants",
                scenario.id
            ),
        ));
    }
    for shell in &scenario.target_shells {
        if !REQUIRED_SHELL_TARGETS.contains(&shell.as_str()) {
            return Err(err(
                "scenarios.target_shells",
                format!("unknown shell target `{shell}` in `{}`", scenario.id),
            ));
        }
        covered_shells.insert(shell.as_str());
    }
    for inv in &scenario.kiln_sim_invariants {
        if !REQUIRED_SIM_INVARIANTS.contains(&inv.as_str()) {
            return Err(err(
                "scenarios.kiln_sim_invariants",
                format!("unknown kiln-sim invariant `{inv}` in `{}`", scenario.id),
            ));
        }
        covered_invariants.insert(inv.as_str());
    }
    Ok(())
}

fn validate_single_scenario<'a>(
    scenario: &'a VmmScenarioSpec,
    seen_ids: &mut BTreeSet<&'a str>,
    covered_faults: &mut BTreeSet<FaultScheduleKind>,
    covered_shells: &mut BTreeSet<&'a str>,
    covered_invariants: &mut BTreeSet<&'a str>,
) -> Result<(), ManifestValidationError> {
    if scenario.id.trim().is_empty() {
        return Err(err("scenarios.id", "scenario id must be non-empty"));
    }
    if !seen_ids.insert(scenario.id.as_str()) {
        return Err(err(
            "scenarios.id",
            format!("duplicate scenario id `{}`", scenario.id),
        ));
    }
    if scenario.seed == 0 {
        return Err(err(
            "scenarios.seed",
            format!("scenario `{}` seed must be non-zero", scenario.id),
        ));
    }
    if !(16..=2000).contains(&scenario.steps) {
        return Err(err(
            "scenarios.steps",
            format!(
                "scenario `{}` steps {} outside [16, 2000]",
                scenario.id, scenario.steps
            ),
        ));
    }
    if !scenario.post_recovery_reopen_sqlite {
        return Err(err(
            "scenarios.post_recovery_reopen_sqlite",
            format!(
                "scenario `{}` must reopen SQLite WAL after recovery",
                scenario.id
            ),
        ));
    }
    covered_faults.insert(scenario.fault_schedule);
    validate_scenario_targets(scenario, covered_shells, covered_invariants)
}

fn validate_scenarios_section(
    scenarios: &[VmmScenarioSpec],
) -> Result<(), ManifestValidationError> {
    if scenarios.is_empty() {
        return Err(err("scenarios", "at least one scenario is required"));
    }

    let mut seen_ids = BTreeSet::new();
    let mut covered_faults = BTreeSet::new();
    let mut covered_shells = BTreeSet::new();
    let mut covered_invariants = BTreeSet::new();

    for scenario in scenarios {
        validate_single_scenario(
            scenario,
            &mut seen_ids,
            &mut covered_faults,
            &mut covered_shells,
            &mut covered_invariants,
        )?;
    }

    for kind in FaultScheduleKind::ALL {
        if !covered_faults.contains(&kind) {
            return Err(err(
                "scenarios.fault_schedule",
                format!("missing required fault schedule `{}`", kind.as_str()),
            ));
        }
    }
    for shell in REQUIRED_SHELL_TARGETS {
        if !covered_shells.contains(shell) {
            return Err(err(
                "scenarios.target_shells",
                format!("manifest does not cover required real shell `{shell}`"),
            ));
        }
    }
    for inv in REQUIRED_SIM_INVARIANTS {
        if !covered_invariants.contains(inv) {
            return Err(err(
                "scenarios.kiln_sim_invariants",
                format!("manifest does not cover required kiln-sim invariant `{inv}`"),
            ));
        }
    }
    Ok(())
}

/// Execute every validated scenario from `manifest` through the real
/// [`run_fault_schedule`] harness and verify deterministic `(seed, fault_schedule)`
/// replay parity.
///
/// # Errors
/// Returns [`ManifestValidationError`] if `manifest` is invalid or if any
/// scenario fails post-recovery invariants or replay determinism.
pub fn execute_manifest_scenarios(
    manifest: &VmmRunnerManifest,
    oracle: &mut AssertionOracle,
) -> Result<Vec<FaultScheduleReport>, ManifestValidationError> {
    validate_vmm_runner_manifest(manifest)?;
    let mut reports = Vec::with_capacity(manifest.scenarios.len());
    for scenario in &manifest.scenarios {
        let spec = FaultScheduleSpec {
            seed: scenario.seed,
            steps: scenario.steps,
            kind: scenario.fault_schedule,
        };
        let first = run_fault_schedule(spec, oracle);
        if !first.post_recovery_invariants_ok {
            return Err(err(
                "scenarios",
                format!(
                    "scenario `{}` violated post-recovery invariants",
                    scenario.id
                ),
            ));
        }
        let mut replay_oracle = AssertionOracle::new();
        let replay = run_fault_schedule(spec, &mut replay_oracle);
        if first != replay {
            return Err(err(
                "replay",
                format!(
                    "scenario `{}` failed deterministic (seed, fault_schedule) replay",
                    scenario.id
                ),
            ));
        }
        reports.push(first);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.assurance.chaoscontrol]
    // r[verify kiln.eco.assurance.chaoscontrol.crash]
    // r[verify kiln.eco.assurance.chaoscontrol.replay]
    #[test]
    fn canonical_vmm_runner_manifest_validates_and_replays_deterministically()
    -> Result<(), ManifestValidationError> {
        let manifest = load_canonical_manifest()?;
        assert_eq!(manifest.vmm.vcpus, REQUIRED_VCPUS);
        assert_eq!(manifest.architecture, "x86_64");
        assert_eq!(manifest.scenarios.len(), 3);

        let mut oracle = AssertionOracle::new();
        let reports = execute_manifest_scenarios(&manifest, &mut oracle)?;
        assert_eq!(reports.len(), 3);
        assert!(
            oracle.unsatisfied().is_empty(),
            "unsatisfied properties: {:?}",
            oracle.unsatisfied()
        );
        Ok(())
    }

    // r[verify kiln.eco.assurance.chaoscontrol]
    #[test]
    fn negative_vmm_manifest_rejects_smp_arch_storage_and_coverage_breaches()
    -> Result<(), ManifestValidationError> {
        let base = load_canonical_manifest()?;

        // 1. SMP (vcpus > 1) rejected.
        let mut smp = base.clone();
        smp.vmm.vcpus = 2;
        assert_eq!(
            validate_vmm_runner_manifest(&smp).err().map(|e| e.field),
            Some("vmm.vcpus")
        );

        // 2. Non-x86_64 architecture rejected.
        let mut arm = base.clone();
        arm.architecture = "aarch64".to_owned();
        assert_eq!(
            validate_vmm_runner_manifest(&arm).err().map(|e| e.field),
            Some("architecture")
        );

        // 3. Non-WAL SQLite journal mode rejected.
        let mut non_wal = base.clone();
        non_wal.guest.storage.journal_mode = "DELETE".to_owned();
        assert_eq!(
            validate_vmm_runner_manifest(&non_wal)
                .err()
                .map(|e| e.field),
            Some("guest.storage.journal_mode")
        );

        // 4. Missing required shell (`microvm-worker`) rejected.
        let mut missing_shell = base.clone();
        for scenario in &mut missing_shell.scenarios {
            scenario.target_shells.retain(|s| s != "microvm-worker");
        }
        assert_eq!(
            validate_vmm_runner_manifest(&missing_shell)
                .err()
                .map(|e| e.field),
            Some("scenarios.target_shells")
        );

        // 5. Missing required fault schedule rejected.
        let mut missing_fault = base.clone();
        missing_fault
            .scenarios
            .retain(|s| s.fault_schedule != FaultScheduleKind::NetworkPartition);
        assert_eq!(
            validate_vmm_runner_manifest(&missing_fault)
                .err()
                .map(|e| e.field),
            Some("scenarios.fault_schedule")
        );

        // 6. Missing kiln-sim invariant rejected.
        let mut missing_inv = base.clone();
        for scenario in &mut missing_inv.scenarios {
            scenario
                .kiln_sim_invariants
                .retain(|inv| inv != "fdb_quorum_budget");
        }
        assert_eq!(
            validate_vmm_runner_manifest(&missing_inv)
                .err()
                .map(|e| e.field),
            Some("scenarios.kiln_sim_invariants")
        );

        // 7. Disabled replay tuple rejected.
        let mut no_replay = base;
        no_replay.replay.seed_schedule_tuple_required = false;
        assert_eq!(
            validate_vmm_runner_manifest(&no_replay)
                .err()
                .map(|e| e.field),
            Some("replay.seed_schedule_tuple_required")
        );

        Ok(())
    }
}
