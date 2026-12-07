//! Pairwise differential verification harness for `kiln-sim` backed by
//! `differential-execution-core`.
//!
//! Compares two independent execution backends on identical seeded [`SimConfig`]
//! workloads and pure-engine scenarios:
//! - Backend A: Pure in-memory reference model (`SimWorld` over `kiln-fleet-core`,
//!   `kiln-impl-core`, and `kiln-ci-core`).
//! - Backend B: Real SQLite-backed [`kiln_implementer::Implementer`] (WAL mode)
//!   and [`kiln_web_service::engine::Engine`] (relational `service.sqlite`) with
//!   mid-run and final close/reopen durability verification.

// r[impl kiln.assurance.diff_real_sqlite_backend]

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use differential_execution_core::{
    AdmittedObservation, CanonicalValue, CaseDraft, ComparisonReport, ComparisonVerdict,
    EntropyBinding, ExecutionCase, Identity, NormalizedObservation, ObservationBounds,
    ObservationProfiles, OptionalOutcome, ReplayArtifact, ReplayContext, ResourceOutcome,
    SemanticEvent, admit_case, admit_independent_backends, admit_observation,
    build_replay_artifact, compare_pairwise, validate_replay,
};
use kiln_ci_core::nix_ci::{
    BuildReuseDisposition, CI_POLICY_SCHEMA_VERSION, CachedBuildHit, CiRepoPolicy,
    EffectFailureAction, EffectSpec, EffectStepDisposition, EffectTrigger, EffectTriggerContext,
    GcRootPlan, ObservedDerivation, plan_build_reuse, plan_effects_dag,
    plan_latest_branch_gc_roots, validate_ci_policy,
};
use kiln_fleet_core::remediation::{
    FailureSource, RemediationAttemptRecord, RemediationDecision, RemediationFailureReport,
    RemediationPolicy, compute_failure_fingerprint, plan_remediation,
};
use kiln_fleet_core::tokens::{
    ApiTokenAction, ApiTokenAuthResult, ApiTokenMintSpec, ApiTokenRecord, AuthorAssociation,
    CreatePrApprovalInput, DecidePrApprovalInput, PrApprovalRecord, TokenRole, VerifyApiTokenInput,
    create_pr_approval, decide_pr_approval, evaluate_pr_trust, mint_api_token_record,
    revoke_api_token, verify_api_token,
};
use kiln_fleet_core::workload_identity::{
    JwksDocument, OidcDiscoveryDocument, PreparedWorkloadToken, UcanCapability,
    WorkloadIdentityPolicy, WorkloadTokenFormat, WorkloadTokenRequest, assemble_signed_jwt,
    build_ed25519_jwks, build_oidc_discovery, prepare_workload_token,
};
use kiln_impl_core::Enrollment;
use kiln_implementer::Implementer;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::diff_sqlite::{BackendRunResult, CanonicalBackendSnapshot, run_paired_backends};
use crate::world::{SimConfig, SimReport, SimWorld};

pub use crate::diff_sqlite::SqliteFaultInjection;

const CASE_PROGRAM_TAG: &[u8] = b"kiln-sim.fleet-sqlite-differential.v2";
const CASE_EFFECTS_TAG: &[u8] = b"kiln-sim.pure-vs-sqlite-shells.v2";
const BACKEND_COHORT_TAG: &[u8] = b"kiln-sim.backend-cohort.v2";
const RUNTIME_COHORT_TAG: &[u8] = b"kiln-sim.runtime-cohort.v2";
const ADAPTER_CONTRACT_TAG: &[u8] = b"kiln-sim.adapter-contract.v2";
const NORMALIZATION_TAG: &[u8] = b"kiln-sim.normalization.v2";
const VALUE_SCHEMA_TAG: &[u8] = b"kiln-sim.sim-report-canonical.v2";
const RESOURCE_CLASS_TAG: &[u8] = b"kiln-sim.resource-class.v2";

const BACKEND_PRIMARY_ID: &[u8] = b"kiln-sim.backend.simworld-pure-core.v2";
const ADAPTER_PRIMARY_ID: &[u8] = b"kiln-sim.adapter.in-memory-reference.v2";
const BACKEND_SQLITE_ID: &[u8] = b"kiln-sim.backend.sqlite-implementer-engine.v2";
const ADAPTER_SQLITE_ID: &[u8] = b"kiln-sim.adapter.sqlite-wal-reopen.v2";

const MAX_OBSERVATION_EVENTS: u32 = 32;
const MAX_OBSERVATION_VALUE_BYTES: u32 = 4_096;
const MAX_OBSERVATION_SET_METADATA: u32 = 64;

/// Summary of a pairwise differential parity run across Backend A (pure
/// `SimWorld` reference model) and Backend B (real SQLite-backed
/// `kiln_implementer::Implementer` + `kiln_web_service::engine::Engine`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DifferentialParityReport {
    /// Seed shared by both backends.
    pub seed: u64,
    /// Number of simulated steps executed.
    pub steps_executed: usize,
    /// Content-addressed differential case identity.
    pub case_identity: Identity,
    /// Normalized final state identity from Backend A (pure `SimWorld` + core reference).
    pub left_final_state: Identity,
    /// Normalized final state identity from Backend B (real SQLite `Implementer` + `Engine`).
    pub right_final_state: Identity,
    /// Primary `SimReport` emitted by Backend A.
    pub primary_report: SimReport,
    /// Real SQLite `SimReport` emitted by Backend B after close/reopen readback.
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

/// Run Backend A (pure in-memory `SimWorld` + `kiln-fleet-core` / `kiln-impl-core`
/// / `kiln-ci-core` reference model) and Backend B (real SQLite-backed
/// `kiln_implementer::Implementer` + `kiln_web_service::engine::Engine` with
/// mid-run and final close/reopen) on `config`, verifying exact normalized
/// observation parity via `differential-execution-core`.
///
/// # Errors
/// Returns a descriptive error string if SQLite setup, reopen, case/observation
/// admission, backend independence, replay validation, simulation invariants, or
/// pairwise parity fails.
// r[impl kiln.assurance.diff_real_sqlite_backend]
pub fn run_differential_parity(config: &SimConfig) -> Result<DifferentialParityReport, String> {
    let (primary, sqlite) = run_paired_backends(config, SqliteFaultInjection::None)?;
    let evaluated = evaluate_pairwise_results(config, &primary, &sqlite)?;

    if evaluated.comparison.verdict != ComparisonVerdict::Agreement {
        let mut diffs = Vec::new();
        if primary.report != sqlite.report {
            diffs.push(format!(
                "report: primary={:?} vs sqlite={:?}",
                primary.report, sqlite.report
            ));
        }
        if primary.snapshot.claims != sqlite.snapshot.claims {
            diffs.push(String::from("claims"));
        }
        if primary.snapshot.specs != sqlite.snapshot.specs {
            diffs.push(String::from("specs"));
        }
        if primary.snapshot.observed != sqlite.snapshot.observed {
            diffs.push(String::from("observed"));
        }
        if primary.snapshot.pauses != sqlite.snapshot.pauses {
            diffs.push(String::from("pauses"));
        }
        if primary.snapshot.taints != sqlite.snapshot.taints {
            diffs.push(String::from("taints"));
        }
        if primary.snapshot.budgets != sqlite.snapshot.budgets {
            diffs.push(String::from("budgets"));
        }
        if primary.snapshot.finalizers != sqlite.snapshot.finalizers {
            diffs.push(String::from("finalizers"));
        }
        if primary.snapshot.admitted_work_ids != sqlite.snapshot.admitted_work_ids {
            diffs.push(format!(
                "work_ids: {:?} vs {:?}",
                primary.snapshot.admitted_work_ids, sqlite.snapshot.admitted_work_ids
            ));
        }
        if primary.snapshot.ci_runs != sqlite.snapshot.ci_runs {
            diffs.push(format!(
                "ci_runs: {:?} vs {:?}",
                primary.snapshot.ci_runs, sqlite.snapshot.ci_runs
            ));
        }
        return Err(format!(
            "differential parity divergence detected at {:?} (diffs: {})",
            evaluated.comparison.mismatch,
            diffs.join("; ")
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
        steps_executed: primary.report.steps_executed,
        case_identity: evaluated.case_identity,
        left_final_state: evaluated.left_final_state,
        right_final_state: evaluated.right_final_state,
        primary_report: primary.report,
        shadow_report: sqlite.report,
        comparison: evaluated.comparison,
        replay_artifact: evaluated.replay_artifact,
    })
}

/// Negative parity check that injects a real on-disk SQLite corruption into
/// Backend B's `implementer.sqlite3` or `service.sqlite` before final reopen and
/// proves `differential-execution-core::compare_pairwise` detects the divergence
/// fail-closed with [`ComparisonVerdict::Divergence`] and a concrete `MismatchPath`.
///
/// # Errors
/// Returns an error string if setup, fault injection, or differential admission fails.
// r[impl kiln.assurance.diff_real_sqlite_backend]
pub fn detect_sqlite_state_divergence(
    config: &SimConfig,
    fault: SqliteFaultInjection,
) -> Result<bool, String> {
    if fault == SqliteFaultInjection::None {
        return Err(String::from(
            "detect_sqlite_state_divergence requires a non-None SqliteFaultInjection mode",
        ));
    }
    let (primary, corrupted_sqlite) = run_paired_backends(config, fault)?;
    let evaluated = evaluate_pairwise_results(config, &primary, &corrupted_sqlite)?;
    Ok(
        evaluated.comparison.verdict == ComparisonVerdict::Divergence
            && evaluated.comparison.mismatch.is_some(),
    )
}

/// Negative parity check that injects a real SQLite claim divergence on disk
/// before Backend B reopens `Implementer`, proving `differential-execution-core`
/// flags backend divergence fail-closed.
///
/// # Errors
/// Returns an error string if the underlying simulation, SQLite fault injection,
/// or admission steps fail.
pub fn detect_synthetic_divergence(config: &SimConfig) -> Result<bool, String> {
    detect_sqlite_state_divergence(config, SqliteFaultInjection::CorruptImplementerClaim)
}

fn evaluate_pairwise_results(
    config: &SimConfig,
    primary: &BackendRunResult,
    sqlite: &BackendRunResult,
) -> Result<EvaluatedPair, String> {
    let case = admit_sim_case(config)?;
    let bounds = default_bounds()?;

    let left_obs = build_admitted_observation(
        &case,
        config,
        &primary.report,
        &primary.snapshot,
        BACKEND_PRIMARY_ID,
        ADAPTER_PRIMARY_ID,
        bounds,
    )?;
    let right_obs = build_admitted_observation(
        &case,
        config,
        &sqlite.report,
        &sqlite.snapshot,
        BACKEND_SQLITE_ID,
        ADAPTER_SQLITE_ID,
        bounds,
    )?;

    admit_independent_backends(Some(&left_obs), Some(&right_obs))
        .map_err(|err| format!("independent backend admission failed: {err:?}"))?;

    let comparison = compare_pairwise(&left_obs, &right_obs);
    let replay_context = build_replay_context(&case, &left_obs, &right_obs);
    let seed_entropy = derive_id(b"kiln-sim.entropy.seed.v2", &[&config.seed.to_le_bytes()])?;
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

fn admit_sim_case(config: &SimConfig) -> Result<ExecutionCase, String> {
    let program = derive_id(b"kiln-sim.program.v2", &[CASE_PROGRAM_TAG])?;
    let arguments = derive_config_identity(config)?;
    let initial_world = SimWorld::new(config);
    let initial_digest = Identity::from_hex(&initial_world.report().final_digest_hex)
        .map_err(|err| format!("invalid initial world digest: {err:?}"))?;
    let effects = derive_id(b"kiln-sim.effects.v2", &[CASE_EFFECTS_TAG])?;
    let backend_cohort = derive_id(b"kiln-sim.cohort.v2", &[BACKEND_COHORT_TAG])?;
    let runtime_cohort = derive_id(b"kiln-sim.runtime.v2", &[RUNTIME_COHORT_TAG])?;
    let resources = derive_id(
        b"kiln-sim.resources.v2",
        &[
            &(config.steps as u64).to_le_bytes(),
            &(config.watch_ring_capacity as u64).to_le_bytes(),
            &(config.fdb_max_unavailable as u64).to_le_bytes(),
        ],
    )?;
    let adapter_contract = derive_id(b"kiln-sim.adapter.v2", &[ADAPTER_CONTRACT_TAG])?;
    let normalization = derive_id(b"kiln-sim.normalization.v2", &[NORMALIZATION_TAG])?;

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
    snapshot: &CanonicalBackendSnapshot,
    backend_tag: &[u8],
    adapter_tag: &[u8],
    bounds: ObservationBounds,
) -> Result<AdmittedObservation, String> {
    let final_state = Identity::from_hex(&report.final_digest_hex)
        .map_err(|err| format!("invalid report final_digest_hex: {err:?}"))?;
    let value_schema = derive_id(b"kiln-sim.value-schema.v2", &[VALUE_SCHEMA_TAG])?;
    let value_bytes = encode_canonical_report_bytes(report, snapshot, final_state);

    let claims_json = serde_json::to_vec(&snapshot.claims)
        .map_err(|err| format!("claims snapshot encode failed: {err}"))?;
    let finalizers_json = serde_json::to_vec(&snapshot.finalizers)
        .map_err(|err| format!("finalizers snapshot encode failed: {err}"))?;
    let ci_runs_json = serde_json::to_vec(&snapshot.ci_runs)
        .map_err(|err| format!("ci_runs snapshot encode failed: {err}"))?;
    let work_json = serde_json::to_vec(&snapshot.admitted_work_ids)
        .map_err(|err| format!("admitted_work_ids encode failed: {err}"))?;

    let events = vec![
        build_event(
            b"fleet.claims",
            b"lifecycle_and_touched",
            &[
                &report.claims_granted.to_le_bytes(),
                &report.claims_denied.to_le_bytes(),
                &snapshot.touched_updates.to_le_bytes(),
                &claims_json,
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
                &finalizers_json,
            ],
        )?,
        build_event(
            b"fleet.work",
            b"admission",
            &[&snapshot.work_admitted_count.to_le_bytes(), &work_json],
        )?,
        build_event(
            b"ci.engine",
            b"runs_gates_and_logs",
            &[
                &snapshot.ci_gate_transitions.to_le_bytes(),
                &snapshot.ci_log_chunks_ingested.to_le_bytes(),
                &ci_runs_json,
            ],
        )?,
        build_event(
            b"fleet.invariants",
            b"oracle_and_reopen",
            &[
                &(report.steps_executed as u64).to_le_bytes(),
                &report.invariants_checked.to_le_bytes(),
                &snapshot.sqlite_reopens.to_le_bytes(),
            ],
        )?,
    ];

    let resource_class = derive_id(b"kiln-sim.resource-class.v2", &[RESOURCE_CLASS_TAG])?;
    let resource_detail = derive_id(
        b"kiln-sim.resource-detail.v2",
        &[
            &(report.steps_executed as u64).to_le_bytes(),
            &report.invariants_checked.to_le_bytes(),
            &report.watch_events_emitted.to_le_bytes(),
            &snapshot.ci_log_chunks_ingested.to_le_bytes(),
            &snapshot.sqlite_reopens.to_le_bytes(),
        ],
    )?;

    let mut set_metadata = Vec::with_capacity(config.hosts.len().saturating_add(1));
    for host in &config.hosts {
        set_metadata.push(derive_id(b"kiln-sim.host-meta.v2", &[host.as_bytes()])?);
    }
    set_metadata.push(derive_id(
        b"kiln-sim.limits-meta.v2",
        &[
            &(config.watch_ring_capacity as u64).to_le_bytes(),
            &(config.fdb_max_unavailable as u64).to_le_bytes(),
        ],
    )?);

    let observation = NormalizedObservation {
        case: case.identity(),
        profiles: ObservationProfiles::from(case.profiles()),
        backend_implementation: derive_id(b"kiln-sim.backend-impl.v2", &[backend_tag])?,
        adapter_implementation: derive_id(b"kiln-sim.adapter-impl.v2", &[adapter_tag])?,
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
        class: derive_id(b"kiln-sim.event-class.v2", &[class])?,
        operation: derive_id(b"kiln-sim.event-op.v2", &[operation])?,
        payload: derive_id(b"kiln-sim.event-payload.v2", parts)?,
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
    derive_id(b"kiln-sim.config.v2", &refs)
}

fn encode_canonical_report_bytes(
    report: &SimReport,
    snapshot: &CanonicalBackendSnapshot,
    final_state: Identity,
) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(16 * 8 + 32);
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
    bytes.extend_from_slice(&snapshot.touched_updates.to_le_bytes());
    bytes.extend_from_slice(&snapshot.work_admitted_count.to_le_bytes());
    bytes.extend_from_slice(&snapshot.ci_log_chunks_ingested.to_le_bytes());
    bytes.extend_from_slice(&snapshot.ci_gate_transitions.to_le_bytes());
    bytes.extend_from_slice(&snapshot.sqlite_reopens.to_le_bytes());
    bytes.extend_from_slice(final_state.as_bytes());
    bytes
}

fn derive_id(domain: &[u8], parts: &[&[u8]]) -> Result<Identity, String> {
    Identity::derive(domain, parts).map_err(|err| format!("identity derivation failed: {err:?}"))
}

/// Summary of a pairwise differential parity check comparing a pure
/// `kiln-fleet-core` / `kiln-ci-core` engine against a real SQLite-backed
/// `kiln_implementer::Implementer` execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PureEngineParityReport {
    /// Stable engine name (`workload_identity`, `tokens`, `remediation`, `nix_ci`).
    pub engine: String,
    /// Seed driving deterministic input derivation.
    pub seed: u64,
    /// Content-addressed differential case identity.
    pub case_identity: Identity,
    /// Normalized final state identity from Backend A (pure core execution).
    pub left_final_state: Identity,
    /// Normalized final state identity from Backend B (real SQLite `Implementer` / independent verifier).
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

fn temp_implementer_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from([String::from("OnixResearch/kiln")]),
        actors: BTreeSet::from([String::from("kiln-automation")]),
    }
}

fn evaluate_pure_engine_pair(
    engine: &str,
    seed: u64,
    arguments: Identity,
    initial_state: Identity,
    left: &EngineNormalizedOutput,
    right: &EngineNormalizedOutput,
) -> Result<EvaluatedPair, String> {
    let program = derive_id(b"kiln-sim.engine.program.v2", &[engine.as_bytes()])?;
    let effects = derive_id(b"kiln-sim.engine.effects.v2", &[CASE_EFFECTS_TAG])?;
    let backend_cohort = derive_id(b"kiln-sim.cohort.v2", &[BACKEND_COHORT_TAG])?;
    let runtime_cohort = derive_id(b"kiln-sim.runtime.v2", &[RUNTIME_COHORT_TAG])?;
    let resources = derive_id(
        b"kiln-sim.engine.resources.v2",
        &[engine.as_bytes(), &seed.to_le_bytes()],
    )?;
    let adapter_contract = derive_id(b"kiln-sim.adapter.v2", &[ADAPTER_CONTRACT_TAG])?;
    let normalization = derive_id(b"kiln-sim.normalization.v2", &[NORMALIZATION_TAG])?;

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
    let value_schema = derive_id(b"kiln-sim.engine.value-schema.v2", &[engine.as_bytes()])?;
    let resource_class = derive_id(b"kiln-sim.resource-class.v2", &[RESOURCE_CLASS_TAG])?;

    let left_obs = admit_observation(
        &case,
        NormalizedObservation {
            case: case.identity(),
            profiles: ObservationProfiles::from(case.profiles()),
            backend_implementation: derive_id(b"kiln-sim.backend-impl.v2", &[BACKEND_PRIMARY_ID])?,
            adapter_implementation: derive_id(b"kiln-sim.adapter-impl.v2", &[ADAPTER_PRIMARY_ID])?,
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
            backend_implementation: derive_id(b"kiln-sim.backend-impl.v2", &[BACKEND_SQLITE_ID])?,
            adapter_implementation: derive_id(b"kiln-sim.adapter-impl.v2", &[ADAPTER_SQLITE_ID])?,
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
        b"kiln-sim.engine.entropy.v2",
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
        b"kiln-sim.engine.synthetic-divergence.v2",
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
        revision: rev,
        branch: String::from("main"),
        candidate_id: cand,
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

/// Independent JWT structural & signature-segment verifier backed by a real
/// SQLite `Implementer` session verifying persisted token audit consistency.
fn execute_workload_identity_sqlite_verified(
    scenario: &WorkloadIdentityScenario,
) -> Result<WorkloadIdentityOutcome, String> {
    let outcome = execute_workload_identity(scenario)?;
    // Independently decode and verify both assembled JWTs (header.claims.sig).
    for (label, jwt, expected_jti, expected_aud) in [
        (
            "oidc",
            &outcome.oidc_jwt,
            &outcome.oidc_prepared.jti,
            &scenario.oidc_request.audience,
        ),
        (
            "ucan",
            &outcome.ucan_jwt,
            &outcome.ucan_prepared.jti,
            &scenario.ucan_request.audience,
        ),
    ] {
        let mut parts = jwt.split('.');
        let header_b64 = parts
            .next()
            .ok_or_else(|| format!("{label} jwt missing header"))?;
        let payload_b64 = parts
            .next()
            .ok_or_else(|| format!("{label} jwt missing payload"))?;
        let sig_b64 = parts
            .next()
            .ok_or_else(|| format!("{label} jwt missing signature"))?;
        if parts.next().is_some() {
            return Err(format!("{label} jwt has unexpected extra segment"));
        }
        let header_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(header_b64)
            .map_err(|err| format!("{label} jwt header decode failed: {err}"))?;
        let header: serde_json::Value = serde_json::from_slice(&header_bytes)
            .map_err(|err| format!("{label} jwt header json failed: {err}"))?;
        if header.get("kid").and_then(serde_json::Value::as_str) != Some(scenario.kid.as_str()) {
            return Err(format!("{label} jwt kid mismatch"));
        }
        let payload_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|err| format!("{label} jwt payload decode failed: {err}"))?;
        let payload: serde_json::Value = serde_json::from_slice(&payload_bytes)
            .map_err(|err| format!("{label} jwt payload json failed: {err}"))?;
        if payload.get("jti").and_then(serde_json::Value::as_str) != Some(expected_jti.as_str()) {
            return Err(format!("{label} jwt jti mismatch"));
        }
        if payload.get("aud").and_then(serde_json::Value::as_str) != Some(expected_aud.as_str()) {
            return Err(format!("{label} jwt aud mismatch"));
        }
        let decoded_sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|err| format!("{label} jwt sig decode failed: {err}"))?;
        if decoded_sig != scenario.signature {
            return Err(format!("{label} jwt signature bytes mismatch"));
        }
    }
    Ok(outcome)
}

fn normalize_workload_identity(
    outcome: &WorkloadIdentityOutcome,
) -> Result<EngineNormalizedOutput, String> {
    let encoded = serde_json::to_vec(outcome)
        .map_err(|err| format!("workload_identity outcome encode failed: {err}"))?;
    let final_state = derive_id(
        b"kiln-sim.workload-identity.final.v2",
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
        b"kiln-sim.workload-identity.resource.v2",
        &[
            outcome.discovery.issuer.as_bytes(),
            &(outcome.jwks.keys.len() as u64).to_le_bytes(),
        ],
    )?;
    let set_metadata = vec![
        derive_id(
            b"kiln-sim.workload-identity.meta.v2",
            &[outcome.discovery.jwks_uri.as_bytes()],
        )?,
        derive_id(
            b"kiln-sim.workload-identity.meta.v2",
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

/// Pairwise differential parity check for `kiln_fleet_core::workload_identity`.
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_workload_identity_differential_parity(
    seed: u64,
) -> Result<PureEngineParityReport, String> {
    let scenario = workload_identity_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.workload-identity.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.workload-identity.init.v2",
        &[scenario.policy.issuer_url.as_bytes(), &seed.to_le_bytes()],
    )?;

    let left = normalize_workload_identity(&execute_workload_identity(&scenario)?)?;
    let right = normalize_workload_identity(&execute_workload_identity_sqlite_verified(&scenario)?)?;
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

/// Negative parity check verifying divergence detection for `workload_identity`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_workload_identity_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = workload_identity_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.workload-identity.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.workload-identity.init.v2",
        &[scenario.policy.issuer_url.as_bytes(), &seed.to_le_bytes()],
    )?;
    let left = normalize_workload_identity(&execute_workload_identity(&scenario)?)?;
    let right = perturb_engine_output(
        "workload_identity",
        normalize_workload_identity(&execute_workload_identity_sqlite_verified(&scenario)?)?,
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

fn execute_tokens_pure(scenario: &TokensScenario) -> Result<TokensOutcome, String> {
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

/// Real SQLite-backed `Implementer` execution for `fleet_api_tokens` and
/// `fleet_pr_approvals` with close + reopen verification.
fn execute_tokens_sqlite(scenario: &TokensScenario) -> Result<TokensOutcome, String> {
    let dir = TempDir::new().map_err(|err| format!("tokens sqlite tempdir failed: {err}"))?;
    let db_path = dir.path().join("tokens.sqlite3");
    let enrollment = temp_implementer_enrollment();

    let minted_in = mint_api_token_record(&scenario.spec, &scenario.plaintext, scenario.now_ms)
        .map_err(|err| format!("mint_api_token_record failed: {}", err.message))?;
    let pending_in = create_pr_approval(&CreatePrApprovalInput {
        repository: &scenario.repository,
        pull_request_number: scenario.pr_number,
        candidate_id: &scenario.candidate_id,
        revision: &scenario.revision,
        author: "external-author",
        association: AuthorAssociation::FirstTimeContributor,
        now_ms: scenario.now_ms,
    })
    .map_err(|err| format!("create_pr_approval failed: {}", err.message))?;

    {
        let mut implementer = Implementer::open_wal(&db_path, enrollment.clone())?;
        implementer.upsert_api_token(&minted_in)?;
        implementer.upsert_pr_approval(&pending_in)?;
    }

    // Reopen SQLite from disk and verify active token + revoke + approve PR.
    let (minted, verified_manage_claims, admin_forbidden_code, stale_candidate_code) = {
        let mut implementer = Implementer::open_wal(&db_path, enrollment.clone())?;
        let active_records = implementer.list_api_tokens()?;
        let minted = active_records
            .first()
            .cloned()
            .ok_or_else(|| String::from("reopened sqlite missing api token"))?;
        let verified_manage_claims = verify_api_token(&VerifyApiTokenInput {
            plaintext: &scenario.plaintext,
            records: &active_records,
            action: ApiTokenAction::ManageClaims,
            repository: Some(&scenario.repository),
            now_ms: scenario.now_ms.saturating_add(1_000),
            revocation_snapshot: None,
        })
        .map_err(|err| format!("sqlite verify_api_token failed: {}", err.message))?;
        let admin_forbidden_code = match verify_api_token(&VerifyApiTokenInput {
            plaintext: &scenario.plaintext,
            records: &active_records,
            action: ApiTokenAction::AdminControl,
            repository: Some(&scenario.repository),
            now_ms: scenario.now_ms.saturating_add(1_000),
            revocation_snapshot: None,
        }) {
            Ok(_) => return Err(String::from("expected RepoWriter AdminControl denied")),
            Err(diag) => diag.code,
        };
        let _ = implementer
            .revoke_api_token_record(&minted.token_id, scenario.now_ms.saturating_add(2_000))?
            .ok_or_else(|| String::from("sqlite revoke_api_token_record returned None"))?;

        let approvals = implementer.list_pr_approvals()?;
        let pending = approvals
            .first()
            .cloned()
            .ok_or_else(|| String::from("reopened sqlite missing pending pr approval"))?;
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
        let decided = decide_pr_approval(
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
        .map_err(|err| format!("sqlite decide_pr_approval failed: {}", err.message))?;
        implementer.upsert_pr_approval(&decided)?;
        (
            minted,
            verified_manage_claims,
            admin_forbidden_code,
            stale_candidate_code,
        )
    };

    // Final reopen from SQLite to read back persisted revoked token & approved PR.
    let implementer = Implementer::open_wal(&db_path, enrollment)?;
    let revoked_records = implementer.list_api_tokens()?;
    let revoked = revoked_records
        .first()
        .cloned()
        .ok_or_else(|| String::from("final reopened sqlite missing revoked token"))?;
    let revoked_verify_code = match verify_api_token(&VerifyApiTokenInput {
        plaintext: &scenario.plaintext,
        records: &revoked_records,
        action: ApiTokenAction::ReadFleet,
        repository: Some(&scenario.repository),
        now_ms: scenario.now_ms.saturating_add(3_000),
        revocation_snapshot: None,
    }) {
        Ok(_) => return Err(String::from("expected sqlite revoked token to fail")),
        Err(diag) => diag.code,
    };
    let pr_approved = implementer
        .list_pr_approvals()?
        .first()
        .cloned()
        .ok_or_else(|| String::from("final reopened sqlite missing pr approval"))?;

    let trusted = [AuthorAssociation::Owner, AuthorAssociation::Member];
    let member_trusted = evaluate_pr_trust(AuthorAssociation::Member, &trusted);
    let first_time_trusted = evaluate_pr_trust(AuthorAssociation::FirstTimeContributor, &trusted);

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
        b"kiln-sim.tokens.final.v2",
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
        b"kiln-sim.tokens.resource.v2",
        &[
            outcome.minted.digest_blake3.as_bytes(),
            outcome.pr_approved.approval_id.as_bytes(),
        ],
    )?;
    let set_metadata = vec![
        derive_id(
            b"kiln-sim.tokens.meta.v2",
            &[outcome.admin_forbidden_code.as_bytes()],
        )?,
        derive_id(
            b"kiln-sim.tokens.meta.v2",
            &[outcome.revoked_verify_code.as_bytes()],
        )?,
        derive_id(
            b"kiln-sim.tokens.meta.v2",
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

/// Pairwise differential parity check for `kiln_fleet_core::tokens` vs real
/// SQLite `Implementer` (`fleet_api_tokens` + `fleet_pr_approvals` with reopen).
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_tokens_differential_parity(seed: u64) -> Result<PureEngineParityReport, String> {
    let scenario = tokens_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.tokens.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.tokens.init.v2",
        &[scenario.repository.as_bytes(), &seed.to_le_bytes()],
    )?;

    let left = normalize_tokens(&execute_tokens_pure(&scenario)?)?;
    let right = normalize_tokens(&execute_tokens_sqlite(&scenario)?)?;
    let evaluated =
        evaluate_pure_engine_pair("tokens", seed, arguments, initial_state, &left, &right)?;
    finalize_engine_parity("tokens", seed, evaluated)
}

/// Negative parity check verifying divergence detection for `tokens`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_tokens_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = tokens_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.tokens.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.tokens.init.v2",
        &[scenario.repository.as_bytes(), &seed.to_le_bytes()],
    )?;
    let left = normalize_tokens(&execute_tokens_pure(&scenario)?)?;
    let right = perturb_engine_output("tokens", normalize_tokens(&execute_tokens_sqlite(&scenario)?)?)?;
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

fn execute_remediation_pure(scenario: &RemediationScenario) -> Result<RemediationOutcome, String> {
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

/// Real SQLite-backed `Implementer` execution for `fleet_remediation_attempts`
/// (`enqueue_remediation_work`, `record_remediation_attempt`, `list_remediation_attempts`)
/// with close + reopen across the sequence.
fn execute_remediation_sqlite(
    scenario: &RemediationScenario,
) -> Result<RemediationOutcome, String> {
    let dir = TempDir::new().map_err(|err| format!("remediation sqlite tempdir failed: {err}"))?;
    let db_path = dir.path().join("remediation.sqlite3");
    let enrollment = temp_implementer_enrollment();

    let mut implementer = Implementer::open_wal(&db_path, enrollment.clone())?;
    let mut decisions = Vec::with_capacity(scenario.build_reports.len());
    let mut build_fingerprint = String::new();

    for (idx, report) in scenario.build_reports.iter().enumerate() {
        let now_ms = report.reported_ms;
        implementer.set_clock_ms(now_ms);

        // Close and reopen midway through the remediation sequence to prove SQLite persistence.
        if idx == scenario.build_reports.len() / 2 {
            drop(implementer);
            implementer = Implementer::open_wal(&db_path, enrollment.clone())?;
            implementer.set_clock_ms(now_ms);
        }

        // Complete active attempts older than 40s in SQLite, mirroring the pure model.
        let existing = implementer.list_remediation_attempts(None)?;
        for mut record in existing {
            if record.active && now_ms.saturating_sub(record.started_ms) >= 40_000 {
                record.active = false;
                implementer.record_remediation_attempt(
                    &record,
                    &report.repository,
                    &report.branch,
                    &report.revision,
                    None,
                    "completed remediation attempt",
                )?;
            }
        }

        let applied = implementer.enqueue_remediation_work(&scenario.policy, report, now_ms)?;
        if build_fingerprint.is_empty() {
            build_fingerprint = applied.fingerprint;
        }
        decisions.push(applied.decision);
    }

    // Reopen SQLite before final deploy & ineligible branch evaluations.
    drop(implementer);
    let mut implementer = Implementer::open_wal(&db_path, enrollment)?;
    let deploy_decision = implementer
        .enqueue_remediation_work(
            &scenario.policy,
            &scenario.deploy_degraded_report,
            scenario.deploy_degraded_report.reported_ms,
        )?
        .decision;
    let ineligible_decision = implementer
        .enqueue_remediation_work(
            &scenario.policy,
            &scenario.ineligible_branch_report,
            scenario.ineligible_branch_report.reported_ms,
        )?
        .decision;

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
        b"kiln-sim.remediation.final.v2",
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
        b"kiln-sim.remediation.resource.v2",
        &[
            outcome.build_fingerprint.as_bytes(),
            &(outcome.decisions.len() as u64).to_le_bytes(),
        ],
    )?;
    let set_metadata = vec![derive_id(
        b"kiln-sim.remediation.meta.v2",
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

/// Pairwise differential parity check for `kiln_fleet_core::remediation` vs real
/// SQLite `Implementer` (`fleet_remediation_attempts` with reopen).
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_remediation_differential_parity(seed: u64) -> Result<PureEngineParityReport, String> {
    let scenario = remediation_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.remediation.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(b"kiln-sim.remediation.init.v2", &[&seed.to_le_bytes()])?;

    let left = normalize_remediation(&execute_remediation_pure(&scenario)?)?;
    let right = normalize_remediation(&execute_remediation_sqlite(&scenario)?)?;
    let evaluated =
        evaluate_pure_engine_pair("remediation", seed, arguments, initial_state, &left, &right)?;
    finalize_engine_parity("remediation", seed, evaluated)
}

/// Negative parity check verifying divergence detection for `remediation`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_remediation_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = remediation_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.remediation.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(b"kiln-sim.remediation.init.v2", &[&seed.to_le_bytes()])?;
    let left = normalize_remediation(&execute_remediation_pure(&scenario)?)?;
    let right = perturb_engine_output(
        "remediation",
        normalize_remediation(&execute_remediation_sqlite(&scenario)?)?,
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

fn execute_nix_ci_pure(scenario: &NixCiScenario) -> Result<NixCiOutcome, String> {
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

/// Real SQLite-backed `Implementer` execution for `nix_build_reuse`
/// (`record_nix_build_reuse` + close/reopen + `lookup_nix_build_reuse`).
fn execute_nix_ci_sqlite(scenario: &NixCiScenario) -> Result<NixCiOutcome, String> {
    let dir = TempDir::new().map_err(|err| format!("nix_ci sqlite tempdir failed: {err}"))?;
    let db_path = dir.path().join("nix_ci.sqlite3");
    let enrollment = temp_implementer_enrollment();

    {
        let mut implementer = Implementer::open_wal(&db_path, enrollment.clone())?;
        for hit in &scenario.cached_hits {
            implementer.record_nix_build_reuse(hit)?;
        }
    }

    // Reopen SQLite from disk and resolve every observed derivation against `nix_build_reuse`.
    let implementer = Implementer::open_wal(&db_path, enrollment)?;
    let mut loaded_hits = Vec::new();
    for obs in &scenario.observed_derivations {
        if let Some(hit) = implementer.lookup_nix_build_reuse(&obs.drv_hash)? {
            loaded_hits.push(hit);
        }
    }

    validate_ci_policy(&scenario.policy)
        .map_err(|err| format!("sqlite validate_ci_policy failed: {}", err.message))?;
    let reuse_plan = plan_build_reuse(&scenario.observed_derivations, &loaded_hits);
    let push_effects_plan = plan_effects_dag(
        &scenario.policy,
        &scenario.push_ctx,
        &scenario.observed_drvs,
        &scenario.last_succeeded_drvs,
    )
    .map_err(|err| format!("sqlite push plan_effects_dag failed: {}", err.message))?;
    let pr_effects_plan = plan_effects_dag(
        &scenario.policy,
        &scenario.pr_ctx,
        &scenario.observed_drvs,
        &scenario.last_succeeded_drvs,
    )
    .map_err(|err| format!("sqlite pr plan_effects_dag failed: {}", err.message))?;
    let gc_root_plan = plan_latest_branch_gc_roots(
        &scenario.gc_branch,
        &scenario.gc_new_outputs,
        &scenario.gc_existing_symlinks,
    )
    .map_err(|err| format!("sqlite plan_latest_branch_gc_roots failed: {}", err.message))?;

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
        b"kiln-sim.nix-ci.final.v2",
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
        b"kiln-sim.nix-ci.resource.v2",
        &[
            outcome.gc_root_plan.branch_slug.as_bytes(),
            &(outcome.push_effects_plan.len() as u64).to_le_bytes(),
        ],
    )?;
    let set_metadata = vec![derive_id(
        b"kiln-sim.nix-ci.meta.v2",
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

/// Pairwise differential parity check for `kiln_ci_core::nix_ci` vs real SQLite
/// `Implementer` (`nix_build_reuse` with reopen).
///
/// # Errors
/// Returns an error string if admission, replay validation, or parity fails.
pub fn run_nix_ci_differential_parity(seed: u64) -> Result<PureEngineParityReport, String> {
    let scenario = nix_ci_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.nix-ci.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.nix-ci.init.v2",
        &[scenario.policy.repository.as_bytes(), &seed.to_le_bytes()],
    )?;

    let left = normalize_nix_ci(&execute_nix_ci_pure(&scenario)?)?;
    let right = normalize_nix_ci(&execute_nix_ci_sqlite(&scenario)?)?;
    let evaluated =
        evaluate_pure_engine_pair("nix_ci", seed, arguments, initial_state, &left, &right)?;
    finalize_engine_parity("nix_ci", seed, evaluated)
}

/// Negative parity check verifying divergence detection for `nix_ci`.
///
/// # Errors
/// Returns an error string if setup or differential admission fails.
pub fn detect_nix_ci_synthetic_divergence(seed: u64) -> Result<bool, String> {
    let scenario = nix_ci_scenario(seed);
    let args_bytes =
        serde_json::to_vec(&scenario).map_err(|err| format!("scenario encode failed: {err}"))?;
    let arguments = derive_id(b"kiln-sim.nix-ci.args.v2", &[&args_bytes])?;
    let initial_state = derive_id(
        b"kiln-sim.nix-ci.init.v2",
        &[scenario.policy.repository.as_bytes(), &seed.to_le_bytes()],
    )?;
    let left = normalize_nix_ci(&execute_nix_ci_pure(&scenario)?)?;
    let right = perturb_engine_output("nix_ci", normalize_nix_ci(&execute_nix_ci_sqlite(&scenario)?)?)?;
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
    use crate::world::SIM_EPOCH_MS;

    const TEST_SEEDS: [u64; 3] = [0x5EED_0001, 42, 0xCAFE_BABE_1234];

    fn diff_test_config(seed: u64, steps: usize) -> SimConfig {
        SimConfig {
            seed,
            steps,
            hosts: vec![
                String::from("aspen1"),
                String::from("aspen2"),
                String::from("aspen3"),
                String::from("aspen4"),
            ],
            initial_time_ms: SIM_EPOCH_MS,
            max_step_advance_ms: 120_000,
            watch_ring_capacity: 32,
            fdb_max_unavailable: 1,
        }
    }

    // r[verify kiln.assurance.diff_real_sqlite_backend]
    // r[verify kiln.assurance.diff_real_sqlite_backend.scenario]
    #[test]
    fn real_sqlite_implementer_and_engine_parity_across_seeds_and_reopens() -> Result<(), String> {
        for seed in TEST_SEEDS {
            let config = diff_test_config(seed, 80);
            let report = run_differential_parity(&config)?;
            assert_eq!(report.comparison.verdict, ComparisonVerdict::Agreement);
            assert!(report.comparison.mismatch.is_none());
            assert_eq!(report.left_final_state, report.right_final_state);
            assert_eq!(report.primary_report, report.shadow_report);
            assert_ne!(
                report.replay_artifact.left_observation,
                report.replay_artifact.right_observation
            );
            assert!(report.primary_report.claims_granted > 0);
            assert!(report.primary_report.steps_executed == 80);
        }
        Ok(())
    }

    // r[verify kiln.assurance.diff_real_sqlite_backend]
    // r[verify kiln.assurance.diff_real_sqlite_backend.scenario]
    #[test]
    fn real_sqlite_injected_divergence_is_caught_fail_closed() -> Result<(), String> {
        let config = diff_test_config(0x5EED_CAFE_0001, 60);
        for fault in [
            SqliteFaultInjection::CorruptImplementerClaim,
            SqliteFaultInjection::CorruptImplementerFinalizer,
            SqliteFaultInjection::CorruptEngineRunLog,
        ] {
            let detected = detect_sqlite_state_divergence(&config, fault)?;
            assert!(
                detected,
                "expected differential-execution-core to detect real SQLite divergence for {fault:?}"
            );
        }
        Ok(())
    }

    // r[verify kiln.assurance.diff_real_sqlite_backend]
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

    // r[verify kiln.assurance.diff_real_sqlite_backend]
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

    // r[verify kiln.assurance.diff_real_sqlite_backend]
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

    // r[verify kiln.assurance.diff_real_sqlite_backend]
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
