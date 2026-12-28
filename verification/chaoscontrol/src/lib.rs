//! ChaosControl deterministic simulation library & cross-seed assertion oracle for Kiln.
//!
//! Exercises three Kiln subsystems under adversarial fault injection and guided
//! randomness, emitting both ChaosControl SDK assertions (`ALWAYS`, `SOMETIMES`,
//! `REACHABLE`) for KVM VMM exploration and an offline deterministic cross-seed
//! oracle with BLAKE3-sealed Evidence IR receipts:
//!
//! 1. **Fleet Control Plane** (`kiln-sim` + `kiln-core::fleet`): overlapping claim
//!    exclusion, monotonic fences, lease expiry, FDB `max_unavailable` quorum
//!    protection, host drift staleness, finalizer retry/force-clear, watch ring 410.
//! 2. **Workflow Lifecycle & Speculative Merge Queue** (`kiln-sim::workflow_lifecycle`):
//!    Cairn gate stages, candidate-set identity binding, green freshness windows,
//!    forbidden merge target protection, batch ejection, deterministic replay.
//! 3. **Open Terminal Protocols & Rex/Herdr Wire Safety** (`kiln-ui-core` +
//!    `kiln-fleet-core` + `kiln-adapter-rex`): OSC 7501 state/store bounds, OSC 7577
//!    constant-time MAC verification & secret redaction, OSC 7 percent-decoding,
//!    and `PaneHandle` validation across legacy `w1:p1`, `hc` `t11`, and Rex `block:<uuid>`.

use std::collections::BTreeMap;

use chaoscontrol_sdk::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

// r[impl kiln.assurance.chaoscontrol_real_shells]

pub mod claim_authority_chaos;
pub mod fault_schedules;
pub mod fleet_cas_and_liveness_chaos;
pub mod implementer_wal_chaos;
pub mod jobrunner_chaos;
pub mod kvm_preflight;
pub mod manifest;
pub mod mantle_adapter_chaos;
pub mod merge_train_chaos;
pub mod negative_fault;
pub mod ops_and_tokens_chaos;
pub mod pane_lease_chaos;
pub mod protocol_chaos;
pub mod run_mode;
pub mod scheduler_and_migrate_chaos;
pub mod service_bundle_chaos;
pub mod speculative_train_chaos;
pub mod swarm_remediation_units_dag_chaos;

/// Deterministic entropy source: backed by ChaosControl VMM guided randomness
/// (`random_choice_index` / `get_random`) inside KVM guests, or `SimRng` offline.
pub trait ChaosEntropy {
    fn choose(&mut self, upper_exclusive: usize) -> usize;
    fn next_u64(&mut self) -> u64;
}

/// Offline deterministic entropy backed by `kiln_sim::SimRng`.
pub struct SeededEntropy {
    rng: kiln_sim::SimRng,
}

impl SeededEntropy {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            rng: kiln_sim::SimRng::new(seed),
        }
    }
}

impl ChaosEntropy for SeededEntropy {
    fn choose(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive <= 1 {
            return 0;
        }
        let bound = u64::try_from(upper_exclusive).unwrap_or(1);
        usize::try_from(self.rng.next_u64() % bound).unwrap_or(0)
    }

    fn next_u64(&mut self) -> u64 {
        self.rng.next_u64()
    }
}

/// KVM VMM guided entropy backed directly by `chaoscontrol_sdk::random`.
pub struct VmGuidedEntropy;

impl ChaosEntropy for VmGuidedEntropy {
    fn choose(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive <= 1 {
            return 0;
        }
        chaoscontrol_sdk::random::random_choice_index(upper_exclusive)
    }

    fn next_u64(&mut self) -> u64 {
        chaoscontrol_sdk::random::get_random()
    }
}

/// Function signature for one adversarial ChaosControl surface step.
pub type ChaosSurfaceFn =
    fn(&mut dyn ChaosEntropy, usize, &mut AssertionOracle, &mut blake3::Hasher) -> bool;

/// Dispatch `steps` randomly across chaos `surfaces`, accumulating BLAKE3 digest
/// and per-surface coverage flags.
pub fn dispatch_chaos_surfaces(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    surfaces: &[ChaosSurfaceFn],
) -> (String, Vec<bool>) {
    let mut hasher = blake3::Hasher::new();
    let mut saw = vec![false; surfaces.len()];
    for step in 0..steps {
        let idx = entropy.choose(surfaces.len());
        if let (Some(flag), Some(surface)) = (saw.get_mut(idx), surfaces.get(idx)) {
            *flag |= surface(entropy, step, oracle, &mut hasher);
        }
    }
    (hasher.finalize().to_hex().to_string(), saw)
}

/// Run a multi-surface adversarial ChaosControl harness, asserting full surface
/// coverage (`Sometimes`) and completion (`Reachable`), returning `(digest_hex, steps)`.
#[macro_export]
macro_rules! run_multi_surface_chaos {
    (
        entropy: $entropy:expr,
        steps: $steps:expr,
        oracle: $oracle:expr,
        all_exercised: $all_name:literal,
        completed: $done_name:literal,
        surfaces: [$( ($label:literal, $func:expr) ),+ $(,)?]
    ) => {{
        let labels: &[&str] = &[$($label),+];
        let funcs: &[$crate::ChaosSurfaceFn] = &[$($func),+];
        let (digest, saw) = $crate::dispatch_chaos_surfaces($entropy, $steps, $oracle, funcs);
        let all_exercised = saw.iter().all(|&flag| flag);
        let mut details = serde_json::Map::new();
        for (label, flag) in labels.iter().zip(saw.iter()) {
            details.insert((*label).to_owned(), serde_json::Value::Bool(*flag));
        }
        chaoscontrol_sdk::prelude::cc_assert_sometimes!(
            all_exercised,
            $all_name,
            &serde_json::Value::Object(details)
        );
        $oracle.record($all_name, $crate::PropertyKind::Sometimes, all_exercised);
        chaoscontrol_sdk::prelude::cc_assert_reachable!(
            $done_name,
            &serde_json::json!({ "steps": $steps })
        );
        $oracle.record($done_name, $crate::PropertyKind::Reachable, true);
        (digest, $steps)
    }};
}

/// Stable schema identifier for Kiln's offline ChaosControl evidence receipt.
pub const EVIDENCE_SCHEMA: &str = "kiln.chaoscontrol-evidence.v1";

/// Strict single-vCPU determinism contract (portable KVM rejects strict SMP).
pub const REQUIRED_VCPUS: u32 = 1;

/// Property classification matching ChaosControl's assertion taxonomy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyKind {
    Always,
    Sometimes,
    Reachable,
}

/// Aggregated cross-seed tally for one assertion property.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PropertyTally {
    pub kind: PropertyKind,
    pub passed: u64,
    pub failed: u64,
}

impl PropertyTally {
    #[must_use]
    pub const fn new(kind: PropertyKind) -> Self {
        Self {
            kind,
            passed: 0,
            failed: 0,
        }
    }

    /// Evaluate whether this property satisfies its cross-seed ChaosControl contract.
    #[must_use]
    pub const fn is_satisfied(&self) -> bool {
        match self.kind {
            PropertyKind::Always => self.passed > 0 && self.failed == 0,
            PropertyKind::Sometimes | PropertyKind::Reachable => self.passed > 0,
        }
    }
}

/// In-memory assertion oracle mirroring ChaosControl SDK assertions so offline
/// multi-seed campaigns evaluate the exact same catalog invariants as KVM runs.
#[derive(Clone, Debug, Default)]
pub struct AssertionOracle {
    tallies: BTreeMap<String, PropertyTally>,
}

impl AssertionOracle {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, name: &str, kind: PropertyKind, cond: bool) {
        let entry = self
            .tallies
            .entry(name.to_owned())
            .or_insert_with(|| PropertyTally::new(kind));
        if cond {
            entry.passed = entry.passed.saturating_add(1);
        } else {
            entry.failed = entry.failed.saturating_add(1);
        }
    }

    #[must_use]
    pub fn tallies(&self) -> &BTreeMap<String, PropertyTally> {
        &self.tallies
    }

    /// Return all unsatisfied property names (empty means 100% PASS).
    #[must_use]
    pub fn unsatisfied(&self) -> Vec<String> {
        self.tallies
            .iter()
            .filter(|(_, tally)| !tally.is_satisfied())
            .map(|(name, _)| name.clone())
            .collect()
    }
}

/// Summary of one deterministic seed run across all Kiln ChaosControl domains.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SeedRunReport {
    pub seed: u64,
    pub fleet_steps: usize,
    pub fleet_digest: String,
    pub workflow_steps: usize,
    pub workflow_digest: String,
    pub protocol_rounds: usize,
    pub protocol_digest: String,
    pub pane_lease_steps: usize,
    pub pane_lease_digest: String,
    pub rex_chaos_steps: usize,
    pub rex_chaos_digest: String,
    pub claim_authority_steps: usize,
    pub claim_authority_digest: String,
    pub scheduler_migrate_steps: usize,
    pub scheduler_migrate_digest: String,
    pub ops_tokens_steps: usize,
    pub ops_tokens_digest: String,
    pub pass5_steps: usize,
    pub pass5_digest: String,
    pub mantle_steps: usize,
    pub mantle_digest: String,
    pub fleet_cas_steps: usize,
    pub fleet_cas_digest: String,
    pub service_bundle_steps: usize,
    pub service_bundle_digest: String,
    pub implementer_wal_steps: usize,
    pub implementer_wal_digest: String,
    pub speculative_train_steps: usize,
    pub speculative_train_digest: String,
    pub merge_train_steps: usize,
    pub merge_train_digest: String,
    pub jobrunner_steps: usize,
    pub jobrunner_digest: String,
    pub replay_exact: bool,
}

/// BLAKE3-sealed Evidence IR receipt emitted by a multi-seed offline campaign.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CampaignEvidenceReceipt {
    pub schema: String,
    pub vcpus: u32,
    pub seeds: Vec<u64>,
    pub steps_per_seed: usize,
    pub verdict: String,
    pub unsatisfied_properties: Vec<String>,
    pub properties: BTreeMap<String, PropertyTally>,
    pub seed_digests_blake3: String,
    pub canonical_blake3: String,
    pub non_claims: Vec<String>,
}

/// Execute one deterministic seed across all Kiln ChaosControl domains using
/// offline seeded entropy.
pub fn execute_seed(seed: u64, steps: usize, oracle: &mut AssertionOracle) -> SeedRunReport {
    let mut entropy = SeededEntropy::new(seed ^ 0xC4A0_5000_0000_0001);
    execute_with_entropy(seed, steps, &mut entropy, oracle)
}

/// Execute one round across all Kiln ChaosControl domains with explicit
/// [`ChaosEntropy`] (ChaosControl VMM guided randomness in KVM mode, or
/// `SeededEntropy` offline).
pub fn execute_with_entropy(
    seed: u64,
    steps: usize,
    entropy: &mut dyn ChaosEntropy,
    oracle: &mut AssertionOracle,
) -> SeedRunReport {
    let bounded_steps = steps.clamp(16, 2_000);
    let (fleet_digest, fleet_steps) = run_fleet_domain(seed, bounded_steps, oracle);
    let (workflow_digest, workflow_steps, replay_exact) =
        run_workflow_domain(seed, bounded_steps, oracle);
    let (protocol_digest, protocol_rounds) =
        run_terminal_protocol_domain(seed, bounded_steps.min(128), oracle);
    let (pane_lease_digest, pane_lease_steps) =
        pane_lease_chaos::run_pane_lease_chaos(entropy, bounded_steps.min(64), oracle);
    let (rex_chaos_digest, rex_chaos_steps) =
        protocol_chaos::run_protocol_and_rex_chaos(entropy, bounded_steps.min(64), oracle);
    let (claim_authority_digest, claim_authority_steps) =
        claim_authority_chaos::run_claim_authority_chaos(entropy, bounded_steps.min(96), oracle);
    let (scheduler_migrate_digest, scheduler_migrate_steps) =
        scheduler_and_migrate_chaos::run_scheduler_and_migrate_chaos(
            entropy,
            bounded_steps.min(96),
            oracle,
        );
    let (ops_tokens_digest, ops_tokens_steps) =
        ops_and_tokens_chaos::run_ops_and_tokens_chaos(entropy, bounded_steps.min(96), oracle);
    let (pass5_digest, pass5_steps) =
        swarm_remediation_units_dag_chaos::run_swarm_remediation_units_dag_chaos(
            entropy,
            bounded_steps.min(96),
            oracle,
        );
    let (mantle_digest, mantle_steps) =
        mantle_adapter_chaos::run_mantle_adapter_chaos(entropy, bounded_steps.min(64), oracle);
    let (fleet_cas_digest, fleet_cas_steps) =
        fleet_cas_and_liveness_chaos::run_fleet_cas_and_liveness_chaos(
            entropy,
            bounded_steps.min(64),
            oracle,
        );
    let (service_bundle_digest, service_bundle_steps) =
        service_bundle_chaos::run_service_bundle_chaos(entropy, bounded_steps.min(64), oracle);
    let (implementer_wal_digest, implementer_wal_steps) =
        implementer_wal_chaos::run_implementer_wal_chaos(entropy, bounded_steps.min(48), oracle);
    let (speculative_train_digest, speculative_train_steps) =
        speculative_train_chaos::run_speculative_train_chaos(
            entropy,
            bounded_steps.min(96),
            oracle,
        );
    let (merge_train_digest, merge_train_steps) =
        merge_train_chaos::run_merge_train_chaos(entropy, bounded_steps.min(96), oracle);
    let (jobrunner_digest, jobrunner_steps) =
        jobrunner_chaos::run_jobrunner_chaos(entropy, bounded_steps.min(64), oracle);

    SeedRunReport {
        seed,
        fleet_steps,
        fleet_digest,
        workflow_steps,
        workflow_digest,
        protocol_rounds,
        protocol_digest,
        pane_lease_steps,
        pane_lease_digest,
        rex_chaos_steps,
        rex_chaos_digest,
        claim_authority_steps,
        claim_authority_digest,
        scheduler_migrate_steps,
        scheduler_migrate_digest,
        ops_tokens_steps,
        ops_tokens_digest,
        pass5_steps,
        pass5_digest,
        mantle_steps,
        mantle_digest,
        fleet_cas_steps,
        fleet_cas_digest,
        service_bundle_steps,
        service_bundle_digest,
        implementer_wal_steps,
        implementer_wal_digest,
        speculative_train_steps,
        speculative_train_digest,
        merge_train_steps,
        merge_train_digest,
        jobrunner_steps,
        jobrunner_digest,
        replay_exact,
    }
}

fn run_fleet_domain(seed: u64, steps: usize, oracle: &mut AssertionOracle) -> (String, usize) {
    let config = kiln_sim::SimConfig {
        seed,
        steps,
        hosts: vec![
            "aspen1".to_owned(),
            "aspen2".to_owned(),
            "aspen3".to_owned(),
            "britton-desktop".to_owned(),
        ],
        initial_time_ms: kiln_sim::SIM_EPOCH_MS,
        max_step_advance_ms: kiln_sim::DEFAULT_MAX_STEP_ADVANCE_MS,
        watch_ring_capacity: 32,
        fdb_max_unavailable: 1,
    };

    let faults = kiln_sim::SimFaults::all();
    let result = kiln_sim::run_simulation_with_faults(&config, &faults);
    let is_ok = result.is_ok();
    cc_assert_always!(
        is_ok,
        "kiln.fleet.zero_invariant_violations",
        &json!({ "seed": seed, "steps": steps })
    );
    oracle.record(
        "kiln.fleet.zero_invariant_violations",
        PropertyKind::Always,
        is_ok,
    );

    match result {
        Ok(report) => {
            let deterministic_repeat = kiln_sim::run_simulation_with_faults(&config, &faults)
                .is_ok_and(|second| second == report);
            cc_assert_always!(
                deterministic_repeat,
                "kiln.fleet.deterministic_replay",
                &json!({ "seed": seed, "digest": report.final_digest_hex })
            );
            oracle.record(
                "kiln.fleet.deterministic_replay",
                PropertyKind::Always,
                deterministic_repeat,
            );

            let claims_active = report.claims_granted > 0;
            cc_assert_sometimes!(
                claims_active,
                "kiln.fleet.claims_granted",
                &json!({ "granted": report.claims_granted })
            );
            oracle.record(
                "kiln.fleet.claims_granted",
                PropertyKind::Sometimes,
                claims_active,
            );

            let claims_contested = report.claims_denied > 0;
            cc_assert_sometimes!(
                claims_contested,
                "kiln.fleet.claim_overlap_denied",
                &json!({ "denied": report.claims_denied })
            );
            oracle.record(
                "kiln.fleet.claim_overlap_denied",
                PropertyKind::Sometimes,
                claims_contested,
            );

            let fdb_protected = report.pauses_denied_fdb > 0;
            cc_assert_sometimes!(
                fdb_protected,
                "kiln.fleet.fdb_quorum_budget_enforced",
                &json!({ "denied_fdb": report.pauses_denied_fdb })
            );
            oracle.record(
                "kiln.fleet.fdb_quorum_budget_enforced",
                PropertyKind::Sometimes,
                fdb_protected,
            );

            let drift_seen = report.drift_transitions > 0;
            cc_assert_sometimes!(
                drift_seen,
                "kiln.fleet.drift_transitions_observed",
                &json!({ "drift": report.drift_transitions })
            );
            oracle.record(
                "kiln.fleet.drift_transitions_observed",
                PropertyKind::Sometimes,
                drift_seen,
            );

            let finalizers_seen =
                report.finalizers_completed > 0 || report.finalizers_force_cleared > 0;
            cc_assert_sometimes!(
                finalizers_seen,
                "kiln.fleet.finalizer_lifecycle_exercised",
                &json!({
                    "completed": report.finalizers_completed,
                    "force_cleared": report.finalizers_force_cleared
                })
            );
            oracle.record(
                "kiln.fleet.finalizer_lifecycle_exercised",
                PropertyKind::Sometimes,
                finalizers_seen,
            );

            cc_assert_reachable!(
                "kiln.fleet.simulation_completed",
                &json!({ "steps": report.steps_executed })
            );
            oracle.record(
                "kiln.fleet.simulation_completed",
                PropertyKind::Reachable,
                true,
            );

            (report.final_digest_hex, report.steps_executed)
        }
        Err(_) => ("violation".to_owned(), 0),
    }
}

fn run_workflow_domain(
    seed: u64,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize, bool) {
    let config = kiln_sim::WorkflowSimConfig {
        seed,
        steps,
        ..kiln_sim::WorkflowSimConfig::default()
    };
    let faults = kiln_sim::WorkflowFaultConfig::all();
    let result = kiln_sim::run_workflow_lifecycle_sim_with_faults(&config, &faults);
    let is_ok = result.is_ok();
    cc_assert_always!(
        is_ok,
        "kiln.workflow.zero_invariant_violations",
        &json!({ "seed": seed, "steps": steps })
    );
    oracle.record(
        "kiln.workflow.zero_invariant_violations",
        PropertyKind::Always,
        is_ok,
    );

    match result {
        Ok(report) => {
            let replay_ok = kiln_sim::verify_deterministic_replay(&config, &faults).is_ok();
            cc_assert_always!(
                replay_ok,
                "kiln.workflow.deterministic_replay",
                &json!({ "seed": seed, "digest": report.world_digest_hex })
            );
            oracle.record(
                "kiln.workflow.deterministic_replay",
                PropertyKind::Always,
                replay_ok,
            );

            let active = report.metrics.items_admitted > 0 || report.metrics.gates_started > 0;
            cc_assert_sometimes!(
                active,
                "kiln.workflow.merge_queue_activity",
                &json!({
                    "admitted": report.metrics.items_admitted,
                    "gates_started": report.metrics.gates_started
                })
            );
            oracle.record(
                "kiln.workflow.merge_queue_activity",
                PropertyKind::Sometimes,
                active,
            );

            cc_assert_reachable!(
                "kiln.workflow.lifecycle_completed",
                &json!({ "steps": report.steps_executed })
            );
            oracle.record(
                "kiln.workflow.lifecycle_completed",
                PropertyKind::Reachable,
                true,
            );

            (report.world_digest_hex, report.steps_executed, replay_ok)
        }
        Err(_) => ("violation".to_owned(), 0, false),
    }
}

fn run_terminal_protocol_domain(
    seed: u64,
    rounds: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut rng = kiln_sim::SimRng::new(seed ^ 0x7501_7577_0000_0001);
    let mut hasher = blake3::Hasher::new();
    let mut rex_block_admitted = false;
    let mut unsafe_handle_rejected = false;

    for step in 0..rounds {
        let choice = usize::try_from(rng.next_u64() % 2).unwrap_or(0);
        match choice {
            0 => {
                // PaneHandle + Rex block ID admission vs injection rejection.
                let hex = format!("{:012x}", seed.wrapping_add(step as u64) & 0xFFFF_FFFF_FFFF);
                let valid_rex = format!("block:01234567-89ab-cdef-0123-{hex}");
                let valid_hc = format!("t{}", (step % 999) + 1);
                let bad_handle = format!("block:../evil-{step}");

                let rex_ok = kiln_adapter_rex::is_rex_block_id(&valid_rex)
                    && kiln_fleet_core::wire_types::PaneHandle::parse(&valid_rex).is_ok();
                let hc_not_rex = !kiln_adapter_rex::is_rex_block_id(&valid_hc)
                    && kiln_fleet_core::wire_types::PaneHandle::parse(&valid_hc).is_ok();
                let bad_rejected = !kiln_adapter_rex::is_rex_block_id(&bad_handle)
                    && kiln_fleet_core::wire_types::PaneHandle::parse(&bad_handle).is_err();

                rex_block_admitted |= rex_ok;
                unsafe_handle_rejected |= bad_rejected;
                let ok = rex_ok && hc_not_rex && bad_rejected;
                cc_assert_always!(
                    ok,
                    "kiln.protocol.herdr_rex_handle_separation",
                    &json!({ "rex_ok": rex_ok, "hc_not_rex": hc_not_rex, "bad_rejected": bad_rejected })
                );
                oracle.record(
                    "kiln.protocol.herdr_rex_handle_separation",
                    PropertyKind::Always,
                    ok,
                );
                hasher.update(valid_rex.as_bytes());
            }
            _ => {
                // Rex OSC 7577 resume record decoder must never leak command/env secrets.
                let raw_resume = json!({
                    "records": [{
                        "chosen": true,
                        "program": "/nix/store/abc-claude/bin/claude",
                        "command": ["claude", "--token", "SUPER_SECRET_TOKEN"],
                        "env": { "ANTHROPIC_API_KEY": "sk-ant-secret" },
                        "trusted": true
                    }]
                });
                let mut pane = kiln_adapter_rex::protocol::base_pane_from_block(
                    &kiln_adapter_rex::RexSessionItem {
                        session_id: "s1".to_owned(),
                        label: "kiln".to_owned(),
                    },
                    &kiln_adapter_rex::RexBlockItem {
                        block_id: Some("block:01234567-89ab-cdef-0123-456789abcde1".to_owned()),
                        label: "worker".to_owned(),
                        creator_name: Some(kiln_adapter_rex::REX_TERMINAL_CREATOR.to_owned()),
                        flavor: Some("terminal".to_owned()),
                        placement: String::new(),
                        window_id: Some("w1".to_owned()),
                        owner: None,
                    },
                );
                let encoded = serde_json::to_vec(&raw_resume).unwrap_or_default();
                kiln_adapter_rex::protocol::enrich_from_resume_records(&mut pane, &encoded);
                let serialized = serde_json::to_string(&pane).unwrap_or_default();
                let no_secret_leak = pane.resume_program.as_deref() == Some("claude")
                    && !serialized.contains("SUPER_SECRET_TOKEN")
                    && !serialized.contains("sk-ant-secret");
                cc_assert_always!(
                    no_secret_leak,
                    "kiln.protocol.rex_resume_secret_redaction",
                    &json!({ "resume_program": pane.resume_program })
                );
                oracle.record(
                    "kiln.protocol.rex_resume_secret_redaction",
                    PropertyKind::Always,
                    no_secret_leak,
                );
                hasher.update(serialized.as_bytes());
            }
        }
    }

    cc_assert_sometimes!(
        rex_block_admitted && unsafe_handle_rejected,
        "kiln.protocol.rex_handles_exercised",
        &json!({ "admitted": rex_block_admitted, "rejected": unsafe_handle_rejected })
    );
    oracle.record(
        "kiln.protocol.rex_handles_exercised",
        PropertyKind::Sometimes,
        rex_block_admitted && unsafe_handle_rejected,
    );

    cc_assert_reachable!("kiln.protocol.fuzz_completed", &json!({ "rounds": rounds }));
    oracle.record(
        "kiln.protocol.fuzz_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), rounds)
}

/// Execute an offline deterministic multi-seed ChaosControl campaign and return
/// a BLAKE3-sealed [`CampaignEvidenceReceipt`].
#[must_use]
pub fn run_offline_campaign(
    seed_count: usize,
    steps_per_seed: usize,
    base_seed: u64,
) -> CampaignEvidenceReceipt {
    let bounded_seeds = seed_count.clamp(1, 256);
    let mut oracle = AssertionOracle::new();
    let mut seeds = Vec::with_capacity(bounded_seeds);
    let mut digest_hasher = blake3::Hasher::new();

    for idx in 0..bounded_seeds {
        let seed = base_seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        seeds.push(seed);
        let report = execute_seed(seed, steps_per_seed, &mut oracle);
        digest_hasher.update(&seed.to_le_bytes());
        digest_hasher.update(report.fleet_digest.as_bytes());
        digest_hasher.update(report.workflow_digest.as_bytes());
        digest_hasher.update(report.protocol_digest.as_bytes());
        digest_hasher.update(report.pane_lease_digest.as_bytes());
        digest_hasher.update(report.rex_chaos_digest.as_bytes());
        digest_hasher.update(report.claim_authority_digest.as_bytes());
        digest_hasher.update(report.scheduler_migrate_digest.as_bytes());
        digest_hasher.update(report.ops_tokens_digest.as_bytes());
        digest_hasher.update(report.pass5_digest.as_bytes());
        digest_hasher.update(report.mantle_digest.as_bytes());
        digest_hasher.update(report.fleet_cas_digest.as_bytes());
        digest_hasher.update(report.service_bundle_digest.as_bytes());
        digest_hasher.update(report.implementer_wal_digest.as_bytes());
        digest_hasher.update(report.speculative_train_digest.as_bytes());
        digest_hasher.update(report.merge_train_digest.as_bytes());
        digest_hasher.update(report.jobrunner_digest.as_bytes());
    }

    let seed_digests_blake3 = format!("b3:{}", digest_hasher.finalize().to_hex());
    let unsatisfied_properties = oracle.unsatisfied();
    let verdict = if unsatisfied_properties.is_empty() {
        "PASS".to_owned()
    } else {
        "FAIL".to_owned()
    };

    let receipt = CampaignEvidenceReceipt {
        schema: EVIDENCE_SCHEMA.to_owned(),
        vcpus: REQUIRED_VCPUS,
        seeds,
        steps_per_seed,
        verdict,
        unsatisfied_properties,
        properties: oracle.tallies().clone(),
        seed_digests_blake3,
        canonical_blake3: String::new(),
        non_claims: vec![
            "Single-vCPU deterministic contract (vcpus=1); portable KVM rejects strict SMP."
                .to_owned(),
            "Offline campaign exercises real on-disk SQLite WAL Implementer, speculative_train, merge_train, and jobrunner planning/triage/admission shells, without external network RPCs, live KVM hypercalls, or subprocess execution."
                .to_owned(),
        ],
    };

    seal_receipt(receipt)
}

/// Seal a receipt with its canonical BLAKE3 digest, computed over the
/// serialized receipt with an empty `canonical_blake3` field.
#[must_use]
pub fn seal_receipt(mut receipt: CampaignEvidenceReceipt) -> CampaignEvidenceReceipt {
    receipt.canonical_blake3 = String::new();
    let body = serde_json::to_vec(&receipt).unwrap_or_default();
    receipt.canonical_blake3 = format!("b3:{}", blake3::hash(&body).to_hex());
    receipt
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.assurance.chaoscontrol_real_shells]
    #[test]
    fn offline_multi_seed_campaign_passes_all_invariants_deterministically() {
        let first = run_offline_campaign(8, 80, 0x4B49_4C4E_0001);
        let second = run_offline_campaign(8, 80, 0x4B49_4C4E_0001);

        assert_eq!(
            first, second,
            "identical seeds must produce byte-identical receipts"
        );
        assert!(
            first.unsatisfied_properties.is_empty(),
            "unsatisfied: {:?}",
            first.unsatisfied_properties
        );
        assert_eq!(first.verdict, "PASS");
        assert_eq!(first.vcpus, 1);
        assert!(first.canonical_blake3.starts_with("b3:"));
        assert!(first.properties.len() >= 12);
        // Confirm all 4 real-shell chaos harnesses emitted satisfied properties.
        for expected in [
            "kiln.implementer_wal.harness_completed",
            "kiln.implementer_wal.crash_reopen_durability_exact",
            "kiln.speculative_train.harness_completed",
            "kiln.speculative_train.stack_identity_and_bisect_invariants",
            "kiln.merge_train.harness_completed",
            "kiln.merge_train.forbidden_main_master_rejected",
            "kiln.jobrunner.harness_completed",
            "kiln.jobrunner.triage_retry_budget_strictly_bounded",
        ] {
            assert!(
                first
                    .properties
                    .get(expected)
                    .is_some_and(PropertyTally::is_satisfied),
                "expected satisfied real-shell property {expected}"
            );
        }
    }

    // r[verify kiln.assurance.chaoscontrol_real_shells.scenario]
    #[test]
    fn assertion_oracle_fails_closed_on_any_always_violation() {
        let mut oracle = AssertionOracle::new();
        oracle.record("kiln.real_shell.safety", PropertyKind::Always, true);
        assert!(oracle.unsatisfied().is_empty());
        oracle.record("kiln.real_shell.safety", PropertyKind::Always, false);
        assert_eq!(
            oracle.unsatisfied(),
            vec!["kiln.real_shell.safety".to_owned()]
        );
    }
}
