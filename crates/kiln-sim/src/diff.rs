//! Pairwise differential verification harness for `kiln-sim` backed by
//! `differential-execution-core`.
//!
//! Compares two independent fleet execution backends on identical seeded
//! [`SimConfig`] workloads:
//! - Backend A: Primary in-memory [`crate::world::SimWorld`] simulation
//!   (`WatchRing` + `FleetClaimRegistry` + `FinalizerState`).
//! - Backend B: Independent JSON-roundtripped shadow re-execution producing
//!   normalized [`differential_execution_core`] observations.

use std::collections::BTreeMap;

use differential_execution_core::{
    AdmittedObservation, CanonicalValue, CaseDraft, ComparisonReport, ComparisonVerdict,
    EntropyBinding, ExecutionCase, Identity, NormalizedObservation, ObservationBounds,
    ObservationProfiles, OptionalOutcome, ReplayArtifact, ReplayContext, ResourceOutcome,
    SemanticEvent, admit_case, admit_independent_backends, admit_observation,
    build_replay_artifact, compare_pairwise, validate_replay,
};
use kiln_core::fleet::remediation::{
    FailureSource, RemediationAttemptRecord, RemediationDecision, RemediationFailureReport,
    RemediationPolicy, compute_failure_fingerprint, plan_remediation,
};
use kiln_core::fleet::tokens::{
    ApiTokenAction, ApiTokenAuthResult, ApiTokenMintSpec, ApiTokenRecord, AuthorAssociation,
    CreatePrApprovalInput, DecidePrApprovalInput, PrApprovalRecord, TokenRole, VerifyApiTokenInput,
    create_pr_approval, decide_pr_approval, evaluate_pr_trust, mint_api_token_record,
    revoke_api_token, verify_api_token,
};
use kiln_core::fleet::workload_identity::{
    JwksDocument, OidcDiscoveryDocument, PreparedWorkloadToken, UcanCapability,
    WorkloadIdentityPolicy, WorkloadTokenFormat, WorkloadTokenRequest, assemble_signed_jwt,
    build_ed25519_jwks, build_oidc_discovery, prepare_workload_token,
};
use kiln_core::nix_ci::{
    BuildReuseDisposition, CI_POLICY_SCHEMA_VERSION, CachedBuildHit, CiRepoPolicy,
    EffectFailureAction, EffectSpec, EffectStepDisposition, EffectTrigger, EffectTriggerContext,
    GcRootPlan, ObservedDerivation, plan_build_reuse, plan_effects_dag,
    plan_latest_branch_gc_roots, validate_ci_policy,
};
use serde::de::DeserializeOwned;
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
            b"pause_fdb",
            &[
                &report.pauses_applied.to_le_bytes(),
                &report.pauses_denied_fdb.to_le_bytes(),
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
    bytes.extend_from_slice(&report.pauses_applied.to_le_bytes());
    bytes.extend_from_slice(&report.pauses_denied_fdb.to_le_bytes());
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

/// Summary of a pairwise differential parity check for a pure `kiln-core` engine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PureEngineParityReport {
    /// Stable pure engine name (`workload_identity`, `tokens`, `remediation`, `nix_ci`).
    pub engine: String,
    /// Seed driving deterministic input derivation.
    pub seed: u64,
    /// Content-addressed differential case identity.
    pub case_identity: Identity,
    /// Normalized final state identity from Backend A (direct in-memory execution).
    pub left_final_state: Identity,
    /// Normalized final state identity from Backend B (JSON-roundtripped shadow re-execution).
    pub right_final_state: Identity,
    /// Pairwise comparison result produced by `differential-execution-core`.
    pub comparison: ComparisonReport,
    /// Identity-bound replay artifact validated by `differential-execution-core`.
    pub replay_artifact: ReplayArtifact,
}

struct EngineNormalizedOutput {
    final_state: Identity,
    value_bytes: Vec<u8>,
    events: Vec<SemanticEvent>,
    resource_detail: Identity,
    set_metadata: Vec<Identity>,
}

fn json_roundtrip<T: Serialize + DeserializeOwned>(value: &T, label: &str) -> Result<T, String> {
    let encoded =
        serde_json::to_vec(value).map_err(|err| format!("shadow {label} encode failed: {err}"))?;
    serde_json::from_slice(&encoded).map_err(|err| format!("shadow {label} decode failed: {err}"))
}

fn evaluate_pure_engine_pair(
    engine: &str,
    seed: u64,
    arguments: Identity,
    initial_state: Identity,
    left: &EngineNormalizedOutput,
    right: &EngineNormalizedOutput,
) -> Result<EvaluatedPair, String> {
    let program = derive_id(b"kiln-sim.engine.program.v1", &[engine.as_bytes()])?;
    let effects = derive_id(b"kiln-sim.engine.effects.v1", &[CASE_EFFECTS_TAG])?;
    let backend_cohort = derive_id(b"kiln-sim.cohort.v1", &[BACKEND_COHORT_TAG])?;
    let runtime_cohort = derive_id(b"kiln-sim.runtime.v1", &[RUNTIME_COHORT_TAG])?;
    let resources = derive_id(
        b"kiln-sim.engine.resources.v1",
        &[engine.as_bytes(), &seed.to_le_bytes()],
    )?;
    let adapter_contract = derive_id(b"kiln-sim.adapter.v1", &[ADAPTER_CONTRACT_TAG])?;
    let normalization = derive_id(b"kiln-sim.normalization.v1", &[NORMALIZATION_TAG])?;

    let case = admit_case(CaseDraft {
        program: Some(program),
        arguments: Some(arguments),
        initial_state: Some(initial_state),
        effects: Some(effects),
        backend_cohort: Some(backend_cohort),
        runtime_cohort: Some(runtime_cohort),
        resources: Some(resources),
        adapter_contract: Some(adapter_contract),
        normalization: Some(normalization),
    })
    .map_err(|err| format!("failed to admit {engine} differential case: {err:?}"))?;

    let bounds = default_bounds()?;
    let value_schema = derive_id(b"kiln-sim.engine.value-schema.v1", &[engine.as_bytes()])?;
    let resource_class = derive_id(b"kiln-sim.resource-class.v1", &[RESOURCE_CLASS_TAG])?;

    let left_obs = admit_observation(
        &case,
        NormalizedObservation {
            case: case.identity(),
            profiles: ObservationProfiles::from(case.profiles()),
            backend_implementation: derive_id(b"kiln-sim.backend-impl.v1", &[BACKEND_PRIMARY_ID])?,
            adapter_implementation: derive_id(b"kiln-sim.adapter-impl.v1", &[ADAPTER_PRIMARY_ID])?,
            value: CanonicalValue {
                schema: value_schema,
                bytes: left.value_bytes.clone(),
            },
            events: left.events.clone(),
            trap: OptionalOutcome::Absent,
            interrupt: OptionalOutcome::Absent,
            resource: ResourceOutcome {
                class: resource_class,
                detail: left.resource_detail,
            },
            final_state: left.final_state,
            set_metadata: left.set_metadata.clone(),
        },
        bounds,
    )
    .map_err(|err| format!("left {engine} observation admission failed: {err:?}"))?;

    let right_obs = admit_observation(
        &case,
        NormalizedObservation {
            case: case.identity(),
            profiles: ObservationProfiles::from(case.profiles()),
            backend_implementation: derive_id(b"kiln-sim.backend-impl.v1", &[BACKEND_SHADOW_ID])?,
            adapter_implementation: derive_id(b"kiln-sim.adapter-impl.v1", &[ADAPTER_SHADOW_ID])?,
            value: CanonicalValue {
                schema: value_schema,
                bytes: right.value_bytes.clone(),
            },
            events: right.events.clone(),
            trap: OptionalOutcome::Absent,
            interrupt: OptionalOutcome::Absent,
            resource: ResourceOutcome {
                class: resource_class,
                detail: right.resource_detail,
            },
            final_state: right.final_state,
            set_metadata: right.set_metadata.clone(),
        },
        bounds,
    )
    .map_err(|err| format!("right {engine} observation admission failed: {err:?}"))?;

    admit_independent_backends(Some(&left_obs), Some(&right_obs))
        .map_err(|err| format!("{engine} independent backend admission failed: {err:?}"))?;

    let comparison = compare_pairwise(&left_obs, &right_obs);
    let replay_context = build_replay_context(&case, &left_obs, &right_obs);
    let seed_entropy = derive_id(
        b"kiln-sim.engine.entropy.v1",
        &[engine.as_bytes(), &seed.to_le_bytes()],
    )?;
    let replay_artifact = build_replay_artifact(
        replay_context,
        EntropyBinding::Declared(vec![seed_entropy]),
        &left_obs,
        &right_obs,
        comparison,
    )
    .map_err(|err| format!("failed to build {engine} replay artifact: {err:?}"))?;
    validate_replay(&replay_artifact, replay_context)
        .map_err(|err| format!("{engine} replay validation failed: {err:?}"))?;

    Ok(EvaluatedPair {
        case_identity: case.identity(),
        left_final_state: left_obs.observation().final_state,
        right_final_state: right_obs.observation().final_state,
        comparison,
        replay_artifact,
    })
}

fn finalize_engine_parity(
    engine: &str,
    seed: u64,
    evaluated: EvaluatedPair,
) -> Result<PureEngineParityReport, String> {
    if evaluated.comparison.verdict != ComparisonVerdict::Agreement {
        return Err(format!(
            "{engine} differential parity divergence detected at {:?}",
            evaluated.comparison.mismatch
        ));
    }
    if evaluated.left_final_state != evaluated.right_final_state {
        return Err(format!(
            "{engine} final state digest mismatch: {} != {}",
            evaluated.left_final_state.to_hex(),
            evaluated.right_final_state.to_hex()
        ));
    }
    Ok(PureEngineParityReport {
        engine: engine.to_string(),
        seed,
        case_identity: evaluated.case_identity,
        left_final_state: evaluated.left_final_state,
        right_final_state: evaluated.right_final_state,
        comparison: evaluated.comparison,
        replay_artifact: evaluated.replay_artifact,
    })
}

fn perturb_engine_output(
    engine: &str,
    mut output: EngineNormalizedOutput,
) -> Result<EngineNormalizedOutput, String> {
    output.final_state = derive_id(
        b"kiln-sim.engine.synthetic-divergence.v1",
        &[engine.as_bytes(), output.final_state.as_bytes()],
    )?;
    output.value_bytes.push(0xFF);
    Ok(output)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct WorkloadIdentityScenario {
    policy: WorkloadIdentityPolicy,
    oidc_request: WorkloadTokenRequest,
    ucan_request: WorkloadTokenRequest,
    pr_denied_request: WorkloadTokenRequest,
    kid: String,
    now_ms: u64,
    public_key: Vec<u8>,
    signature: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct WorkloadIdentityOutcome {
    discovery: OidcDiscoveryDocument,
    jwks: JwksDocument,
    oidc_prepared: PreparedWorkloadToken,
    oidc_jwt: String,
    ucan_prepared: PreparedWorkloadToken,
    ucan_jwt: String,
    pr_refusal_code: String,
}

fn workload_identity_scenario(seed: u64) -> WorkloadIdentityScenario {
    let now_ms = 1_764_500_000_000_u64.saturating_add(seed % 100_000);
    let rev = format!("rev-{seed:016x}");
    let cand = format!("cand-{seed:016x}");
    let policy = WorkloadIdentityPolicy {
        issuer_url: String::from("https://kiln.internal:8095"),
        allowed_audiences: vec![String::from("kiln-deploy"), String::from("nix-cache")],
        default_ttl_secs: 300,
        max_ttl_secs: 900,
        allow_pr_issuance: false,
    };
    let oidc_request = WorkloadTokenRequest {
        audience: String::from("kiln-deploy"),
        format: WorkloadTokenFormat::OidcJwt,
        repository: String::from("OnixResearch/kiln"),
        revision: rev.clone(),
        branch: String::from("main"),
        candidate_id: cand.clone(),
        attempt_id: Some(format!("attempt-{seed:08x}")),
        fence: Some((seed % 10_000).saturating_add(1)),
        is_pull_request: false,
        actor: String::from("kiln-worker"),
        requested_ttl_secs: Some(600),
        requested_capabilities: Vec::new(),
    };
    let ucan_request = WorkloadTokenRequest {
        audience: String::from("nix-cache"),
        format: WorkloadTokenFormat::Ucan,
        repository: String::from("OnixResearch/kiln"),
        revision: rev.clone(),
        branch: String::from("main"),
        candidate_id: cand.clone(),
        attempt_id: None,
        fence: Some((seed % 10_000).saturating_add(2)),
        is_pull_request: false,
        actor: String::from("kiln-worker"),
        requested_ttl_secs: None,
        requested_capabilities: vec![UcanCapability {
            with: String::from("kiln://repo/OnixResearch/kiln"),
            can: String::from("nix-cache/push"),
        }],
    };
    let pr_denied_request = WorkloadTokenRequest {
        is_pull_request: true,
        ..oidc_request.clone()
    };
    let mut public_key = Vec::with_capacity(32);
    for idx in 0_u8..32 {
        public_key.push(idx.wrapping_add((seed & 0xFF) as u8));
    }
    let mut signature = Vec::with_capacity(64);
    for idx in 0_u8..64 {
        signature.push(idx.wrapping_mul(3).wrapping_add((seed & 0xFF) as u8));
    }

    WorkloadIdentityScenario {
        policy,
        oidc_request,
        ucan_request,
        pr_denied_request,
        kid: format!("kid-{:08x}", (seed & 0xFFFF_FFFF) as u32),
        now_ms,
        public_key,
        signature,
    }
}

fn execute_workload_identity(
    scenario: &WorkloadIdentityScenario,
) -> Result<WorkloadIdentityOutcome, String> {
    let pub_key: [u8; 32] = scenario
        .public_key
        .as_slice()
        .try_into()
        .map_err(|_| String::from("invalid 32-byte test public key"))?;
    let sig_bytes: [u8; 64] = scenario
        .signature
        .as_slice()
        .try_into()
        .map_err(|_| String::from("invalid 64-byte test signature"))?;

    let discovery = build_oidc_discovery(&scenario.policy.issuer_url)
        .map_err(|err| format!("oidc discovery failed: {}", err.message))?;
    let jwks = build_ed25519_jwks(&scenario.kid, &pub_key)
        .map_err(|err| format!("jwks build failed: {}", err.message))?;
    let oidc_prepared = prepare_workload_token(
        &scenario.policy,
        &scenario.oidc_request,
        scenario.now_ms,
        &scenario.kid,
        None,
    )
    .map_err(|err| format!("oidc prepare failed: {}", err.message))?;
    let oidc_jwt = assemble_signed_jwt(&oidc_prepared, &sig_bytes);

    let ucan_prepared = prepare_workload_token(
        &scenario.policy,
        &scenario.ucan_request,
        scenario.now_ms,
        &scenario.kid,
        None,
    )
    .map_err(|err| format!("ucan prepare failed: {}", err.message))?;
    let ucan_jwt = assemble_signed_jwt(&ucan_prepared, &sig_bytes);

    let pr_refusal_code = match prepare_workload_token(
        &scenario.policy,
        &scenario.pr_denied_request,
        scenario.now_ms,
        &scenario.kid,
        None,
    ) {
        Ok(_) => return Err(String::from("expected PR workload token issuance to fail")),
        Err(diag) => diag.code,
    };

    Ok(WorkloadIdentityOutcome {
        discovery,
        jwks,
        oidc_prepared,
        oidc_jwt,
        ucan_prepared,
        ucan_jwt,
        pr_refusal_code,
    })
}

fn normalize_workload_identity(
    outcome: &WorkloadIdentityOutcome,
) -> Result<EngineNormalizedOutput, String> {
    let encoded = serde_json::to_vec(outcome)
        .map_err(|err| format!("workload_identity outcome encode failed: {err}"))?;
    let final_state = derive_id(
        b"kiln-sim.workload-identity.final.v1",
        &[
            &encoded,
            outcome.oidc_prepared.jti.as_bytes(),
            outcome.ucan_prepared.jti.as_bytes(),
            outcome.pr_refusal_code.as_bytes(),
        ],
    )?;
    let events = vec![
        build_event(
            b"fleet.workload_identity",
            b"oidc_jwt",
            &[
                outcome.oidc_prepared.jti.as_bytes(),
                outcome.oidc_jwt.as_bytes(),
            ],
        )?,
        build_event(
            b"fleet.workload_identity",
            b"ucan_jwt",
            &[
                outcome.ucan_prepared.jti.as_bytes(),
                outcome.ucan_jwt.as_bytes(),
            ],
        )?,
        build_event(
            b"fleet.workload_identity",
            b"pr_policy_refusal",
            &[outcome.pr_refusal_code.as_bytes()],
        )?,
    ];
    let mut value_bytes = Vec::with_capacity(96);
    value_bytes.extend_from_slice(final_state.as_bytes());
    value_bytes.extend_from_slice(&outcome.oidc_prepared.expires_ms.to_le_bytes());
    value_bytes.extend_from_slice(&outcome.ucan_prepared.expires_ms.to_le_bytes());
    value_bytes.extend_from_slice(&(outcome.jwks.keys.len() as u64).to_le_bytes());
    let resource_detail = derive_id(
        b"kiln-sim.workload-identity.resource.v1",
        &[
            outcome.discovery.issuer.as_bytes(),
            &(outcome.jwks.keys.len() as u64).to_le_bytes(),
        ],
    )?;
    let set_metadata = vec![
        derive_id(
            b"kiln-sim.workload-identity.meta.v1",
            &[outcome.discovery.jwks_uri.as_bytes()],
        )?,
        derive_id(
            b"kiln-sim.workload-identity.meta.v1",
            &[outcome.pr_refusal_code.as_bytes()],
        )?,
    ];
    Ok(EngineNormalizedOutput {
        final_state,
        value_bytes,
        events,
        resource_detail,
        set_metadata,
    })
}

/// Pairwise differential parity check for `kiln_core::fleet::workload_identity`.
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_workload_identity_differential_parity(
    seed: u64,
) -> Result<PureEngineParityReport, String> {
    let scenario = workload_identity_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.workload-identity.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.workload-identity.init.v1",
        &[scenario.policy.issuer_url.as_bytes(), &seed.to_le_bytes()],
    )?;

    let left_raw = execute_workload_identity(&scenario)?;
    let shadow_scenario = json_roundtrip(&scenario, "workload_identity scenario")?;
    let right_raw = json_roundtrip(
        &execute_workload_identity(&shadow_scenario)?,
        "workload_identity outcome",
    )?;

    let left = normalize_workload_identity(&left_raw)?;
    let right = normalize_workload_identity(&right_raw)?;
    let evaluated = evaluate_pure_engine_pair(
        "workload_identity",
        seed,
        arguments,
        initial_state,
        &left,
        &right,
    )?;
    finalize_engine_parity("workload_identity", seed, evaluated)
}

/// Negative parity check verifying synthetic divergence detection for `workload_identity`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_workload_identity_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = workload_identity_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.workload-identity.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.workload-identity.init.v1",
        &[scenario.policy.issuer_url.as_bytes(), &seed.to_le_bytes()],
    )?;
    let left = normalize_workload_identity(&execute_workload_identity(&scenario)?)?;
    let shadow_scenario = json_roundtrip(&scenario, "workload_identity scenario")?;
    let right = perturb_engine_output(
        "workload_identity",
        normalize_workload_identity(&execute_workload_identity(&shadow_scenario)?)?,
    )?;
    let evaluated = evaluate_pure_engine_pair(
        "workload_identity",
        seed,
        arguments,
        initial_state,
        &left,
        &right,
    )?;
    Ok(
        evaluated.comparison.verdict == ComparisonVerdict::Divergence
            && evaluated.comparison.mismatch.is_some(),
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct TokensScenario {
    spec: ApiTokenMintSpec,
    plaintext: String,
    repository: String,
    pr_number: u64,
    candidate_id: String,
    revision: String,
    now_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct TokensOutcome {
    minted: ApiTokenRecord,
    verified_manage_claims: ApiTokenAuthResult,
    admin_forbidden_code: String,
    revoked: ApiTokenRecord,
    revoked_verify_code: String,
    member_trusted: bool,
    first_time_trusted: bool,
    pr_approved: PrApprovalRecord,
    stale_candidate_code: String,
}

fn tokens_scenario(seed: u64) -> TokensScenario {
    TokensScenario {
        spec: ApiTokenMintSpec {
            label: format!("fleet-worker-{seed:08x}"),
            owner: String::from("kiln-automation"),
            role: TokenRole::RepoWriter,
            allowed_repos: vec![String::from("OnixResearch/*")],
            ttl_secs: Some(3_600),
        },
        plaintext: format!("kiln_diff_token_{seed:016x}_material"),
        repository: String::from("OnixResearch/kiln"),
        pr_number: (seed % 9_000).saturating_add(1),
        candidate_id: format!("cand-{seed:016x}"),
        revision: format!("rev-{seed:016x}"),
        now_ms: 1_764_600_000_000_u64.saturating_add(seed % 50_000),
    }
}

fn execute_tokens(scenario: &TokensScenario) -> Result<TokensOutcome, String> {
    let minted = mint_api_token_record(&scenario.spec, &scenario.plaintext, scenario.now_ms)
        .map_err(|err| format!("mint_api_token_record failed: {}", err.message))?;
    let active_records = vec![minted.clone()];
    let verified_manage_claims = verify_api_token(&VerifyApiTokenInput {
        plaintext: &scenario.plaintext,
        records: &active_records,
        action: ApiTokenAction::ManageClaims,
        repository: Some(&scenario.repository),
        now_ms: scenario.now_ms.saturating_add(1_000),
        revocation_snapshot: None,
    })
    .map_err(|err| format!("verify_api_token ManageClaims failed: {}", err.message))?;

    let admin_forbidden_code = match verify_api_token(&VerifyApiTokenInput {
        plaintext: &scenario.plaintext,
        records: &active_records,
        action: ApiTokenAction::AdminControl,
        repository: Some(&scenario.repository),
        now_ms: scenario.now_ms.saturating_add(1_000),
        revocation_snapshot: None,
    }) {
        Ok(_) => {
            return Err(String::from(
                "expected RepoWriter AdminControl to be denied",
            ));
        }
        Err(diag) => diag.code,
    };

    let revoked = revoke_api_token(&minted, scenario.now_ms.saturating_add(2_000))
        .map_err(|err| format!("revoke_api_token failed: {}", err.message))?;
    let revoked_records = [revoked.clone()];
    let revoked_verify_code = match verify_api_token(&VerifyApiTokenInput {
        plaintext: &scenario.plaintext,
        records: &revoked_records,
        action: ApiTokenAction::ReadFleet,
        repository: Some(&scenario.repository),
        now_ms: scenario.now_ms.saturating_add(3_000),
        revocation_snapshot: None,
    }) {
        Ok(_) => return Err(String::from("expected revoked token to fail verification")),
        Err(diag) => diag.code,
    };

    let trusted = [AuthorAssociation::Owner, AuthorAssociation::Member];
    let member_trusted = evaluate_pr_trust(AuthorAssociation::Member, &trusted);
    let first_time_trusted = evaluate_pr_trust(AuthorAssociation::FirstTimeContributor, &trusted);

    let pending = create_pr_approval(&CreatePrApprovalInput {
        repository: &scenario.repository,
        pull_request_number: scenario.pr_number,
        candidate_id: &scenario.candidate_id,
        revision: &scenario.revision,
        author: "external-author",
        association: AuthorAssociation::FirstTimeContributor,
        now_ms: scenario.now_ms,
    })
    .map_err(|err| format!("create_pr_approval failed: {}", err.message))?;

    let pr_approved = decide_pr_approval(
        &pending,
        &DecidePrApprovalInput {
            approver: "maintainer-bot",
            approver_role: TokenRole::RepoWriter,
            expected_candidate_id: &scenario.candidate_id,
            approve: true,
            reason: Some("verified safe"),
            now_ms: scenario.now_ms.saturating_add(500),
        },
    )
    .map_err(|err| format!("decide_pr_approval failed: {}", err.message))?;

    let stale_candidate_code = match decide_pr_approval(
        &pending,
        &DecidePrApprovalInput {
            approver: "maintainer-bot",
            approver_role: TokenRole::RepoWriter,
            expected_candidate_id: "stale-candidate-id",
            approve: true,
            reason: None,
            now_ms: scenario.now_ms.saturating_add(500),
        },
    ) {
        Ok(_) => return Err(String::from("expected stale candidate approval to fail")),
        Err(diag) => diag.code,
    };

    Ok(TokensOutcome {
        minted,
        verified_manage_claims,
        admin_forbidden_code,
        revoked,
        revoked_verify_code,
        member_trusted,
        first_time_trusted,
        pr_approved,
        stale_candidate_code,
    })
}

fn normalize_tokens(outcome: &TokensOutcome) -> Result<EngineNormalizedOutput, String> {
    let encoded = serde_json::to_vec(outcome)
        .map_err(|err| format!("tokens outcome encode failed: {err}"))?;
    let final_state = derive_id(
        b"kiln-sim.tokens.final.v1",
        &[
            &encoded,
            outcome.minted.token_id.as_bytes(),
            outcome.pr_approved.approval_id.as_bytes(),
        ],
    )?;
    let events = vec![
        build_event(
            b"fleet.tokens",
            b"mint_and_verify",
            &[
                outcome.minted.token_id.as_bytes(),
                outcome.verified_manage_claims.owner.as_bytes(),
                outcome.admin_forbidden_code.as_bytes(),
            ],
        )?,
        build_event(
            b"fleet.tokens",
            b"revoke",
            &[outcome.revoked_verify_code.as_bytes()],
        )?,
        build_event(
            b"fleet.pr_approval",
            b"trust_and_decide",
            &[
                &[
                    u8::from(outcome.member_trusted),
                    u8::from(outcome.first_time_trusted),
                ],
                outcome.pr_approved.approval_id.as_bytes(),
                outcome.stale_candidate_code.as_bytes(),
            ],
        )?,
    ];
    let mut value_bytes = Vec::with_capacity(64);
    value_bytes.extend_from_slice(final_state.as_bytes());
    value_bytes.extend_from_slice(&outcome.minted.expires_ms.to_le_bytes());
    value_bytes.extend_from_slice(&outcome.pr_approved.pull_request_number.to_le_bytes());
    value_bytes.push(u8::from(outcome.member_trusted));
    value_bytes.push(u8::from(outcome.first_time_trusted));
    let resource_detail = derive_id(
        b"kiln-sim.tokens.resource.v1",
        &[
            outcome.minted.digest_blake3.as_bytes(),
            outcome.pr_approved.approval_id.as_bytes(),
        ],
    )?;
    let set_metadata = vec![
        derive_id(
            b"kiln-sim.tokens.meta.v1",
            &[outcome.admin_forbidden_code.as_bytes()],
        )?,
        derive_id(
            b"kiln-sim.tokens.meta.v1",
            &[outcome.revoked_verify_code.as_bytes()],
        )?,
        derive_id(
            b"kiln-sim.tokens.meta.v1",
            &[outcome.stale_candidate_code.as_bytes()],
        )?,
    ];
    Ok(EngineNormalizedOutput {
        final_state,
        value_bytes,
        events,
        resource_detail,
        set_metadata,
    })
}

/// Pairwise differential parity check for `kiln_core::fleet::tokens`.
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_tokens_differential_parity(seed: u64) -> Result<PureEngineParityReport, String> {
    let scenario = tokens_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.tokens.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.tokens.init.v1",
        &[scenario.repository.as_bytes(), &seed.to_le_bytes()],
    )?;

    let left_raw = execute_tokens(&scenario)?;
    let shadow_scenario = json_roundtrip(&scenario, "tokens scenario")?;
    let right_raw = json_roundtrip(&execute_tokens(&shadow_scenario)?, "tokens outcome")?;

    let left = normalize_tokens(&left_raw)?;
    let right = normalize_tokens(&right_raw)?;
    let evaluated =
        evaluate_pure_engine_pair("tokens", seed, arguments, initial_state, &left, &right)?;
    finalize_engine_parity("tokens", seed, evaluated)
}

/// Negative parity check verifying synthetic divergence detection for `tokens`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_tokens_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = tokens_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.tokens.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.tokens.init.v1",
        &[scenario.repository.as_bytes(), &seed.to_le_bytes()],
    )?;
    let left = normalize_tokens(&execute_tokens(&scenario)?)?;
    let shadow_scenario = json_roundtrip(&scenario, "tokens scenario")?;
    let right = perturb_engine_output(
        "tokens",
        normalize_tokens(&execute_tokens(&shadow_scenario)?)?,
    )?;
    let evaluated =
        evaluate_pure_engine_pair("tokens", seed, arguments, initial_state, &left, &right)?;
    Ok(
        evaluated.comparison.verdict == ComparisonVerdict::Divergence
            && evaluated.comparison.mismatch.is_some(),
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct RemediationScenario {
    policy: RemediationPolicy,
    build_reports: Vec<RemediationFailureReport>,
    deploy_degraded_report: RemediationFailureReport,
    ineligible_branch_report: RemediationFailureReport,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct RemediationOutcome {
    build_fingerprint: String,
    decisions: Vec<RemediationDecision>,
    deploy_decision: RemediationDecision,
    ineligible_decision: RemediationDecision,
}

fn remediation_scenario(seed: u64) -> RemediationScenario {
    let base_ms = 2_000_000_u64.saturating_add(seed % 10_000);
    let policy = RemediationPolicy {
        enabled: true,
        max_attempts_per_fingerprint: 2,
        cooldown_ms: 60_000,
        auto_remediate_branches: vec![String::from("main")],
        escalate_on_deploy_degraded: true,
    };
    let mut build_reports = Vec::with_capacity(6);
    for step in 0_u64..6 {
        let reported_ms = base_ms.saturating_add(step.saturating_mul(25_000));
        build_reports.push(RemediationFailureReport {
            repository: String::from("OnixResearch/kiln"),
            branch: String::from("main"),
            revision: format!("rev-{seed:08x}-{step}"),
            candidate_id: format!("cand-{seed:08x}-{step}"),
            source: FailureSource::NixBuild {
                attr_path: String::from("packages.x86_64-linux.kiln-fleet"),
                drv_path: Some(String::from("/nix/store/demo-kiln-fleet.drv")),
            },
            error_summary: String::from("error[E0425]: cannot find value in scope"),
            log_tail: format!("build failure at step {step}"),
            eval_warnings: vec![String::from("evaluation warning: legacy attr")],
            reported_ms,
        });
    }
    let deploy_degraded_report = RemediationFailureReport {
        repository: String::from("OnixResearch/kiln"),
        branch: String::from("main"),
        revision: format!("rev-{seed:08x}-deploy"),
        candidate_id: format!("cand-{seed:08x}-deploy"),
        source: FailureSource::DeployGuardDegraded {
            host: String::from("aspen2"),
            failed_check: String::from("systemd kiln-fleet.service failed"),
        },
        error_summary: String::from("deploy guard degraded after switch"),
        log_tail: String::from("rolled back to previous generation"),
        eval_warnings: Vec::new(),
        reported_ms: base_ms.saturating_add(500_000),
    };
    let ineligible_branch_report = RemediationFailureReport {
        repository: String::from("OnixResearch/kiln"),
        branch: String::from("feature/experimental"),
        revision: format!("rev-{seed:08x}-feat"),
        candidate_id: format!("cand-{seed:08x}-feat"),
        source: FailureSource::NixEval,
        error_summary: String::from("error: attribute missing"),
        log_tail: String::from("nix eval exited 1"),
        eval_warnings: Vec::new(),
        reported_ms: base_ms.saturating_add(600_000),
    };
    RemediationScenario {
        policy,
        build_reports,
        deploy_degraded_report,
        ineligible_branch_report,
    }
}

fn execute_remediation(scenario: &RemediationScenario) -> Result<RemediationOutcome, String> {
    let mut history: Vec<RemediationAttemptRecord> = Vec::new();
    let mut decisions = Vec::with_capacity(scenario.build_reports.len());
    let mut build_fingerprint = String::new();

    for report in &scenario.build_reports {
        let now_ms = report.reported_ms;
        for record in &mut history {
            if record.active && now_ms.saturating_sub(record.started_ms) >= 40_000 {
                record.active = false;
            }
        }
        let fp = compute_failure_fingerprint(report)
            .map_err(|err| format!("compute_failure_fingerprint failed: {}", err.message))?;
        if build_fingerprint.is_empty() {
            build_fingerprint = fp.clone();
        }
        let decision = plan_remediation(&scenario.policy, report, &history, now_ms)
            .map_err(|err| format!("plan_remediation failed: {}", err.message))?;
        if let RemediationDecision::EnqueueRepairWork(ref plan) = decision {
            history.push(RemediationAttemptRecord {
                fingerprint: fp,
                candidate_id: plan.candidate_id.clone(),
                attempt_number: plan.attempt_number,
                started_ms: now_ms,
                active: true,
            });
        }
        decisions.push(decision);
    }

    let deploy_decision = plan_remediation(
        &scenario.policy,
        &scenario.deploy_degraded_report,
        &history,
        scenario.deploy_degraded_report.reported_ms,
    )
    .map_err(|err| format!("deploy plan_remediation failed: {}", err.message))?;

    let ineligible_decision = plan_remediation(
        &scenario.policy,
        &scenario.ineligible_branch_report,
        &history,
        scenario.ineligible_branch_report.reported_ms,
    )
    .map_err(|err| format!("ineligible plan_remediation failed: {}", err.message))?;

    Ok(RemediationOutcome {
        build_fingerprint,
        decisions,
        deploy_decision,
        ineligible_decision,
    })
}

fn normalize_remediation(outcome: &RemediationOutcome) -> Result<EngineNormalizedOutput, String> {
    let encoded = serde_json::to_vec(outcome)
        .map_err(|err| format!("remediation outcome encode failed: {err}"))?;
    let final_state = derive_id(
        b"kiln-sim.remediation.final.v1",
        &[&encoded, outcome.build_fingerprint.as_bytes()],
    )?;
    let deploy_bytes = serde_json::to_vec(&outcome.deploy_decision)
        .map_err(|err| format!("deploy decision encode failed: {err}"))?;
    let ineligible_bytes = serde_json::to_vec(&outcome.ineligible_decision)
        .map_err(|err| format!("ineligible decision encode failed: {err}"))?;
    let events = vec![
        build_event(
            b"fleet.remediation",
            b"build_sequence",
            &[
                outcome.build_fingerprint.as_bytes(),
                &(outcome.decisions.len() as u64).to_le_bytes(),
            ],
        )?,
        build_event(b"fleet.remediation", b"deploy_degraded", &[&deploy_bytes])?,
        build_event(b"fleet.remediation", b"branch_filter", &[&ineligible_bytes])?,
    ];
    let mut value_bytes = Vec::with_capacity(48);
    value_bytes.extend_from_slice(final_state.as_bytes());
    value_bytes.extend_from_slice(&(outcome.decisions.len() as u64).to_le_bytes());
    let resource_detail = derive_id(
        b"kiln-sim.remediation.resource.v1",
        &[
            outcome.build_fingerprint.as_bytes(),
            &(outcome.decisions.len() as u64).to_le_bytes(),
        ],
    )?;
    let set_metadata = vec![derive_id(
        b"kiln-sim.remediation.meta.v1",
        &[outcome.build_fingerprint.as_bytes()],
    )?];
    Ok(EngineNormalizedOutput {
        final_state,
        value_bytes,
        events,
        resource_detail,
        set_metadata,
    })
}

/// Pairwise differential parity check for `kiln_core::fleet::remediation`.
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_remediation_differential_parity(seed: u64) -> Result<PureEngineParityReport, String> {
    let scenario = remediation_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.remediation.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(b"kiln-sim.remediation.init.v1", &[&seed.to_le_bytes()])?;

    let left_raw = execute_remediation(&scenario)?;
    let shadow_scenario = json_roundtrip(&scenario, "remediation scenario")?;
    let right_raw = json_roundtrip(
        &execute_remediation(&shadow_scenario)?,
        "remediation outcome",
    )?;

    let left = normalize_remediation(&left_raw)?;
    let right = normalize_remediation(&right_raw)?;
    let evaluated =
        evaluate_pure_engine_pair("remediation", seed, arguments, initial_state, &left, &right)?;
    finalize_engine_parity("remediation", seed, evaluated)
}

/// Negative parity check verifying synthetic divergence detection for `remediation`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_remediation_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = remediation_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.remediation.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(b"kiln-sim.remediation.init.v1", &[&seed.to_le_bytes()])?;
    let left = normalize_remediation(&execute_remediation(&scenario)?)?;
    let shadow_scenario = json_roundtrip(&scenario, "remediation scenario")?;
    let right = perturb_engine_output(
        "remediation",
        normalize_remediation(&execute_remediation(&shadow_scenario)?)?,
    )?;
    let evaluated =
        evaluate_pure_engine_pair("remediation", seed, arguments, initial_state, &left, &right)?;
    Ok(
        evaluated.comparison.verdict == ComparisonVerdict::Divergence
            && evaluated.comparison.mismatch.is_some(),
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct NixCiScenario {
    policy: CiRepoPolicy,
    observed_derivations: Vec<ObservedDerivation>,
    cached_hits: Vec<CachedBuildHit>,
    push_ctx: EffectTriggerContext,
    pr_ctx: EffectTriggerContext,
    observed_drvs: BTreeMap<String, String>,
    last_succeeded_drvs: BTreeMap<String, String>,
    gc_branch: String,
    gc_new_outputs: Vec<(String, String)>,
    gc_existing_symlinks: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct NixCiOutcome {
    reuse_plan: Vec<BuildReuseDisposition>,
    push_effects_plan: Vec<EffectStepDisposition>,
    pr_effects_plan: Vec<EffectStepDisposition>,
    gc_root_plan: GcRootPlan,
}

fn nix_ci_scenario(seed: u64) -> NixCiScenario {
    let drv_cached = format!("drv-cached-{seed:016x}");
    let drv_new = format!("drv-new-{seed:016x}");
    let policy = CiRepoPolicy {
        schema_version: CI_POLICY_SCHEMA_VERSION,
        repository: String::from("OnixResearch/kiln"),
        default_branch: String::from("main"),
        attribute: String::from("packages.x86_64-linux.kiln-fleet"),
        flake_dir: String::from("."),
        lock_file: String::from("flake.lock"),
        build_branches: vec![String::from("main"), String::from("release/*")],
        effects_branches: vec![String::from("main")],
        effects_on_pull_requests: false,
        trusted_associations: vec![String::from("owner"), String::from("member")],
        id_token_audiences: vec![String::from("kiln-deploy")],
        effects: vec![
            EffectSpec {
                name: String::from("build-image"),
                attr_path: String::from("packages.x86_64-linux.kiln-fleet"),
                triggers: vec![EffectTrigger::OnPush],
                depends_on: Vec::new(),
                lock_name: None,
                timeout_secs: 600,
                skip_if_unchanged: true,
                on_failure: EffectFailureAction::SelfHeal,
            },
            EffectSpec {
                name: String::from("deploy-staging"),
                attr_path: String::from("effects.x86_64-linux.deploy-staging"),
                triggers: vec![EffectTrigger::OnPush],
                depends_on: vec![String::from("build-image")],
                lock_name: Some(String::from("deploy/staging")),
                timeout_secs: 900,
                skip_if_unchanged: true,
                on_failure: EffectFailureAction::Escalate,
            },
        ],
    };

    let observed_derivations = vec![
        ObservedDerivation {
            attr_path: String::from("packages.x86_64-linux.kiln-fleet"),
            drv_hash: drv_cached.clone(),
            output_paths: vec![String::from("/nix/store/aaa-kiln-fleet")],
        },
        ObservedDerivation {
            attr_path: String::from("effects.x86_64-linux.deploy-staging"),
            drv_hash: drv_new.clone(),
            output_paths: vec![String::from("/nix/store/bbb-deploy-staging")],
        },
    ];
    let cached_hits = vec![CachedBuildHit {
        drv_hash: drv_cached.clone(),
        output_paths: vec![String::from("/nix/store/aaa-kiln-fleet")],
        built_at_ms: 1_764_000_000_000_u64.saturating_add(seed % 1_000),
    }];

    let push_ctx = EffectTriggerContext {
        branch: String::from("refs/heads/main"),
        is_pull_request: false,
        is_tag: false,
        scheduled_cron: None,
    };
    let pr_ctx = EffectTriggerContext {
        branch: String::from("refs/heads/main"),
        is_pull_request: true,
        is_tag: false,
        scheduled_cron: None,
    };

    let mut observed_drvs = BTreeMap::new();
    observed_drvs.insert(
        String::from("packages.x86_64-linux.kiln-fleet"),
        drv_cached.clone(),
    );
    observed_drvs.insert(String::from("effects.x86_64-linux.deploy-staging"), drv_new);

    let mut last_succeeded_drvs = BTreeMap::new();
    last_succeeded_drvs.insert(String::from("build-image"), drv_cached);

    NixCiScenario {
        policy,
        observed_derivations,
        cached_hits,
        push_ctx,
        pr_ctx,
        observed_drvs,
        last_succeeded_drvs,
        gc_branch: String::from("feature/nix-ci"),
        gc_new_outputs: vec![(
            String::from("packages.x86_64-linux.kiln-fleet"),
            format!("/nix/store/{seed:016x}-kiln-fleet"),
        )],
        gc_existing_symlinks: vec![
            String::from("feature-nix-ci--packages.x86_64-linux.kiln-fleet"),
            String::from("feature-nix-ci--stale-attr"),
            String::from("main--packages.x86_64-linux.kiln-fleet"),
        ],
    }
}

fn execute_nix_ci(scenario: &NixCiScenario) -> Result<NixCiOutcome, String> {
    validate_ci_policy(&scenario.policy)
        .map_err(|err| format!("validate_ci_policy failed: {}", err.message))?;
    let reuse_plan = plan_build_reuse(&scenario.observed_derivations, &scenario.cached_hits);
    let push_effects_plan = plan_effects_dag(
        &scenario.policy,
        &scenario.push_ctx,
        &scenario.observed_drvs,
        &scenario.last_succeeded_drvs,
    )
    .map_err(|err| format!("push plan_effects_dag failed: {}", err.message))?;
    let pr_effects_plan = plan_effects_dag(
        &scenario.policy,
        &scenario.pr_ctx,
        &scenario.observed_drvs,
        &scenario.last_succeeded_drvs,
    )
    .map_err(|err| format!("pr plan_effects_dag failed: {}", err.message))?;
    let gc_root_plan = plan_latest_branch_gc_roots(
        &scenario.gc_branch,
        &scenario.gc_new_outputs,
        &scenario.gc_existing_symlinks,
    )
    .map_err(|err| format!("plan_latest_branch_gc_roots failed: {}", err.message))?;

    Ok(NixCiOutcome {
        reuse_plan,
        push_effects_plan,
        pr_effects_plan,
        gc_root_plan,
    })
}

fn normalize_nix_ci(outcome: &NixCiOutcome) -> Result<EngineNormalizedOutput, String> {
    let encoded = serde_json::to_vec(outcome)
        .map_err(|err| format!("nix_ci outcome encode failed: {err}"))?;
    let final_state = derive_id(
        b"kiln-sim.nix-ci.final.v1",
        &[&encoded, outcome.gc_root_plan.branch_slug.as_bytes()],
    )?;
    let reuse_bytes = serde_json::to_vec(&outcome.reuse_plan)
        .map_err(|err| format!("reuse_plan encode failed: {err}"))?;
    let push_bytes = serde_json::to_vec(&outcome.push_effects_plan)
        .map_err(|err| format!("push_effects_plan encode failed: {err}"))?;
    let pr_bytes = serde_json::to_vec(&outcome.pr_effects_plan)
        .map_err(|err| format!("pr_effects_plan encode failed: {err}"))?;
    let gc_bytes = serde_json::to_vec(&outcome.gc_root_plan)
        .map_err(|err| format!("gc_root_plan encode failed: {err}"))?;

    let events = vec![
        build_event(b"nix_ci.reuse", b"plan", &[&reuse_bytes])?,
        build_event(b"nix_ci.effects", b"push_dag", &[&push_bytes])?,
        build_event(b"nix_ci.effects", b"pr_gate", &[&pr_bytes])?,
        build_event(b"nix_ci.gc_roots", b"branch_plan", &[&gc_bytes])?,
    ];
    let mut value_bytes = Vec::with_capacity(64);
    value_bytes.extend_from_slice(final_state.as_bytes());
    value_bytes.extend_from_slice(&(outcome.reuse_plan.len() as u64).to_le_bytes());
    value_bytes.extend_from_slice(&(outcome.push_effects_plan.len() as u64).to_le_bytes());
    value_bytes
        .extend_from_slice(&(outcome.gc_root_plan.prune_symlinks.len() as u64).to_le_bytes());

    let resource_detail = derive_id(
        b"kiln-sim.nix-ci.resource.v1",
        &[
            outcome.gc_root_plan.branch_slug.as_bytes(),
            &(outcome.push_effects_plan.len() as u64).to_le_bytes(),
        ],
    )?;
    let set_metadata = vec![derive_id(
        b"kiln-sim.nix-ci.meta.v1",
        &[outcome.gc_root_plan.branch_slug.as_bytes()],
    )?];
    Ok(EngineNormalizedOutput {
        final_state,
        value_bytes,
        events,
        resource_detail,
        set_metadata,
    })
}

/// Pairwise differential parity check for `kiln_core::nix_ci`.
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_nix_ci_differential_parity(seed: u64) -> Result<PureEngineParityReport, String> {
    let scenario = nix_ci_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.nix-ci.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.nix-ci.init.v1",
        &[scenario.policy.repository.as_bytes(), &seed.to_le_bytes()],
    )?;

    let left_raw = execute_nix_ci(&scenario)?;
    let shadow_scenario = json_roundtrip(&scenario, "nix_ci scenario")?;
    let right_raw = json_roundtrip(&execute_nix_ci(&shadow_scenario)?, "nix_ci outcome")?;

    let left = normalize_nix_ci(&left_raw)?;
    let right = normalize_nix_ci(&right_raw)?;
    let evaluated =
        evaluate_pure_engine_pair("nix_ci", seed, arguments, initial_state, &left, &right)?;
    finalize_engine_parity("nix_ci", seed, evaluated)
}

/// Negative parity check verifying synthetic divergence detection for `nix_ci`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_nix_ci_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = nix_ci_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.nix-ci.args.v1", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.nix-ci.init.v1",
        &[scenario.policy.repository.as_bytes(), &seed.to_le_bytes()],
    )?;
    let left = normalize_nix_ci(&execute_nix_ci(&scenario)?)?;
    let shadow_scenario = json_roundtrip(&scenario, "nix_ci scenario")?;
    let right = perturb_engine_output(
        "nix_ci",
        normalize_nix_ci(&execute_nix_ci(&shadow_scenario)?)?,
    )?;
    let evaluated =
        evaluate_pure_engine_pair("nix_ci", seed, arguments, initial_state, &left, &right)?;
    Ok(
        evaluated.comparison.verdict == ComparisonVerdict::Divergence
            && evaluated.comparison.mismatch.is_some(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SEEDS: [u64; 3] = [0x5EED_0001, 42, 0xCAFE_BABE_1234];

    #[test]
    fn workload_identity_differential_parity_and_synthetic_divergence() -> Result<(), String> {
        for seed in TEST_SEEDS {
            let report = run_workload_identity_differential_parity(seed)?;
            assert_eq!(report.engine, "workload_identity");
            assert_eq!(report.comparison.verdict, ComparisonVerdict::Agreement);
            assert!(report.comparison.mismatch.is_none());
            assert_eq!(report.left_final_state, report.right_final_state);
            assert!(
                detect_workload_identity_synthetic_divergence(seed)?,
                "expected synthetic divergence detection for workload_identity seed {seed}"
            );
        }
        Ok(())
    }

    #[test]
    fn tokens_differential_parity_and_synthetic_divergence() -> Result<(), String> {
        for seed in TEST_SEEDS {
            let report = run_tokens_differential_parity(seed)?;
            assert_eq!(report.engine, "tokens");
            assert_eq!(report.comparison.verdict, ComparisonVerdict::Agreement);
            assert!(report.comparison.mismatch.is_none());
            assert_eq!(report.left_final_state, report.right_final_state);
            assert!(
                detect_tokens_synthetic_divergence(seed)?,
                "expected synthetic divergence detection for tokens seed {seed}"
            );
        }
        Ok(())
    }

    #[test]
    fn remediation_differential_parity_and_synthetic_divergence() -> Result<(), String> {
        for seed in TEST_SEEDS {
            let report = run_remediation_differential_parity(seed)?;
            assert_eq!(report.engine, "remediation");
            assert_eq!(report.comparison.verdict, ComparisonVerdict::Agreement);
            assert!(report.comparison.mismatch.is_none());
            assert_eq!(report.left_final_state, report.right_final_state);
            assert!(
                detect_remediation_synthetic_divergence(seed)?,
                "expected synthetic divergence detection for remediation seed {seed}"
            );
        }
        Ok(())
    }

    #[test]
    fn nix_ci_differential_parity_and_synthetic_divergence() -> Result<(), String> {
        for seed in TEST_SEEDS {
            let report = run_nix_ci_differential_parity(seed)?;
            assert_eq!(report.engine, "nix_ci");
            assert_eq!(report.comparison.verdict, ComparisonVerdict::Agreement);
            assert!(report.comparison.mismatch.is_none());
            assert_eq!(report.left_final_state, report.right_final_state);
            assert!(
                detect_nix_ci_synthetic_divergence(seed)?,
                "expected synthetic divergence detection for nix_ci seed {seed}"
            );
        }
        Ok(())
    }
}
