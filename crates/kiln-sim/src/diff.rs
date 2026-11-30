//! Pairwise differential verification harness for `kiln-sim` backed by
//! `differential-execution-core`.
//!
//! Compares two independent fleet execution backends on identical seeded
//! [`SimConfig`] workloads:
//! - Backend A: Primary in-memory [`crate::world::SimWorld`] simulation
//!   (`WatchRing` + `FleetClaimRegistry` + `FinalizerState`).
//! - Backend B: Independent JSON-roundtripped shadow re-execution producing
//!   normalized [`differential_execution_core`] observations.

use differential_execution_core::{
    AdmittedObservation, CanonicalValue, CaseDraft, ComparisonReport, ComparisonVerdict,
    EntropyBinding, ExecutionCase, Identity, NormalizedObservation, ObservationBounds,
    ObservationProfiles, OptionalOutcome, ReplayArtifact, ReplayContext, ResourceOutcome,
    SemanticEvent, admit_case, admit_independent_backends, admit_observation,
    build_replay_artifact, compare_pairwise, validate_replay,
};
use serde::{Deserialize, Serialize};

use crate::runner::{run_simulation, run_simulation_with_faults};
use crate::world::{SimConfig, SimFaults, SimReport, SimWorld, check_invariants};

const CASE_PROGRAM_TAG: &[u8] = b"kiln-sim.fleet-chaos-workload.v1";
const CASE_EFFECTS_TAG: &[u8] = b"kiln-sim.pure-state-machines.v1";
const BACKEND_COHORT_TAG: &[u8] = b"kiln-sim.backend-cohort.v1";
const RUNTIME_COHORT_TAG: &[u8] = b"kiln-sim.runtime-cohort.v1";
const ADAPTER_CONTRACT_TAG: &[u8] = b"kiln-sim.adapter-contract.v1";
const NORMALIZATION_TAG: &[u8] = b"kiln-sim.normalization.v1";
const VALUE_SCHEMA_TAG: &[u8] = b"kiln-sim.sim-report-canonical.v1";
const RESOURCE_CLASS_TAG: &[u8] = b"kiln-sim.resource-class.v1";

const BACKEND_PRIMARY_ID: &[u8] = b"kiln-sim.backend.simworld-primary.v1";
const ADAPTER_PRIMARY_ID: &[u8] = b"kiln-sim.adapter.direct-memory.v1";
const BACKEND_SHADOW_ID: &[u8] = b"kiln-sim.backend.shadow-reexec.v1";
const ADAPTER_SHADOW_ID: &[u8] = b"kiln-sim.adapter.json-roundtrip.v1";

const MAX_OBSERVATION_EVENTS: u32 = 32;
const MAX_OBSERVATION_VALUE_BYTES: u32 = 4_096;
const MAX_OBSERVATION_SET_METADATA: u32 = 64;

/// Summary of a pairwise differential parity run across Backend A and Backend B.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DifferentialParityReport {
    /// Seed shared by both backends.
    pub seed: u64,
    /// Number of simulated steps executed.
    pub steps_executed: usize,
    /// Content-addressed differential case identity.
    pub case_identity: Identity,
    /// Normalized final state identity from Backend A (`SimWorld` primary).
    pub left_final_state: Identity,
    /// Normalized final state identity from Backend B (independent shadow).
    pub right_final_state: Identity,
    /// Primary `SimReport` emitted by Backend A.
    pub primary_report: SimReport,
    /// Shadow `SimReport` emitted by Backend B.
    pub shadow_report: SimReport,
    /// Pairwise comparison result produced by `differential-execution-core`.
    pub comparison: ComparisonReport,
    /// Identity-bound replay artifact validated by `differential-execution-core`.
    pub replay_artifact: ReplayArtifact,
}

struct EvaluatedPair {
    case_identity: Identity,
    left_final_state: Identity,
    right_final_state: Identity,
    comparison: ComparisonReport,
    replay_artifact: ReplayArtifact,
}

/// Run Backend A (`SimWorld` primary) and Backend B (independent shadow
/// re-execution) on `config`, verifying exact normalized observation parity and
/// identity-bound digest equality via `differential-execution-core`.
///
/// # Errors
/// Returns a descriptive error string if case/observation admission, backend
/// independence, replay validation, simulation invariants, or pairwise parity
/// fails.
pub fn run_differential_parity(config: &SimConfig) -> Result<DifferentialParityReport, String> {
    let primary_report = run_primary_backend(config)?;
    let shadow_report = run_shadow_backend(config)?;
    let evaluated = evaluate_pairwise_reports(config, &primary_report, &shadow_report)?;

    if evaluated.comparison.verdict != ComparisonVerdict::Agreement {
        return Err(format!(
            "differential parity divergence detected at {:?}",
            evaluated.comparison.mismatch
        ));
    }

    if evaluated.left_final_state != evaluated.right_final_state {
        return Err(format!(
            "final state digest mismatch: {} != {}",
            evaluated.left_final_state.to_hex(),
            evaluated.right_final_state.to_hex()
        ));
    }

    Ok(DifferentialParityReport {
        seed: config.seed,
        steps_executed: primary_report.steps_executed,
        case_identity: evaluated.case_identity,
        left_final_state: evaluated.left_final_state,
        right_final_state: evaluated.right_final_state,
        primary_report,
        shadow_report,
        comparison: evaluated.comparison,
        replay_artifact: evaluated.replay_artifact,
    })
}

/// Negative parity check that deliberately perturbs Backend B's normalized
/// output to prove `differential-execution-core` detects backend divergence.
///
/// Returns `Ok(true)` when `compare_pairwise` emits [`ComparisonVerdict::Divergence`]
/// with a concrete [`differential_execution_core::MismatchPath`].
///
/// # Errors
/// Returns an error string if the underlying simulation or admission steps fail.
pub fn detect_synthetic_divergence(config: &SimConfig) -> Result<bool, String> {
    let primary_report = run_primary_backend(config)?;
    let mut perturbed_shadow = run_shadow_backend(config)?;
    perturbed_shadow.claims_granted = perturbed_shadow.claims_granted.wrapping_add(1);
    perturbed_shadow.final_digest_hex = derive_id(
        b"kiln-sim.diff.synthetic-divergence.v1",
        &[
            perturbed_shadow.final_digest_hex.as_bytes(),
            &perturbed_shadow.claims_granted.to_le_bytes(),
        ],
    )?
    .to_hex();

    let evaluated = evaluate_pairwise_reports(config, &primary_report, &perturbed_shadow)?;
    Ok(
        evaluated.comparison.verdict == ComparisonVerdict::Divergence
            && evaluated.comparison.mismatch.is_some(),
    )
}

fn evaluate_pairwise_reports(
    config: &SimConfig,
    primary_report: &SimReport,
    shadow_report: &SimReport,
) -> Result<EvaluatedPair, String> {
    let case = admit_sim_case(config)?;
    let bounds = default_bounds()?;

    let left_obs = build_admitted_observation(
        &case,
        config,
        primary_report,
        BACKEND_PRIMARY_ID,
        ADAPTER_PRIMARY_ID,
        bounds,
    )?;
    let right_obs = build_admitted_observation(
        &case,
        config,
        shadow_report,
        BACKEND_SHADOW_ID,
        ADAPTER_SHADOW_ID,
        bounds,
    )?;

    admit_independent_backends(Some(&left_obs), Some(&right_obs))
        .map_err(|err| format!("independent backend admission failed: {err:?}"))?;

    let comparison = compare_pairwise(&left_obs, &right_obs);
    let replay_context = build_replay_context(&case, &left_obs, &right_obs);
    let seed_entropy = derive_id(b"kiln-sim.entropy.seed.v1", &[&config.seed.to_le_bytes()])?;
    let replay_artifact = build_replay_artifact(
        replay_context,
        EntropyBinding::Declared(vec![seed_entropy]),
        &left_obs,
        &right_obs,
        comparison,
    )
    .map_err(|err| format!("failed to build replay artifact: {err:?}"))?;
    validate_replay(&replay_artifact, replay_context)
        .map_err(|err| format!("replay validation failed: {err:?}"))?;

    Ok(EvaluatedPair {
        case_identity: case.identity(),
        left_final_state: left_obs.observation().final_state,
        right_final_state: right_obs.observation().final_state,
        comparison,
        replay_artifact,
    })
}

fn run_primary_backend(config: &SimConfig) -> Result<SimReport, String> {
    run_simulation(config).map_err(|err| format!("primary SimWorld invariant failure: {err}"))
}

fn run_shadow_backend(config: &SimConfig) -> Result<SimReport, String> {
    let encoded_cfg =
        serde_json::to_vec(config).map_err(|err| format!("shadow config encode failed: {err}"))?;
    let shadow_cfg: SimConfig = serde_json::from_slice(&encoded_cfg)
        .map_err(|err| format!("shadow config decode failed: {err}"))?;

    let initial_world = SimWorld::new(&shadow_cfg);
    check_invariants(&initial_world)
        .map_err(|err| format!("shadow initial world invariant failure: {err}"))?;

    let shadow_report = run_simulation_with_faults(&shadow_cfg, &SimFaults::all())
        .map_err(|err| format!("shadow simulation invariant failure: {err}"))?;
    let encoded_report = serde_json::to_vec(&shadow_report)
        .map_err(|err| format!("shadow report encode failed: {err}"))?;
    let decoded_report: SimReport = serde_json::from_slice(&encoded_report)
        .map_err(|err| format!("shadow report decode failed: {err}"))?;
    Ok(decoded_report)
}

fn admit_sim_case(config: &SimConfig) -> Result<ExecutionCase, String> {
    let program = derive_id(b"kiln-sim.program.v1", &[CASE_PROGRAM_TAG])?;
    let arguments = derive_config_identity(config)?;
    let initial_world = SimWorld::new(config);
    let initial_digest = Identity::from_hex(&initial_world.report().final_digest_hex)
        .map_err(|err| format!("invalid initial world digest: {err:?}"))?;
    let effects = derive_id(b"kiln-sim.effects.v1", &[CASE_EFFECTS_TAG])?;
    let backend_cohort = derive_id(b"kiln-sim.cohort.v1", &[BACKEND_COHORT_TAG])?;
    let runtime_cohort = derive_id(b"kiln-sim.runtime.v1", &[RUNTIME_COHORT_TAG])?;
    let resources = derive_id(
        b"kiln-sim.resources.v1",
        &[
            &(config.steps as u64).to_le_bytes(),
            &(config.watch_ring_capacity as u64).to_le_bytes(),
            &(config.fdb_max_unavailable as u64).to_le_bytes(),
        ],
    )?;
    let adapter_contract = derive_id(b"kiln-sim.adapter.v1", &[ADAPTER_CONTRACT_TAG])?;
    let normalization = derive_id(b"kiln-sim.normalization.v1", &[NORMALIZATION_TAG])?;

    admit_case(CaseDraft {
        program: Some(program),
        arguments: Some(arguments),
        initial_state: Some(initial_digest),
        effects: Some(effects),
        backend_cohort: Some(backend_cohort),
        runtime_cohort: Some(runtime_cohort),
        resources: Some(resources),
        adapter_contract: Some(adapter_contract),
        normalization: Some(normalization),
    })
    .map_err(|err| format!("failed to admit differential case: {err:?}"))
}

fn default_bounds() -> Result<ObservationBounds, String> {
    ObservationBounds::new(
        MAX_OBSERVATION_EVENTS,
        MAX_OBSERVATION_VALUE_BYTES,
        MAX_OBSERVATION_SET_METADATA,
    )
    .map_err(|err| format!("invalid observation bounds: {err:?}"))
}

fn build_admitted_observation(
    case: &ExecutionCase,
    config: &SimConfig,
    report: &SimReport,
    backend_tag: &[u8],
    adapter_tag: &[u8],
    bounds: ObservationBounds,
) -> Result<AdmittedObservation, String> {
    let final_state = Identity::from_hex(&report.final_digest_hex)
        .map_err(|err| format!("invalid report final_digest_hex: {err:?}"))?;
    let value_schema = derive_id(b"kiln-sim.value-schema.v1", &[VALUE_SCHEMA_TAG])?;
    let value_bytes = encode_canonical_report_bytes(report, final_state);

    let events = vec![
        build_event(
            b"fleet.claims",
            b"lifecycle",
            &[
                &report.claims_granted.to_le_bytes(),
                &report.claims_denied.to_le_bytes(),
            ],
        )?,
        build_event(
            b"fleet.scheduling",
            b"cordon_fdb",
            &[
                &report.cordons_applied.to_le_bytes(),
                &report.cordons_denied_fdb.to_le_bytes(),
            ],
        )?,
        build_event(
            b"fleet.drift",
            b"classify",
            &[&report.drift_transitions.to_le_bytes()],
        )?,
        build_event(
            b"fleet.finalizers",
            b"lifecycle",
            &[
                &report.finalizers_completed.to_le_bytes(),
                &report.finalizers_force_cleared.to_le_bytes(),
            ],
        )?,
        build_event(
            b"fleet.watch",
            b"ring_stream",
            &[&report.watch_events_emitted.to_le_bytes()],
        )?,
        build_event(
            b"fleet.invariants",
            b"oracle_check",
            &[
                &(report.steps_executed as u64).to_le_bytes(),
                &report.invariants_checked.to_le_bytes(),
            ],
        )?,
    ];

    let resource_class = derive_id(b"kiln-sim.resource-class.v1", &[RESOURCE_CLASS_TAG])?;
    let resource_detail = derive_id(
        b"kiln-sim.resource-detail.v1",
        &[
            &(report.steps_executed as u64).to_le_bytes(),
            &report.invariants_checked.to_le_bytes(),
            &report.watch_events_emitted.to_le_bytes(),
        ],
    )?;

    let mut set_metadata = Vec::with_capacity(config.hosts.len().saturating_add(1));
    for host in &config.hosts {
        set_metadata.push(derive_id(b"kiln-sim.host-meta.v1", &[host.as_bytes()])?);
    }
    set_metadata.push(derive_id(
        b"kiln-sim.limits-meta.v1",
        &[
            &(config.watch_ring_capacity as u64).to_le_bytes(),
            &(config.fdb_max_unavailable as u64).to_le_bytes(),
        ],
    )?);

    let observation = NormalizedObservation {
        case: case.identity(),
        profiles: ObservationProfiles::from(case.profiles()),
        backend_implementation: derive_id(b"kiln-sim.backend-impl.v1", &[backend_tag])?,
        adapter_implementation: derive_id(b"kiln-sim.adapter-impl.v1", &[adapter_tag])?,
        value: CanonicalValue {
            schema: value_schema,
            bytes: value_bytes,
        },
        events,
        trap: OptionalOutcome::Absent,
        interrupt: OptionalOutcome::Absent,
        resource: ResourceOutcome {
            class: resource_class,
            detail: resource_detail,
        },
        final_state,
        set_metadata,
    };

    admit_observation(case, observation, bounds)
        .map_err(|err| format!("observation admission failed: {err:?}"))
}

fn build_replay_context(
    case: &ExecutionCase,
    left: &AdmittedObservation,
    right: &AdmittedObservation,
) -> ReplayContext {
    let profiles = case.profiles();
    ReplayContext {
        case: case.identity(),
        adapter_contract: profiles.adapter_contract,
        backend_cohort: profiles.backend_cohort,
        runtime_cohort: profiles.runtime_cohort,
        resources: profiles.resources,
        normalization: profiles.normalization,
        left_backend: left.observation().backend_implementation,
        right_backend: right.observation().backend_implementation,
    }
}

fn build_event(class: &[u8], operation: &[u8], parts: &[&[u8]]) -> Result<SemanticEvent, String> {
    Ok(SemanticEvent {
        class: derive_id(b"kiln-sim.event-class.v1", &[class])?,
        operation: derive_id(b"kiln-sim.event-op.v1", &[operation])?,
        payload: derive_id(b"kiln-sim.event-payload.v1", parts)?,
    })
}

fn derive_config_identity(config: &SimConfig) -> Result<Identity, String> {
    let mut parts: Vec<Vec<u8>> = Vec::with_capacity(6_usize.saturating_add(config.hosts.len()));
    parts.push(config.seed.to_le_bytes().to_vec());
    parts.push((config.steps as u64).to_le_bytes().to_vec());
    parts.push(config.initial_time_ms.to_le_bytes().to_vec());
    parts.push(config.max_step_advance_ms.to_le_bytes().to_vec());
    parts.push((config.watch_ring_capacity as u64).to_le_bytes().to_vec());
    parts.push((config.fdb_max_unavailable as u64).to_le_bytes().to_vec());
    for host in &config.hosts {
        parts.push(host.as_bytes().to_vec());
    }
    let refs: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    derive_id(b"kiln-sim.config.v1", &refs)
}

fn encode_canonical_report_bytes(report: &SimReport, final_state: Identity) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(11 * 8 + 32);
    bytes.extend_from_slice(&report.seed.to_le_bytes());
    bytes.extend_from_slice(&(report.steps_executed as u64).to_le_bytes());
    bytes.extend_from_slice(&report.claims_granted.to_le_bytes());
    bytes.extend_from_slice(&report.claims_denied.to_le_bytes());
    bytes.extend_from_slice(&report.cordons_applied.to_le_bytes());
    bytes.extend_from_slice(&report.cordons_denied_fdb.to_le_bytes());
    bytes.extend_from_slice(&report.drift_transitions.to_le_bytes());
    bytes.extend_from_slice(&report.finalizers_completed.to_le_bytes());
    bytes.extend_from_slice(&report.finalizers_force_cleared.to_le_bytes());
    bytes.extend_from_slice(&report.watch_events_emitted.to_le_bytes());
    bytes.extend_from_slice(&report.invariants_checked.to_le_bytes());
    bytes.extend_from_slice(final_state.as_bytes());
    bytes
}

fn derive_id(domain: &[u8], parts: &[&[u8]]) -> Result<Identity, String> {
    Identity::derive(domain, parts).map_err(|err| format!("identity derivation failed: {err:?}"))
}
