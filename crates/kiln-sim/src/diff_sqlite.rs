//! Real SQLite-backed `kiln_implementer::Implementer` + `kiln_web_service::engine::Engine`
//! differential execution backend for `kiln-sim`.
//!
//! Executes identical deterministic seeded operation workloads across:
//! - Backend A (pure reference model): in-memory [`SimWorld`] (`kiln_fleet_core`)
//!   plus pure [`kiln_impl_core::WorkLedger`] and pure [`kiln_ci_core::domain`] state machine.
//! - Backend B (real SQLite shells): WAL-mode [`kiln_implementer::Implementer`]
//!   and relational SQLite [`kiln_web_service::engine::Engine`] on disk with mid-run
//!   and final close/reopen verification.

// r[impl kiln.assurance.diff_real_sqlite_backend]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use kiln_ci_core::domain::{
    Command as CiCommand, CommandEnvelope, Outcome as CiOutcome, State as CiState,
    decide as decide_ci, evolve as evolve_ci,
};
use kiln_ci_core::provider::CapabilityProfile;
use kiln_ci_core::workflow::{
    WorkflowControlRequest, WorkflowEffectPlan, WorkflowLogChunk, WorkflowLogReadRequest,
    WorkflowLogReference, WorkflowNode, WorkflowNodeObservation, WorkflowNodeState,
    WorkflowObservation, WorkflowState,
};
use kiln_fleet_core::admission::{
    AdmissionContext, AdmissionMutationKind, AdmissionRequest, admit_mutation,
};
use kiln_fleet_core::claims::{
    ClaimCommand, ClaimContext, ClaimOutcome, FleetAgent, FleetClaimRegistry, MIN_CLAIM_LEASE_MS,
    decide as decide_claim, default_lease_for, max_lease_for,
};
use kiln_fleet_core::drift::{
    ConditionStatus, DEFAULT_STATUS_STALE_AFTER_MS, MachineCondition, MachineConditionKind,
    MachineDriftState, MachineObservedStatus, MachineSpec, SpecUpdateRequest, apply_spec_update,
    classify_machine_drift, upsert_condition,
};
use kiln_fleet_core::finalizers::{
    AttemptLifecyclePhase, FinalizerCommand, FinalizerKey, FinalizerState, TargetOutcome,
    step_finalizers,
};
use kiln_fleet_core::scheduling::{
    DEFAULT_CPU_SHED_PCT, DEFAULT_DRAIN_TIMEOUT_MS, DEFAULT_MEMORY_SHED_PCT, FleetDisruptionBudget,
    MachineTaint, PauseState, synthesize_pressure_taints,
};
use kiln_fleet_core::scope::{FleetScope, contains_scope, parse_scope};
use kiln_fleet_core::watch::{WatchEventKind, WatchResourceKind};
use kiln_impl_core::{
    AcceptanceObligation, Enrollment, IMPLEMENTATION_WORK_SCHEMA, INTERACTIVE_AGENT_EFFECT,
    ImplementationWork, SourceRef, TerminalPolicy, WorkBudget, WorkLedger, WorkSourceKind,
};
use kiln_implementer::{Implementer, OperatorWorkSpec};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult, WorkflowPort};
use kiln_types::{
    AttemptId, CONTRACT_VERSION_V1, CommandId, ContentId, EffectId, ExternalRef,
    Limits as CiLimits, ProviderProfileId, RunId,
};
use kiln_web_service::engine::{Engine, Role};
use kiln_web_service::profile::ServiceProfile;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::rng::SimRng;
use crate::world::{SimConfig, SimReport, SimWorld, check_invariants};

const SIM_COORDINATOR: &str = "sim-coordinator";
const SIM_ACTOR: &str = "sim-operator";
const SIM_REPO: &str = "OnixResearch/kiln";
const SIM_PROJECT_ID: &str = "fixture";
const OPERATOR_WORK_IDENTITY_DOMAIN: &str = "kiln.operator.work.v1";
const OPERATOR_WORK_MINUTES_PER_ATTEMPT: u32 = 30;
const CI_MAX_RUNS: usize = 8;

/// Fault injection modes targeting the real on-disk SQLite databases of Backend B
/// before the final reopen/readback step.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqliteFaultInjection {
    /// No corruption injected (nominal parity verification).
    #[default]
    None,
    /// Corrupt or remove a persisted claim row in `implementer.sqlite3` (`fleet_claims`).
    CorruptImplementerClaim,
    /// Corrupt or remove a persisted finalizer row in `implementer.sqlite3` (`fleet_finalizers`).
    CorruptImplementerFinalizer,
    /// Truncate the last persisted log chunk row in `service.sqlite` (`run_logs`).
    CorruptEngineRunLog,
}

/// Normalized CI run summary extracted from either the pure `kiln_ci_core` model
/// or the reopened SQLite-backed `kiln_web_service::engine::Engine`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct NormalizedCiRun {
    pub(crate) request_id: String,
    pub(crate) phase: String,
    pub(crate) outcome: CiOutcome,
    pub(crate) node_state: WorkflowNodeState,
    pub(crate) stdout_bytes: u64,
    pub(crate) stdout_blake3: String,
    pub(crate) stderr_bytes: u64,
    pub(crate) stderr_blake3: String,
}

/// Canonical normalized final state shared by Backend A (pure reference) and
/// Backend B (real SQLite `Implementer` + `Engine` after close/reopen).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct CanonicalBackendSnapshot {
    pub(crate) claims: FleetClaimRegistry,
    pub(crate) specs: BTreeMap<String, MachineSpec>,
    pub(crate) observed: BTreeMap<String, MachineObservedStatus>,
    pub(crate) pauses: BTreeMap<String, PauseState>,
    pub(crate) taints: BTreeMap<String, Vec<MachineTaint>>,
    pub(crate) budgets: Vec<FleetDisruptionBudget>,
    pub(crate) finalizers: BTreeMap<String, FinalizerState>,
    pub(crate) admitted_work_ids: Vec<String>,
    pub(crate) ci_runs: BTreeMap<String, NormalizedCiRun>,
    pub(crate) touched_updates: u64,
    pub(crate) work_admitted_count: u64,
    pub(crate) ci_log_chunks_ingested: u64,
    pub(crate) ci_gate_transitions: u64,
    pub(crate) sqlite_reopens: u64,
}

/// Execution result of one backend (either pure reference or real SQLite shells).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BackendRunResult {
    pub(crate) report: SimReport,
    pub(crate) snapshot: CanonicalBackendSnapshot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CiRunResolution {
    Success,
    DomainFailure,
    Cancelled,
}

#[derive(Clone, Debug, Default)]
struct PortRunState {
    plan: Option<WorkflowEffectPlan>,
    sequence: u64,
    is_terminal: bool,
    cancelled: bool,
    failed: bool,
}

#[derive(Clone, Debug, Default)]
struct SharedPortState {
    runs: BTreeMap<String, PortRunState>,
    by_effect: BTreeMap<String, String>,
    active_run_key: Option<String>,
}

struct DifferentialWorkflowPort {
    profile: CapabilityProfile,
    shared: Arc<Mutex<SharedPortState>>,
}

fn port_infra_err(code: &str, message: impl Into<String>) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_owned(),
        message: message.into(),
    })
}

fn port_ext_ref(provider: &str, kind: &str, id: &str) -> PortResult<ExternalRef> {
    ExternalRef::new(provider, kind, id)
        .map_err(|error| port_infra_err("fixture_ref", format!("{error:?}")))
}

fn build_port_observation(
    plan: &WorkflowEffectPlan,
    state: &PortRunState,
) -> PortResult<WorkflowObservation> {
    let is_terminal = state.is_terminal || state.cancelled;
    let wf_state = if state.cancelled {
        WorkflowState::Cancelled
    } else if state.is_terminal && state.failed {
        WorkflowState::Failed
    } else if state.is_terminal {
        WorkflowState::Completed
    } else {
        WorkflowState::Running
    };
    let outcome = if state.cancelled {
        CiOutcome::Cancelled
    } else if state.is_terminal && state.failed {
        CiOutcome::DomainFailure
    } else if state.is_terminal {
        CiOutcome::Success
    } else {
        CiOutcome::Pending
    };
    let node_state = if state.cancelled {
        WorkflowNodeState::Cancelled
    } else if state.is_terminal && state.failed {
        WorkflowNodeState::Failed
    } else if state.is_terminal {
        WorkflowNodeState::Completed
    } else {
        WorkflowNodeState::Running
    };
    let mut nodes = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        nodes.push(build_node_obs(node, state, is_terminal, node_state)?);
    }
    let receipt = if is_terminal {
        Some(port_ext_ref("lattice", "receipt", "diff-execution-receipt")?)
    } else {
        None
    };
    let exec_id = format!("exec-{}", plan.effect_id.as_str());
    Ok(WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow: port_ext_ref("lattice", "workflow", "diff-workflow")?,
        execution: port_ext_ref("lattice", "execution", &exec_id)?,
        sequence: state.sequence,
        state: wf_state,
        terminal: is_terminal,
        successful: state.is_terminal && !state.cancelled && !state.failed,
        outcome,
        nodes,
        logs: Vec::new(),
        receipt,
    })
}

fn build_node_obs(
    node: &WorkflowNode,
    state: &PortRunState,
    is_terminal: bool,
    node_state: WorkflowNodeState,
) -> PortResult<WorkflowNodeObservation> {
    let receipt = if is_terminal {
        Some(port_ext_ref("lattice", "receipt", "diff-node-receipt")?)
    } else {
        None
    };
    Ok(WorkflowNodeObservation {
        node_id: node.id.clone(),
        state: node_state,
        terminal: is_terminal,
        successful: state.is_terminal && !state.cancelled && !state.failed,
        adapter: port_ext_ref("lattice", "adapter", "local")?,
        receipt,
    })
}

impl WorkflowPort for DifferentialWorkflowPort {
    fn profile(&self) -> &CapabilityProfile {
        &self.profile
    }

    fn dispatch(&mut self, plan: &WorkflowEffectPlan) -> PortResult<WorkflowObservation> {
        let mut guard = self
            .shared
            .lock()
            .map_err(|_| port_infra_err("lock_poisoned", "port mutex poisoned"))?;
        let key = guard
            .active_run_key
            .clone()
            .unwrap_or_else(|| plan.effect_id.as_str().to_owned());
        guard
            .by_effect
            .insert(plan.effect_id.as_str().to_owned(), key.clone());
        let entry = guard.runs.entry(key).or_default();
        entry.plan = Some(plan.clone());
        let snapshot = entry.clone();
        drop(guard);
        build_port_observation(plan, &snapshot)
    }

    fn recover_dispatch(&mut self, plan: &WorkflowEffectPlan) -> PortResult<WorkflowObservation> {
        let guard = self
            .shared
            .lock()
            .map_err(|_| port_infra_err("lock_poisoned", "port mutex poisoned"))?;
        let state = guard
            .by_effect
            .get(plan.effect_id.as_str())
            .and_then(|key| guard.runs.get(key))
            .cloned()
            .unwrap_or_default();
        drop(guard);
        build_port_observation(plan, &state)
    }

    fn observe(&mut self, id: &EffectId) -> PortResult<WorkflowObservation> {
        let guard = self
            .shared
            .lock()
            .map_err(|_| port_infra_err("lock_poisoned", "port mutex poisoned"))?;
        let state = guard
            .by_effect
            .get(id.as_str())
            .and_then(|key| guard.runs.get(key))
            .cloned()
            .ok_or_else(|| port_infra_err("missing_effect", "effect not found in port"))?;
        let plan = state
            .plan
            .clone()
            .ok_or_else(|| port_infra_err("missing_plan", "plan not found in port"))?;
        drop(guard);
        build_port_observation(&plan, &state)
    }

    fn control(&mut self, request: &WorkflowControlRequest) -> PortResult<WorkflowObservation> {
        let mut guard = self
            .shared
            .lock()
            .map_err(|_| port_infra_err("lock_poisoned", "port mutex poisoned"))?;
        let key = guard
            .by_effect
            .get(request.effect_id.as_str())
            .cloned()
            .ok_or_else(|| port_infra_err("missing_effect", "effect not found for control"))?;
        let entry = guard
            .runs
            .get_mut(&key)
            .ok_or_else(|| port_infra_err("missing_run", "run state missing for control"))?;
        entry.sequence = entry.sequence.saturating_add(1);
        entry.cancelled = true;
        let plan = entry
            .plan
            .clone()
            .ok_or_else(|| port_infra_err("missing_plan", "plan missing for control"))?;
        let snapshot = entry.clone();
        drop(guard);
        build_port_observation(&plan, &snapshot)
    }

    fn reconcile(&mut self, id: &EffectId) -> PortResult<WorkflowObservation> {
        self.observe(id)
    }

    fn read_log(&mut self, request: &WorkflowLogReadRequest) -> PortResult<WorkflowLogChunk> {
        Ok(WorkflowLogChunk {
            reference: WorkflowLogReference {
                node_id: request.node_id.clone(),
                stream: request.stream,
                reference: port_ext_ref("lattice", "log", "diff-diag")?,
                cursor: request.cursor,
                bytes: 0,
                truncated: false,
                gap_before: false,
                retained: true,
            },
            bytes: Vec::new(),
        })
    }
}

/// Pure reference model for CI runs & log chunks powered by `kiln_ci_core::domain`.
struct PureCiRunState {
    domain_state: CiState,
    attempt_id: AttemptId,
    phase: String,
    node_state: WorkflowNodeState,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

struct PureReferenceBackend {
    world: SimWorld,
    work_ledger: WorkLedger,
    enrollment: Enrollment,
    ci_runs: BTreeMap<String, PureCiRunState>,
    touched_updates: u64,
    work_admitted_count: u64,
    ci_log_chunks_ingested: u64,
    ci_gate_transitions: u64,
}

impl PureReferenceBackend {
    fn new(config: &SimConfig, enrollment: Enrollment) -> Self {
        let mut world = SimWorld::new(config);
        // Align initial pause map with normalized representation (absent == Active).
        world.pauses.clear();
        Self {
            world,
            work_ledger: WorkLedger::default(),
            enrollment,
            ci_runs: BTreeMap::new(),
            touched_updates: 0,
            work_admitted_count: 0,
            ci_log_chunks_ingested: 0,
            ci_gate_transitions: 0,
        }
    }

    fn unavailable_hosts(&self, now_ms: u64, include_claims: bool) -> BTreeSet<String> {
        let mut unavailable = BTreeSet::new();
        for (host, pause) in &self.world.pauses {
            if matches!(pause, PauseState::Paused { .. }) {
                unavailable.insert(host.clone());
            }
        }
        if include_claims {
            for claim in self.world.claims.live(now_ms) {
                if claim.scope.is_whole_machine() {
                    unavailable.insert(claim.scope.target_text().to_owned());
                }
            }
        }
        unavailable
    }

    fn apply_claim(&mut self, command: ClaimCommand, now_ms: u64) -> Result<(), String> {
        // Mirror Implementer::fleet_claim FDB enforcement for whole-machine claims.
        let whole_machine = match &command {
            ClaimCommand::Acquire { scope, .. } if scope.is_whole_machine() => Some(scope),
            ClaimCommand::AcquireSet { scopes, .. } => {
                scopes.iter().find(|scope| scope.is_whole_machine())
            }
            _ => None,
        };
        if let Some(scope) = whole_machine {
            let adm_ctx = AdmissionContext {
                head_rv: self.world.watch.head_rv(),
                budgets: self.world.budgets.clone(),
                unavailable_hosts: self.unavailable_hosts(now_ms, true),
            };
            let req = AdmissionRequest {
                kind: AdmissionMutationKind::ClaimAcquire,
                actor: SIM_COORDINATOR.to_owned(),
                expected_resource_version: None,
                require_operator: false,
                actor_is_operator: true,
                disruption_candidate: Some(scope.target_text().to_owned()),
                target_machine_degraded: false,
            };
            if admit_mutation(&req, &adm_ctx).is_err() {
                self.world.claims_denied = self.world.claims_denied.saturating_add(1);
                return Ok(());
            }
        }

        let ctx = ClaimContext {
            now_ms,
            attempts: &[],
            foreign: &[],
            coordinator: SIM_COORDINATOR,
        };
        match decide_claim(&self.world.claims, command, &ctx) {
            Ok((next, outcome, _)) => {
                self.world.claims = next;
                match outcome {
                    ClaimOutcome::Granted(claim) => {
                        self.world.claims_granted = self.world.claims_granted.saturating_add(1);
                        self.emit_watch(
                            WatchEventKind::Added,
                            WatchResourceKind::Claim,
                            claim.identity.as_str().to_owned(),
                            now_ms,
                        );
                    }
                    ClaimOutcome::Widened(claim) | ClaimOutcome::Narrowed(claim) => {
                        self.world.claims_granted = self.world.claims_granted.saturating_add(1);
                        self.emit_watch(
                            WatchEventKind::Modified,
                            WatchResourceKind::Claim,
                            claim.identity.as_str().to_owned(),
                            now_ms,
                        );
                    }
                    ClaimOutcome::Touched(claim) => {
                        self.touched_updates = self.touched_updates.saturating_add(1);
                        self.emit_watch(
                            WatchEventKind::Modified,
                            WatchResourceKind::Claim,
                            claim.identity.as_str().to_owned(),
                            now_ms,
                        );
                    }
                    ClaimOutcome::Renewed(claim) => {
                        self.emit_watch(
                            WatchEventKind::Modified,
                            WatchResourceKind::Claim,
                            claim.identity.as_str().to_owned(),
                            now_ms,
                        );
                    }
                    ClaimOutcome::Released(claim) => {
                        self.emit_watch(
                            WatchEventKind::Deleted,
                            WatchResourceKind::Claim,
                            claim.identity.as_str().to_owned(),
                            now_ms,
                        );
                    }
                    ClaimOutcome::Swept(swept) => {
                        for id in swept {
                            self.emit_watch(
                                WatchEventKind::Deleted,
                                WatchResourceKind::Claim,
                                id.as_str().to_owned(),
                                now_ms,
                            );
                        }
                    }
                    ClaimOutcome::LivenessEvaluated(eval) => {
                        for id in eval.orphaned {
                            self.emit_watch(
                                WatchEventKind::Modified,
                                WatchResourceKind::Claim,
                                id.as_str().to_owned(),
                                now_ms,
                            );
                        }
                        for id in eval.reaped {
                            self.emit_watch(
                                WatchEventKind::Deleted,
                                WatchResourceKind::Claim,
                                id.as_str().to_owned(),
                                now_ms,
                            );
                        }
                    }
                    ClaimOutcome::Conflict(_) => {
                        self.world.claims_denied = self.world.claims_denied.saturating_add(1);
                    }
                    ClaimOutcome::Existing(_)
                    | ClaimOutcome::WaiterRegistered(_)
                    | ClaimOutcome::Recorded => {}
                }
            }
            Err(_) => {
                self.world.claims_denied = self.world.claims_denied.saturating_add(1);
            }
        }
        Ok(())
    }

    fn apply_spec(&mut self, req: &SpecUpdateRequest, now_ms: u64) {
        let adm_ctx = AdmissionContext {
            head_rv: self.world.watch.head_rv(),
            budgets: self.world.budgets.clone(),
            unavailable_hosts: self.unavailable_hosts(now_ms, false),
        };
        let adm_req = AdmissionRequest {
            kind: AdmissionMutationKind::MachineSpecUpdate,
            actor: SIM_ACTOR.to_owned(),
            expected_resource_version: None,
            require_operator: true,
            actor_is_operator: true,
            disruption_candidate: None,
            target_machine_degraded: false,
        };
        if admit_mutation(&adm_req, &adm_ctx).is_err() {
            return;
        }
        let current = self.world.specs.get(&req.machine);
        let existed = current.is_some();
        if let Ok(updated) = apply_spec_update(current, req, now_ms) {
            self.world.specs.insert(req.machine.clone(), updated);
            self.refresh_host_drift(&req.machine, now_ms);
            self.emit_watch(
                if existed {
                    WatchEventKind::Modified
                } else {
                    WatchEventKind::Added
                },
                WatchResourceKind::MachineDrift,
                req.machine.clone(),
                now_ms,
            );
        }
    }

    fn apply_status(&mut self, status: MachineObservedStatus, now_ms: u64) {
        let host = status.machine.clone();
        let existed = self.world.observed.contains_key(&host);
        self.world.observed.insert(host.clone(), status);
        self.refresh_host_drift(&host, now_ms);
        self.emit_watch(
            if existed {
                WatchEventKind::Modified
            } else {
                WatchEventKind::Added
            },
            WatchResourceKind::MachineDrift,
            host,
            now_ms,
        );
    }

    fn apply_taints(&mut self, host: &str, taints: Vec<MachineTaint>, now_ms: u64) {
        self.world.taints.insert(host.to_owned(), taints);
        self.emit_watch(
            WatchEventKind::Modified,
            WatchResourceKind::MachineScheduling,
            host.to_owned(),
            now_ms,
        );
    }

    fn apply_pause(&mut self, host: &str, reason: String, now_ms: u64) {
        let adm_ctx = AdmissionContext {
            head_rv: self.world.watch.head_rv(),
            budgets: self.world.budgets.clone(),
            unavailable_hosts: self.unavailable_hosts(now_ms, false),
        };
        let adm_req = AdmissionRequest {
            kind: AdmissionMutationKind::MachinePause,
            actor: SIM_ACTOR.to_owned(),
            expected_resource_version: None,
            require_operator: true,
            actor_is_operator: true,
            disruption_candidate: Some(host.to_owned()),
            target_machine_degraded: false,
        };
        match admit_mutation(&adm_req, &adm_ctx) {
            Ok(_) => {
                self.world.pauses.insert(
                    host.to_owned(),
                    PauseState::Paused {
                        reason,
                        since_ms: now_ms,
                        drain_deadline_ms: now_ms.saturating_add(DEFAULT_DRAIN_TIMEOUT_MS),
                    },
                );
                self.world.pauses_applied = self.world.pauses_applied.saturating_add(1);
                self.emit_watch(
                    WatchEventKind::Modified,
                    WatchResourceKind::MachineScheduling,
                    host.to_owned(),
                    now_ms,
                );
            }
            Err(rejection) => {
                if rejection.code == "fleet_disruption_budget_exceeded" {
                    self.world.pauses_denied_fdb = self.world.pauses_denied_fdb.saturating_add(1);
                }
            }
        }
    }

    fn apply_resume(&mut self, host: &str, now_ms: u64) {
        let drift = classify_machine_drift(
            self.world.specs.get(host),
            self.world.observed.get(host),
            DEFAULT_STATUS_STALE_AFTER_MS,
            now_ms,
        );
        let is_degraded = matches!(drift, MachineDriftState::Degraded { .. });
        let adm_ctx = AdmissionContext {
            head_rv: self.world.watch.head_rv(),
            budgets: self.world.budgets.clone(),
            unavailable_hosts: self.unavailable_hosts(now_ms, false),
        };
        let adm_req = AdmissionRequest {
            kind: AdmissionMutationKind::MachineResume,
            actor: SIM_ACTOR.to_owned(),
            expected_resource_version: None,
            require_operator: true,
            actor_is_operator: true,
            disruption_candidate: None,
            target_machine_degraded: is_degraded,
        };
        if admit_mutation(&adm_req, &adm_ctx).is_ok() {
            self.world.pauses.insert(host.to_owned(), PauseState::Active);
            self.emit_watch(
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                host.to_owned(),
                now_ms,
            );
        }
    }

    fn apply_finalizer(&mut self, attempt_id: &str, cmd: FinalizerCommand, now_ms: u64) {
        let current = self
            .world
            .finalizers
            .get(attempt_id)
            .cloned()
            .unwrap_or_default();
        let existed = self.world.finalizers.contains_key(attempt_id);
        let was_terminal = current.phase.is_terminal();
        let is_force_clear = matches!(cmd, FinalizerCommand::OperatorForceClear { .. });
        if let Ok((next, _)) = step_finalizers(&current, cmd) {
            if is_force_clear {
                self.world.finalizers_force_cleared =
                    self.world.finalizers_force_cleared.saturating_add(1);
            }
            if !was_terminal && next.phase.is_terminal() {
                self.world.finalizers_completed =
                    self.world.finalizers_completed.saturating_add(1);
            }
            self.world.finalizers.insert(attempt_id.to_owned(), next);
            self.emit_watch(
                if existed {
                    WatchEventKind::Modified
                } else {
                    WatchEventKind::Added
                },
                WatchResourceKind::Finalizer,
                attempt_id.to_owned(),
                now_ms,
            );
        }
    }

    fn apply_admit_work(&mut self, spec: &OperatorWorkSpec) -> Result<(), String> {
        let work = build_operator_work(spec)?;
        let decision = self
            .work_ledger
            .admit(&work, None, &self.enrollment)
            .map_err(|err| format!("pure work_ledger.admit failed: {}", err.message))?;
        if matches!(
            decision,
            kiln_impl_core::AdmissionDecision::Admitted { .. }
                | kiln_impl_core::AdmissionDecision::Superseded { .. }
        ) {
            self.work_admitted_count = self.work_admitted_count.saturating_add(1);
        }
        Ok(())
    }

    fn apply_ci_start(&mut self, request_id: &str) -> Result<(), String> {
        let mut state = CiState {
            revision: 0,
            runs: BTreeMap::new(),
            attempts: BTreeMap::new(),
            holds: BTreeSet::new(),
            seen_commands: BTreeSet::new(),
        };
        let run_id =
            RunId::new(format!("pure-run-{request_id}")).map_err(|err| err.message)?;
        let attempt_id =
            AttemptId::new(format!("pure-attempt-{request_id}")).map_err(|err| err.message)?;
        let provider_profile =
            ProviderProfileId::new("reviewed-lattice").map_err(|err| err.message)?;
        let effect_id =
            EffectId::new(format!("pure-effect-{request_id}")).map_err(|err| err.message)?;
        let cmd_id = CommandId::new(format!("pure-cmd-{request_id}-0")).map_err(|err| err.message)?;
        let envelope = CommandEnvelope {
            contract_version: CONTRACT_VERSION_V1,
            command_id: cmd_id,
            expected_revision: 0,
            command: CiCommand::StartRun {
                run_id,
                attempt_id: attempt_id.clone(),
                provider_profile,
                effect_id,
            },
        };
        let decision = decide_ci(&state, &envelope, CiLimits::default())
            .map_err(|err| format!("pure ci start decide failed: {}", err.message))?;
        for event in decision.events {
            state = evolve_ci(&state, &event)
                .map_err(|err| format!("pure ci start evolve failed: {}", err.message))?;
        }
        self.ci_runs.insert(
            request_id.to_owned(),
            PureCiRunState {
                domain_state: state,
                attempt_id,
                phase: String::from("active"),
                node_state: WorkflowNodeState::Running,
                stdout: Vec::new(),
                stderr: Vec::new(),
            },
        );
        self.ci_gate_transitions = self.ci_gate_transitions.saturating_add(1);
        Ok(())
    }

    fn apply_ci_log(&mut self, request_id: &str, stream: &str, bytes: &[u8]) -> Result<(), String> {
        let run = self
            .ci_runs
            .get_mut(request_id)
            .ok_or_else(|| format!("pure ci run missing for log: {request_id}"))?;
        if stream == "stdout" {
            run.stdout.extend_from_slice(bytes);
        } else {
            run.stderr.extend_from_slice(bytes);
        }
        self.ci_log_chunks_ingested = self.ci_log_chunks_ingested.saturating_add(1);
        Ok(())
    }

    fn apply_ci_resolve(
        &mut self,
        request_id: &str,
        resolution: CiRunResolution,
    ) -> Result<(), String> {
        let run = self
            .ci_runs
            .get_mut(request_id)
            .ok_or_else(|| format!("pure ci run missing for resolve: {request_id}"))?;
        if resolution == CiRunResolution::Cancelled {
            let cancel_cmd_id = CommandId::new(format!(
                "pure-cmd-{request_id}-cancel-{}",
                run.domain_state.revision
            ))
            .map_err(|err| err.message)?;
            let cancel_effect =
                EffectId::new(format!("pure-cancel-{request_id}")).map_err(|err| err.message)?;
            let cancel_env = CommandEnvelope {
                contract_version: CONTRACT_VERSION_V1,
                command_id: cancel_cmd_id,
                expected_revision: run.domain_state.revision,
                command: CiCommand::Cancel {
                    attempt_id: run.attempt_id.clone(),
                    effect_id: cancel_effect,
                },
            };
            let cancel_dec = decide_ci(&run.domain_state, &cancel_env, CiLimits::default())
                .map_err(|err| format!("pure ci cancel decide failed: {}", err.message))?;
            for event in cancel_dec.events {
                run.domain_state = evolve_ci(&run.domain_state, &event)
                    .map_err(|err| format!("pure ci cancel evolve failed: {}", err.message))?;
            }
        }
        let outcome = match resolution {
            CiRunResolution::Success => CiOutcome::Success,
            CiRunResolution::DomainFailure => CiOutcome::DomainFailure,
            CiRunResolution::Cancelled => CiOutcome::Cancelled,
        };
        let complete_cmd_id = CommandId::new(format!(
            "pure-cmd-{request_id}-done-{}",
            run.domain_state.revision
        ))
        .map_err(|err| err.message)?;
        let complete_env = CommandEnvelope {
            contract_version: CONTRACT_VERSION_V1,
            command_id: complete_cmd_id,
            expected_revision: run.domain_state.revision,
            command: CiCommand::CompleteAttempt {
                attempt_id: run.attempt_id.clone(),
                outcome,
                external_reference: None,
                products: Vec::new(),
                metrics: Vec::new(),
            },
        };
        let complete_dec = decide_ci(&run.domain_state, &complete_env, CiLimits::default())
            .map_err(|err| format!("pure ci complete decide failed: {}", err.message))?;
        for event in complete_dec.events {
            run.domain_state = evolve_ci(&run.domain_state, &event)
                .map_err(|err| format!("pure ci complete evolve failed: {}", err.message))?;
        }
        run.phase = String::from("terminal");
        run.node_state = match resolution {
            CiRunResolution::Success => WorkflowNodeState::Completed,
            CiRunResolution::DomainFailure => WorkflowNodeState::Failed,
            CiRunResolution::Cancelled => WorkflowNodeState::Cancelled,
        };
        self.ci_gate_transitions = self.ci_gate_transitions.saturating_add(1);
        Ok(())
    }

    fn emit_watch(
        &mut self,
        kind: WatchEventKind,
        resource: WatchResourceKind,
        key: String,
        now_ms: u64,
    ) {
        if self
            .world
            .watch
            .record(kind, resource, key, now_ms, None)
            .is_ok()
        {
            self.world.watch_events_emitted = self.world.watch_events_emitted.saturating_add(1);
        }
    }

    fn refresh_all_drift(&mut self, now_ms: u64) {
        let hosts = self.world.hosts.clone();
        for host in &hosts {
            self.refresh_host_drift(host, now_ms);
        }
    }

    fn refresh_host_drift(&mut self, host: &str, now_ms: u64) {
        let current = classify_machine_drift(
            self.world.specs.get(host),
            self.world.observed.get(host),
            DEFAULT_STATUS_STALE_AFTER_MS,
            now_ms,
        );
        let changed = self
            .world
            .last_drift_states
            .get(host)
            .is_some_and(|prev| prev != &current);
        if changed || !self.world.last_drift_states.contains_key(host) {
            if changed {
                self.world.drift_transitions = self.world.drift_transitions.saturating_add(1);
            }
            self.world
                .last_drift_states
                .insert(host.to_owned(), current);
        }
    }

    fn finish(self, sqlite_reopens: u64) -> Result<BackendRunResult, String> {
        check_invariants(&self.world)
            .map_err(|err| format!("pure reference invariant failure: {err}"))?;
        let mut admitted_work_ids: Vec<String> = self
            .work_ledger
            .current()
            .filter_map(|work| work.identity().ok().map(|id| id.as_str().to_owned()))
            .collect();
        admitted_work_ids.sort();
        let mut ci_runs = BTreeMap::new();
        for (req_id, run) in &self.ci_runs {
            let outcome = run
                .domain_state
                .attempts
                .get(&run.attempt_id)
                .map_or(CiOutcome::Unknown, |att| att.outcome);
            ci_runs.insert(
                req_id.clone(),
                NormalizedCiRun {
                    request_id: req_id.clone(),
                    phase: run.phase.clone(),
                    outcome,
                    node_state: run.node_state,
                    stdout_bytes: u64::try_from(run.stdout.len()).unwrap_or(u64::MAX),
                    stdout_blake3: blake3::hash(&run.stdout).to_hex().to_string(),
                    stderr_bytes: u64::try_from(run.stderr.len()).unwrap_or(u64::MAX),
                    stderr_blake3: blake3::hash(&run.stderr).to_hex().to_string(),
                },
            );
        }
        let snapshot = CanonicalBackendSnapshot {
            claims: self.world.claims.clone(),
            specs: self.world.specs.clone(),
            observed: self.world.observed.clone(),
            pauses: normalize_pauses(&self.world.pauses, &self.world.hosts),
            taints: normalize_taints(&self.world.taints),
            budgets: self.world.budgets.clone(),
            finalizers: self.world.finalizers.clone(),
            admitted_work_ids,
            ci_runs,
            touched_updates: self.touched_updates,
            work_admitted_count: self.work_admitted_count,
            ci_log_chunks_ingested: self.ci_log_chunks_ingested,
            ci_gate_transitions: self.ci_gate_transitions,
            sqlite_reopens,
        };
        let digest = compute_canonical_digest(&self.world, &snapshot)?;
        let report = SimReport {
            seed: self.world.seed,
            steps_executed: self.world.steps_executed,
            claims_granted: self.world.claims_granted,
            claims_denied: self.world.claims_denied,
            pauses_applied: self.world.pauses_applied,
            pauses_denied_fdb: self.world.pauses_denied_fdb,
            drift_transitions: self.world.drift_transitions,
            finalizers_completed: self.world.finalizers_completed,
            finalizers_force_cleared: self.world.finalizers_force_cleared,
            watch_events_emitted: self.world.watch_events_emitted,
            invariants_checked: self.world.invariants_checked,
            final_digest_hex: digest,
        };
        Ok(BackendRunResult { report, snapshot })
    }
}

struct SqliteRunHandle {
    run_id: String,
    attempt_id: AttemptId,
    execution: ExternalRef,
    source_revision: String,
    stdout_cursor: u64,
    stderr_cursor: u64,
}

/// Real SQLite-backed differential backend combining:
/// - `kiln_implementer::Implementer` opened in WAL mode on disk
/// - `kiln_web_service::engine::Engine` backed by relational `service.sqlite` on disk
struct RealSqliteBackend {
    _temp_dir: TempDir,
    impl_db_path: PathBuf,
    enrollment: Enrollment,
    implementer: Option<Implementer>,
    service_profile: ServiceProfile,
    shared_port: Arc<Mutex<SharedPortState>>,
    engine: Option<Engine>,
    git_revision: String,
    ci_handles: BTreeMap<String, SqliteRunHandle>,
    hosts: Vec<String>,
    seed: u64,
    steps_executed: usize,
    claims_granted: u64,
    claims_denied: u64,
    pauses_applied: u64,
    pauses_denied_fdb: u64,
    drift_transitions: u64,
    finalizers_completed: u64,
    finalizers_force_cleared: u64,
    watch_events_emitted: u64,
    invariants_checked: u64,
    touched_updates: u64,
    work_admitted_count: u64,
    ci_log_chunks_ingested: u64,
    ci_gate_transitions: u64,
    sqlite_reopens: u64,
    last_drift_states: BTreeMap<String, MachineDriftState>,
    watch_ring_capacity: usize,
}

impl RealSqliteBackend {
    fn open_fresh(config: &SimConfig, enrollment: Enrollment) -> Result<Self, String> {
        let temp_dir =
            TempDir::new().map_err(|err| format!("failed to create sqlite diff tempdir: {err}"))?;
        let impl_db_path = temp_dir.path().join("implementer.sqlite3");
        let mut implementer = Implementer::open_wal(&impl_db_path, enrollment.clone())?;
        if !config.hosts.is_empty() {
            let budgets = vec![FleetDisruptionBudget {
                name: String::from("fleet-quorum"),
                hosts: config.hosts.clone(),
                max_unavailable: config.fdb_max_unavailable,
            }];
            let _ = implementer.fleet_set_disruption_budgets(
                budgets,
                None,
                SIM_ACTOR,
                true,
                config.initial_time_ms,
            )?;
        }

        let (service_profile, git_revision) = init_engine_fixture(temp_dir.path())?;
        let shared_port = Arc::new(Mutex::new(SharedPortState::default()));
        let mut engine = open_engine_with_port(&service_profile, Arc::clone(&shared_port))?;

        let enroll_body = serde_json::to_vec(&serde_json::json!({
            "project_id": SIM_PROJECT_ID,
            "request_id": "diff-enroll-fixture",
        }))
        .map_err(|err| format!("enroll request encode failed: {err}"))?;
        let enroll_resp = engine.api("POST", "/api/projects", &enroll_body, Role::Operator)?;
        if enroll_resp.status != 200 {
            return Err(format!(
                "engine project enroll failed with status {}: {}",
                enroll_resp.status,
                String::from_utf8_lossy(&enroll_resp.body)
            ));
        }

        Ok(Self {
            _temp_dir: temp_dir,
            impl_db_path,
            enrollment,
            implementer: Some(implementer),
            service_profile,
            shared_port,
            engine: Some(engine),
            git_revision,
            ci_handles: BTreeMap::new(),
            hosts: config.hosts.clone(),
            seed: config.seed,
            steps_executed: 0,
            claims_granted: 0,
            claims_denied: 0,
            pauses_applied: 0,
            pauses_denied_fdb: 0,
            drift_transitions: 0,
            finalizers_completed: 0,
            finalizers_force_cleared: 0,
            watch_events_emitted: 0,
            invariants_checked: 0,
            touched_updates: 0,
            work_admitted_count: 0,
            ci_log_chunks_ingested: 0,
            ci_gate_transitions: 0,
            sqlite_reopens: 0,
            last_drift_states: BTreeMap::new(),
            watch_ring_capacity: config.watch_ring_capacity,
        })
    }

    fn impl_mut(&mut self) -> Result<&mut Implementer, String> {
        self.implementer
            .as_mut()
            .ok_or_else(|| String::from("sqlite implementer is closed"))
    }

    fn engine_mut(&mut self) -> Result<&mut Engine, String> {
        self.engine
            .as_mut()
            .ok_or_else(|| String::from("sqlite engine is closed"))
    }

    /// Close both SQLite-backed shells completely and reopen them from disk.
    fn close_and_reopen(&mut self) -> Result<(), String> {
        self.implementer = None;
        self.engine = None;

        let reopened_impl = Implementer::open_wal(&self.impl_db_path, self.enrollment.clone())?;
        let reopened_engine =
            open_engine_with_port(&self.service_profile, Arc::clone(&self.shared_port))?;
        self.implementer = Some(reopened_impl);
        self.engine = Some(reopened_engine);
        self.sqlite_reopens = self.sqlite_reopens.saturating_add(1);
        Ok(())
    }

    fn apply_claim(&mut self, command: ClaimCommand, now_ms: u64) -> Result<(), String> {
        match self
            .impl_mut()?
            .fleet_claim(command, now_ms, SIM_COORDINATOR, &[])
        {
            Ok((outcome, _)) => match outcome {
                ClaimOutcome::Granted(_) => {
                    self.claims_granted = self.claims_granted.saturating_add(1);
                    self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
                }
                ClaimOutcome::Widened(_) | ClaimOutcome::Narrowed(_) => {
                    self.claims_granted = self.claims_granted.saturating_add(1);
                    self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
                }
                ClaimOutcome::Touched(_) => {
                    self.touched_updates = self.touched_updates.saturating_add(1);
                    self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
                }
                ClaimOutcome::Renewed(_) | ClaimOutcome::Released(_) => {
                    self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
                }
                ClaimOutcome::Swept(swept) => {
                    self.watch_events_emitted = self
                        .watch_events_emitted
                        .saturating_add(u64::try_from(swept.len()).unwrap_or(u64::MAX));
                }
                ClaimOutcome::LivenessEvaluated(eval) => {
                    let count = eval.orphaned.len().saturating_add(eval.reaped.len());
                    self.watch_events_emitted = self
                        .watch_events_emitted
                        .saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
                }
                ClaimOutcome::Conflict(_) => {
                    self.claims_denied = self.claims_denied.saturating_add(1);
                }
                ClaimOutcome::Existing(_)
                | ClaimOutcome::WaiterRegistered(_)
                | ClaimOutcome::Recorded => {}
            },
            Err(_) => {
                self.claims_denied = self.claims_denied.saturating_add(1);
            }
        }
        Ok(())
    }

    fn apply_spec(&mut self, req: &SpecUpdateRequest, now_ms: u64) -> Result<(), String> {
        if self
            .impl_mut()?
            .fleet_set_machine_spec(req, None, SIM_ACTOR, true, now_ms)
            .is_ok()
        {
            self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
            self.refresh_host_drift(&req.machine, now_ms)?;
        }
        Ok(())
    }

    fn apply_status(&mut self, status: MachineObservedStatus, now_ms: u64) -> Result<(), String> {
        let host = status.machine.clone();
        let _ = self.impl_mut()?.fleet_report_machine_status(status, now_ms)?;
        self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
        self.refresh_host_drift(&host, now_ms)?;
        Ok(())
    }

    fn apply_taints(
        &mut self,
        host: &str,
        taints: Vec<MachineTaint>,
        now_ms: u64,
    ) -> Result<(), String> {
        let _ = self
            .impl_mut()?
            .fleet_set_machine_taints(host, taints, None, SIM_ACTOR, true, now_ms)?;
        self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
        Ok(())
    }

    fn apply_pause(&mut self, host: &str, reason: String, now_ms: u64) -> Result<(), String> {
        let drain_deadline_ms = now_ms.saturating_add(DEFAULT_DRAIN_TIMEOUT_MS);
        match self.impl_mut()?.fleet_pause_machine(
            host,
            reason,
            drain_deadline_ms,
            None,
            SIM_ACTOR,
            true,
            now_ms,
        ) {
            Ok(_) => {
                self.pauses_applied = self.pauses_applied.saturating_add(1);
                self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
            }
            Err(err) => {
                if err.contains("fleet_disruption_budget_exceeded") {
                    self.pauses_denied_fdb = self.pauses_denied_fdb.saturating_add(1);
                }
            }
        }
        Ok(())
    }

    fn apply_resume(&mut self, host: &str, now_ms: u64) -> Result<(), String> {
        if self
            .impl_mut()?
            .fleet_resume_machine(host, None, SIM_ACTOR, true, now_ms)
            .is_ok()
        {
            self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
        }
        Ok(())
    }

    fn apply_finalizer(
        &mut self,
        attempt_id: &str,
        cmd: FinalizerCommand,
        now_ms: u64,
    ) -> Result<(), String> {
        let prior = self
            .impl_mut()?
            .fleet_finalizers()?
            .get(attempt_id)
            .cloned()
            .unwrap_or_default();
        let was_terminal = prior.phase.is_terminal();
        let is_force_clear = matches!(cmd, FinalizerCommand::OperatorForceClear { .. });
        if let Ok((next, _, _)) = self
            .impl_mut()?
            .fleet_step_finalizer(attempt_id, cmd, now_ms)
        {
            if is_force_clear {
                self.finalizers_force_cleared = self.finalizers_force_cleared.saturating_add(1);
            }
            if !was_terminal && next.phase.is_terminal() {
                self.finalizers_completed = self.finalizers_completed.saturating_add(1);
            }
            self.watch_events_emitted = self.watch_events_emitted.saturating_add(1);
        }
        Ok(())
    }

    fn apply_admit_work(&mut self, spec: &OperatorWorkSpec, now_ms: u64) -> Result<(), String> {
        let (_, decision, _) = self
            .impl_mut()?
            .admit_operator_work(spec, SIM_ACTOR, now_ms)?;
        if matches!(
            decision,
            kiln_impl_core::AdmissionDecision::Admitted { .. }
                | kiln_impl_core::AdmissionDecision::Superseded { .. }
        ) {
            self.work_admitted_count = self.work_admitted_count.saturating_add(1);
        }
        Ok(())
    }

    fn apply_ci_start(&mut self, request_id: &str) -> Result<(), String> {
        {
            let mut guard = self
                .shared_port
                .lock()
                .map_err(|_| String::from("shared port mutex poisoned"))?;
            guard.active_run_key = Some(request_id.to_owned());
            guard.runs.insert(request_id.to_owned(), PortRunState::default());
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "project_id": SIM_PROJECT_ID,
            "request_id": request_id,
            "source_revision": self.git_revision,
        }))
        .map_err(|err| format!("start run encode failed: {err}"))?;
        let resp = self
            .engine_mut()?
            .api("POST", "/api/runs", &body, Role::Operator)?;
        if resp.status != 201 {
            return Err(format!(
                "engine start run {request_id} failed with {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        let view: serde_json::Value = serde_json::from_slice(&resp.body)
            .map_err(|err| format!("start run response decode failed: {err}"))?;
        let run_id = view
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| String::from("run view missing id"))?
            .to_owned();
        let attempt_id_str = view
            .get("attempt_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| String::from("run view missing attempt_id"))?;
        let attempt_id = AttemptId::new(attempt_id_str).map_err(|err| err.message)?;
        let execution_val = view
            .get("execution")
            .cloned()
            .ok_or_else(|| String::from("run view missing execution"))?;
        let execution: ExternalRef = serde_json::from_value(execution_val)
            .map_err(|err| format!("run view execution decode failed: {err}"))?;
        let source_revision = view
            .get("source_revision")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| String::from("run view missing source_revision"))?
            .to_owned();
        self.ci_handles.insert(
            request_id.to_owned(),
            SqliteRunHandle {
                run_id,
                attempt_id,
                execution,
                source_revision,
                stdout_cursor: 0,
                stderr_cursor: 0,
            },
        );
        self.ci_gate_transitions = self.ci_gate_transitions.saturating_add(1);
        Ok(())
    }

    fn apply_ci_log(
        &mut self,
        request_id: &str,
        stream: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let (run_id, attempt_id, execution, source_revision, cursor) = {
            let handle = self
                .ci_handles
                .get(request_id)
                .ok_or_else(|| format!("sqlite ci handle missing for {request_id}"))?;
            let cursor = if stream == "stdout" {
                handle.stdout_cursor
            } else {
                handle.stderr_cursor
            };
            (
                handle.run_id.clone(),
                handle.attempt_id.clone(),
                handle.execution.clone(),
                handle.source_revision.clone(),
                cursor,
            )
        };
        let payload = serde_json::to_vec(&serde_json::json!({
            "attempt_id": attempt_id,
            "execution": execution,
            "source_revision": source_revision,
            "node_id": "job",
            "stream": stream,
            "cursor": cursor,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            "blake3": blake3::hash(bytes).to_hex().to_string(),
            "truncated": false,
        }))
        .map_err(|err| format!("upload log encode failed: {err}"))?;
        let target = format!("/api/runs/{run_id}/logs");
        let resp = self
            .engine_mut()?
            .api("POST", &target, &payload, Role::Worker)?;
        if resp.status != 200 && resp.status != 201 {
            return Err(format!(
                "engine upload log for {request_id} failed with {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        let chunk_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if let Some(handle) = self.ci_handles.get_mut(request_id) {
            if stream == "stdout" {
                handle.stdout_cursor = handle.stdout_cursor.saturating_add(chunk_len);
            } else {
                handle.stderr_cursor = handle.stderr_cursor.saturating_add(chunk_len);
            }
        }
        self.ci_log_chunks_ingested = self.ci_log_chunks_ingested.saturating_add(1);
        Ok(())
    }

    fn apply_ci_resolve(
        &mut self,
        request_id: &str,
        resolution: CiRunResolution,
    ) -> Result<(), String> {
        let handle = self
            .ci_handles
            .get(request_id)
            .ok_or_else(|| format!("sqlite ci handle missing for resolve {request_id}"))?;
        let run_id = handle.run_id.clone();
        let attempt_id = handle.attempt_id.clone();
        let execution = handle.execution.clone();

        match resolution {
            CiRunResolution::Success | CiRunResolution::DomainFailure => {
                {
                    let mut guard = self
                        .shared_port
                        .lock()
                        .map_err(|_| String::from("shared port mutex poisoned"))?;
                    let entry = guard.runs.entry(request_id.to_owned()).or_default();
                    entry.is_terminal = true;
                    entry.failed = resolution == CiRunResolution::DomainFailure;
                    entry.sequence = entry.sequence.saturating_add(1);
                }
                let _ = self.engine_mut()?.poll()?;
            }
            CiRunResolution::Cancelled => {
                let get_target = format!("/api/runs/{run_id}");
                let view_resp = self
                    .engine_mut()?
                    .api("GET", &get_target, &[], Role::Viewer)?;
                if view_resp.status != 200 {
                    return Err(format!(
                        "engine get run before cancel failed with {}",
                        view_resp.status
                    ));
                }
                let view: serde_json::Value = serde_json::from_slice(&view_resp.body)
                    .map_err(|err| format!("get run decode failed: {err}"))?;
                let expected_revision = view
                    .get("revision")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| String::from("run view missing revision"))?;
                let expected_sequence = view
                    .get("sequence")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| String::from("run view missing sequence"))?;
                let ctrl_body = serde_json::to_vec(&serde_json::json!({
                    "request_id": format!("cancel-{request_id}"),
                    "attempt_id": attempt_id,
                    "expected_revision": expected_revision,
                    "expected_sequence": expected_sequence,
                    "execution": execution,
                    "action": "cancel",
                }))
                .map_err(|err| format!("control request encode failed: {err}"))?;
                let ctrl_target = format!("/api/runs/{run_id}/control");
                let ctrl_resp = self.engine_mut()?.api(
                    "POST",
                    &ctrl_target,
                    &ctrl_body,
                    Role::Operator,
                )?;
                if ctrl_resp.status != 200 {
                    return Err(format!(
                        "engine cancel run {request_id} failed with {}: {}",
                        ctrl_resp.status,
                        String::from_utf8_lossy(&ctrl_resp.body)
                    ));
                }
            }
        }
        self.ci_gate_transitions = self.ci_gate_transitions.saturating_add(1);
        Ok(())
    }

    fn refresh_all_drift(&mut self, now_ms: u64) -> Result<(), String> {
        let hosts = self.hosts.clone();
        for host in &hosts {
            self.refresh_host_drift(host, now_ms)?;
        }
        Ok(())
    }

    fn refresh_host_drift(&mut self, host: &str, now_ms: u64) -> Result<(), String> {
        let reports = self.impl_mut()?.fleet_machine_drift(
            &[host.to_owned()],
            DEFAULT_STATUS_STALE_AFTER_MS,
            now_ms,
        )?;
        let current = reports
            .get(host)
            .map_or(MachineDriftState::Unknown {
                reason: String::from("missing"),
            }, |r| r.drift.clone());
        let changed = self
            .last_drift_states
            .get(host)
            .is_some_and(|prev| prev != &current);
        if changed || !self.last_drift_states.contains_key(host) {
            if changed {
                self.drift_transitions = self.drift_transitions.saturating_add(1);
            }
            self.last_drift_states.insert(host.to_owned(), current);
        }
        Ok(())
    }

    /// Close both SQLite databases, optionally inject a real SQLite state corruption
    /// directly on disk, reopen both `Implementer` and `Engine` from SQLite, and
    /// extract the complete canonical snapshot purely from the reopened databases.
    fn reopen_and_finish(
        mut self,
        now_ms: u64,
        fault: SqliteFaultInjection,
    ) -> Result<BackendRunResult, String> {
        // Close connections cleanly so WAL state is readable and fault injection hits disk.
        self.implementer = None;
        self.engine = None;

        if fault != SqliteFaultInjection::None {
            inject_sqlite_fault(
                &self.impl_db_path,
                &self.service_profile.state_directory.join("service.sqlite"),
                fault,
            )?;
        }

        let mut implementer = Implementer::open_wal(&self.impl_db_path, self.enrollment.clone())?;
        let mut engine = open_engine_with_port(&self.service_profile, Arc::clone(&self.shared_port))?;
        self.sqlite_reopens = self.sqlite_reopens.saturating_add(1);

        let fleet_snap = implementer.fleet_snapshot(now_ms)?;
        let fleet = fleet_snap.fleet;
        let mut admitted_work_ids: Vec<String> = fleet_snap
            .work
            .current()
            .filter_map(|work| work.identity().ok().map(|id| id.as_str().to_owned()))
            .collect();
        admitted_work_ids.sort();

        // Reconstruct a SimWorld from the reopened SQLite FleetState and verify invariants.
        let mut reconstructed = SimWorld::new(&SimConfig {
            seed: self.seed,
            steps: self.steps_executed,
            hosts: self.hosts.clone(),
            initial_time_ms: now_ms,
            max_step_advance_ms: 0,
            watch_ring_capacity: self.watch_ring_capacity,
            fdb_max_unavailable: 1,
        });
        reconstructed.now_ms = now_ms;
        reconstructed.steps_executed = self.steps_executed;
        reconstructed.claims = fleet.claims.clone();
        reconstructed.specs = fleet.machine_specs.clone();
        reconstructed.observed = fleet.machine_statuses.clone();
        reconstructed.pauses = normalize_pauses(&fleet.machine_pauses, &self.hosts);
        reconstructed.taints = fleet.machine_taints.clone();
        reconstructed.budgets = fleet.disruption_budgets.clone();
        reconstructed.finalizers = fleet.finalizers.clone();
        reconstructed.claims_granted = self.claims_granted;
        reconstructed.claims_denied = self.claims_denied;
        reconstructed.pauses_applied = self.pauses_applied;
        reconstructed.pauses_denied_fdb = self.pauses_denied_fdb;
        reconstructed.drift_transitions = self.drift_transitions;
        reconstructed.finalizers_completed = self.finalizers_completed;
        reconstructed.finalizers_force_cleared = self.finalizers_force_cleared;
        reconstructed.watch_events_emitted = self.watch_events_emitted;
        reconstructed.invariants_checked = self.invariants_checked;

        if fault == SqliteFaultInjection::None {
            check_invariants(&reconstructed)
                .map_err(|err| format!("sqlite reopened invariant failure: {err}"))?;
        }

        // Read all CI runs and retained logs back from the reopened SQLite Engine.
        let mut ci_runs = BTreeMap::new();
        for (req_id, handle) in &self.ci_handles {
            let run_target = format!("/api/runs/{}", handle.run_id);
            let run_resp = engine.api("GET", &run_target, &[], Role::Viewer)?;
            if run_resp.status != 200 {
                return Err(format!(
                    "reopened engine GET {run_target} failed with {}",
                    run_resp.status
                ));
            }
            let view: serde_json::Value = serde_json::from_slice(&run_resp.body)
                .map_err(|err| format!("reopened run view decode failed: {err}"))?;
            let phase = view
                .get("phase")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| String::from("reopened run missing phase"))?
                .to_owned();
            let outcome: CiOutcome = serde_json::from_value(
                view.get("outcome")
                    .cloned()
                    .ok_or_else(|| String::from("reopened run missing outcome"))?,
            )
            .map_err(|err| format!("reopened run outcome decode failed: {err}"))?;
            let node_state: WorkflowNodeState = serde_json::from_value(
                view.get("nodes")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|nodes| nodes.first())
                    .and_then(|node| node.get("state"))
                    .cloned()
                    .ok_or_else(|| String::from("reopened run missing node state"))?,
            )
            .map_err(|err| format!("reopened run node state decode failed: {err}"))?;

            let (stdout_bytes, stdout_blake3) =
                read_engine_log_stream(&mut engine, &handle.run_id, "stdout")?;
            let (stderr_bytes, stderr_blake3) =
                read_engine_log_stream(&mut engine, &handle.run_id, "stderr")?;

            ci_runs.insert(
                req_id.clone(),
                NormalizedCiRun {
                    request_id: req_id.clone(),
                    phase,
                    outcome,
                    node_state,
                    stdout_bytes,
                    stdout_blake3,
                    stderr_bytes,
                    stderr_blake3,
                },
            );
        }

        let snapshot = CanonicalBackendSnapshot {
            claims: fleet.claims,
            specs: fleet.machine_specs,
            observed: fleet.machine_statuses,
            pauses: normalize_pauses(&fleet.machine_pauses, &self.hosts),
            taints: normalize_taints(&fleet.machine_taints),
            budgets: fleet.disruption_budgets,
            finalizers: fleet.finalizers,
            admitted_work_ids,
            ci_runs,
            touched_updates: self.touched_updates,
            work_admitted_count: self.work_admitted_count,
            ci_log_chunks_ingested: self.ci_log_chunks_ingested,
            ci_gate_transitions: self.ci_gate_transitions,
            sqlite_reopens: self.sqlite_reopens,
        };
        let digest = compute_canonical_digest(&reconstructed, &snapshot)?;
        let report = SimReport {
            seed: self.seed,
            steps_executed: self.steps_executed,
            claims_granted: self.claims_granted,
            claims_denied: self.claims_denied,
            pauses_applied: self.pauses_applied,
            pauses_denied_fdb: self.pauses_denied_fdb,
            drift_transitions: self.drift_transitions,
            finalizers_completed: self.finalizers_completed,
            finalizers_force_cleared: self.finalizers_force_cleared,
            watch_events_emitted: self.watch_events_emitted,
            invariants_checked: self.invariants_checked,
            final_digest_hex: digest,
        };
        Ok(BackendRunResult { report, snapshot })
    }
}

/// Run the full deterministic seeded workload against BOTH Backend A (pure reference
/// `SimWorld` + `kiln_fleet_core` + `kiln_impl_core` + `kiln_ci_core`) and Backend B
/// (real SQLite WAL `kiln_implementer::Implementer` + real SQLite `kiln_web_service::engine::Engine`
/// with mid-run and final close/reopen).
pub(crate) fn run_paired_backends(
    config: &SimConfig,
    fault: SqliteFaultInjection,
) -> Result<(BackendRunResult, BackendRunResult), String> {
    let enrollment = default_enrollment();
    let mut pure = PureReferenceBackend::new(config, enrollment.clone());
    let mut sqlite = RealSqliteBackend::open_fresh(config, enrollment)?;

    let mut rng = SimRng::new(config.seed);
    let mut now_ms = config.initial_time_ms;
    let mut next_attempt_seq: u64 = 1;
    let mut next_work_seq: u64 = 1;

    // Initial invariant check at step 0.
    check_invariants(&pure.world).map_err(|err| format!("step 0 invariant failure: {err}"))?;
    pure.world.invariants_checked = pure.world.invariants_checked.saturating_add(1);
    sqlite.invariants_checked = sqlite.invariants_checked.saturating_add(1);

    // Seed guaranteed coverage of claims + touched + finalizers + work + CI runs/logs/gates
    // even for short step counts, then run the full seeded chaos schedule.
    seed_baseline_coverage(config, &mut pure, &mut sqlite, &mut now_ms, &mut next_attempt_seq, &mut next_work_seq)?;

    let reopen_step = (config.steps / 2).max(1);
    let mut did_mid_reopen = false;

    for step in 1..=config.steps {
        pure.world.steps_executed = step;
        sqlite.steps_executed = step;

        if config.max_step_advance_ms > 0 {
            let delta = if rng.chance(1, 10) {
                config.max_step_advance_ms
            } else {
                rng.next_range_u64(1, config.max_step_advance_ms)
            };
            now_ms = now_ms.saturating_add(delta);
        }
        pure.world.now_ms = now_ms;

        if !did_mid_reopen && step == reopen_step {
            sqlite.close_and_reopen()?;
            did_mid_reopen = true;
        }

        let roll = rng.next_usize(100);
        if roll < 22 {
            step_claim_acquire(&mut pure, &mut sqlite, &mut rng, now_ms)?;
        } else if roll < 46 {
            step_claim_mutate(&mut pure, &mut sqlite, &mut rng, now_ms)?;
        } else if roll < 60 {
            step_spec_update(&mut pure, &mut sqlite, &mut rng, now_ms)?;
        } else if roll < 72 {
            step_observed_status(&mut pure, &mut sqlite, &mut rng, now_ms)?;
        } else if roll < 86 {
            step_pause_and_taints(&mut pure, &mut sqlite, &mut rng, now_ms)?;
        } else if roll < 96 {
            step_finalizer(&mut pure, &mut sqlite, &mut rng, now_ms, &mut next_attempt_seq)?;
        } else if next_work_seq <= 4 {
            step_admit_work(&mut pure, &mut sqlite, config.seed, now_ms, &mut next_work_seq)?;
        } else {
            step_claim_mutate(&mut pure, &mut sqlite, &mut rng, now_ms)?;
        }

        pure.refresh_all_drift(now_ms);
        sqlite.refresh_all_drift(now_ms)?;

        check_invariants(&pure.world)
            .map_err(|err| format!("pure invariant failure at step {step}: {err}"))?;
        pure.world.invariants_checked = pure.world.invariants_checked.saturating_add(1);
        sqlite.invariants_checked = sqlite.invariants_checked.saturating_add(1);
        for (host, spec) in &pure.world.specs {
            pure.world
                .last_spec_generations
                .insert(host.clone(), spec.spec_generation);
        }
        pure.world.last_watch_head_rv = pure.world.watch.head_rv();
    }

    // Complete a third CI run (cancelled via workflow control API) AFTER mid-run SQLite reopen.
    let cancel_req = format!("diff-run-{:08x}-cancel", config.seed & 0xFFFF_FFFF);
    pure.apply_ci_start(&cancel_req)?;
    sqlite.apply_ci_start(&cancel_req)?;
    let cancel_log = format!("seed={:#x} pre-cancel stdout line\n", config.seed);
    pure.apply_ci_log(&cancel_req, "stdout", cancel_log.as_bytes())?;
    sqlite.apply_ci_log(&cancel_req, "stdout", cancel_log.as_bytes())?;
    pure.apply_ci_resolve(&cancel_req, CiRunResolution::Cancelled)?;
    sqlite.apply_ci_resolve(&cancel_req, CiRunResolution::Cancelled)?;

    // Ensure at least one mid-run reopen happened even if `config.steps == 0`.
    if !did_mid_reopen {
        sqlite.close_and_reopen()?;
    }

    let sqlite_result = sqlite.reopen_and_finish(now_ms, fault)?;
    let pure_result = pure.finish(sqlite_result.snapshot.sqlite_reopens)?;
    Ok((pure_result, sqlite_result))
}

fn seed_baseline_coverage(
    config: &SimConfig,
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    now_ms: &mut u64,
    next_attempt_seq: &mut u64,
    next_work_seq: &mut u64,
) -> Result<(), String> {
    // 1. Guaranteed claim grant + ReportTouched + Renew so touched updates are always covered.
    let baseline_scope = parse_scope(SIM_REPO, "crates/kiln-sim")
        .map_err(|err| format!("baseline scope parse failed: {}", err.message))?;
    let holder = FleetAgent {
        tool: String::from("omp"),
        host: String::from("britton-desktop"),
        session: format!("diff-seed-{:08x}", config.seed & 0xFFFF_FFFF),
    };
    let acquire = ClaimCommand::Acquire {
        scope: baseline_scope.clone(),
        holder,
        purpose: String::from("diff-baseline-claim"),
        lease_ms: default_lease_for(&baseline_scope),
        attempt: None,
    };
    pure.apply_claim(acquire.clone(), *now_ms)?;
    sqlite.apply_claim(acquire, *now_ms)?;

    let first_claim = pure.world.claims.live(*now_ms).next().cloned();
    if let Some(claim) = first_claim {
        let touch_cmd = ClaimCommand::ReportTouched {
            identity: claim.identity.clone(),
            fence: claim.fence,
            files: vec![
                String::from("crates/kiln-sim/src/diff.rs"),
                String::from("crates/kiln-sim/src/diff_sqlite.rs"),
            ],
            pinned: vec![String::from("crates/kiln-sim")],
        };
        pure.apply_claim(touch_cmd.clone(), *now_ms)?;
        sqlite.apply_claim(touch_cmd, *now_ms)?;
    }

    // 2. Guaranteed finalizer lifecycle (Attach -> RequestFinish -> Complete).
    let attempt_id = format!("attempt-{:04}", *next_attempt_seq);
    *next_attempt_seq = next_attempt_seq.saturating_add(1);
    let attach = FinalizerCommand::Attach {
        key: FinalizerKey::ClaimReleased,
    };
    pure.apply_finalizer(&attempt_id, attach.clone(), *now_ms);
    sqlite.apply_finalizer(&attempt_id, attach, *now_ms)?;

    // 3. Guaranteed operator work admission into SQLite Implementer vs pure WorkLedger.
    step_admit_work(pure, sqlite, config.seed, *now_ms, next_work_seq)?;

    // 4. Guaranteed CI runs with log chunks and workflow gate transitions (Success + DomainFailure).
    let pass_req = format!("diff-run-{:08x}-pass", config.seed & 0xFFFF_FFFF);
    pure.apply_ci_start(&pass_req)?;
    sqlite.apply_ci_start(&pass_req)?;
    let stdout_chunk_1 = format!("seed={:#x} step=compile ok\n", config.seed);
    let stdout_chunk_2 = format!("seed={:#x} step=test passed=100%\n", config.seed);
    let stderr_chunk = format!("seed={:#x} warn=none\n", config.seed);
    pure.apply_ci_log(&pass_req, "stdout", stdout_chunk_1.as_bytes())?;
    sqlite.apply_ci_log(&pass_req, "stdout", stdout_chunk_1.as_bytes())?;
    pure.apply_ci_log(&pass_req, "stdout", stdout_chunk_2.as_bytes())?;
    sqlite.apply_ci_log(&pass_req, "stdout", stdout_chunk_2.as_bytes())?;
    pure.apply_ci_log(&pass_req, "stderr", stderr_chunk.as_bytes())?;
    sqlite.apply_ci_log(&pass_req, "stderr", stderr_chunk.as_bytes())?;
    pure.apply_ci_resolve(&pass_req, CiRunResolution::Success)?;
    sqlite.apply_ci_resolve(&pass_req, CiRunResolution::Success)?;

    let fail_req = format!("diff-run-{:08x}-fail", config.seed & 0xFFFF_FFFF);
    pure.apply_ci_start(&fail_req)?;
    sqlite.apply_ci_start(&fail_req)?;
    let fail_log = format!("seed={:#x} gate=domain-failure\n", config.seed);
    pure.apply_ci_log(&fail_req, "stderr", fail_log.as_bytes())?;
    sqlite.apply_ci_log(&fail_req, "stderr", fail_log.as_bytes())?;
    pure.apply_ci_resolve(&fail_req, CiRunResolution::DomainFailure)?;
    sqlite.apply_ci_resolve(&fail_req, CiRunResolution::DomainFailure)?;

    Ok(())
}

fn pick_agent(rng: &mut SimRng) -> FleetAgent {
    match rng.next_usize(3) {
        0 => FleetAgent {
            tool: String::from("omp"),
            host: String::from("britton-desktop"),
            session: String::from("sim-sess-1"),
        },
        1 => FleetAgent {
            tool: String::from("codex"),
            host: String::from("aspen1"),
            session: String::from("sim-sess-2"),
        },
        _ => FleetAgent {
            tool: String::from("antigravity"),
            host: String::from("aspen2"),
            session: String::from("sim-sess-3"),
        },
    }
}

fn pick_scope(hosts: &[String], rng: &mut SimRng) -> Option<FleetScope> {
    let repo_paths = [
        ".",
        "crates",
        "crates/kiln-fleet-core",
        "crates/kiln-sim",
        "docs",
    ];
    let pick_machine = !hosts.is_empty() && rng.chance(1, 3);
    if pick_machine {
        let host = hosts.get(rng.next_usize(hosts.len()))?;
        let path = if rng.chance(1, 2) {
            "system"
        } else {
            "kiln.service"
        };
        parse_scope(host, path).ok()
    } else {
        let path = repo_paths
            .get(rng.next_usize(repo_paths.len()))
            .copied()
            .unwrap_or(".");
        parse_scope(SIM_REPO, path).ok()
    }
}

fn step_claim_acquire(
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    rng: &mut SimRng,
    now_ms: u64,
) -> Result<(), String> {
    let Some(scope) = pick_scope(&pure.world.hosts, rng) else {
        return Ok(());
    };
    let holder = pick_agent(rng);
    let max_lease = max_lease_for(&scope);
    let default_lease = default_lease_for(&scope);
    let lease_ms = if rng.chance(1, 2) {
        MIN_CLAIM_LEASE_MS
    } else {
        rng.next_range_u64(MIN_CLAIM_LEASE_MS, default_lease.min(max_lease))
    };
    let cmd = ClaimCommand::Acquire {
        scope,
        holder,
        purpose: String::from("sim-diff-work"),
        lease_ms,
        attempt: None,
    };
    pure.apply_claim(cmd.clone(), now_ms)?;
    sqlite.apply_claim(cmd, now_ms)
}

fn step_claim_mutate(
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    rng: &mut SimRng,
    now_ms: u64,
) -> Result<(), String> {
    if pure.world.claims.claims.is_empty() || rng.chance(1, 5) {
        pure.apply_claim(ClaimCommand::Sweep, now_ms)?;
        return sqlite.apply_claim(ClaimCommand::Sweep, now_ms);
    }

    let live_ids: Vec<ContentId> = pure
        .world
        .claims
        .live(now_ms)
        .map(|claim| claim.identity.clone())
        .collect();
    if live_ids.is_empty() {
        pure.apply_claim(ClaimCommand::Sweep, now_ms)?;
        return sqlite.apply_claim(ClaimCommand::Sweep, now_ms);
    }

    let Some(target_id) = live_ids.get(rng.next_usize(live_ids.len())).cloned() else {
        return Ok(());
    };
    let Some(claim) = pure.world.claims.claims.get(&target_id).cloned() else {
        return Ok(());
    };

    // Stale fence fault injection: both backends must reject identically.
    let fence = if rng.chance(1, 4) {
        claim.fence.saturating_add(99)
    } else {
        claim.fence
    };

    let cmd = match rng.next_usize(5) {
        0 => ClaimCommand::Renew {
            identity: target_id,
            fence,
            lease_ms: default_lease_for(&claim.scope),
        },
        1 => ClaimCommand::Release {
            identity: target_id,
            fence,
            note: String::from("sim-diff-release"),
        },
        2 => {
            let touched_prefix = match &claim.scope.path {
                kiln_fleet_core::scope::ScopePath::Whole => "crates/kiln-sim",
                kiln_fleet_core::scope::ScopePath::Path(path) => path.as_str(),
            };
            let touched_file = format!("{touched_prefix}/file_{:02}.rs", rng.next_usize(8));
            ClaimCommand::ReportTouched {
                identity: target_id,
                fence,
                files: vec![touched_file],
                pinned: Vec::new(),
            }
        }
        3 => {
            if let Ok(whole_repo) = parse_scope(SIM_REPO, ".")
                && contains_scope(&whole_repo, &claim.scope)
                && whole_repo != claim.scope
            {
                ClaimCommand::Widen {
                    identity: target_id,
                    fence,
                    new_scope: whole_repo,
                    lease_ms: default_lease_for(&claim.scope),
                }
            } else {
                ClaimCommand::Renew {
                    identity: target_id,
                    fence,
                    lease_ms: default_lease_for(&claim.scope),
                }
            }
        }
        _ => {
            if let Ok(narrow_scope) = parse_scope(SIM_REPO, "crates/kiln-sim")
                && contains_scope(&claim.scope, &narrow_scope)
                && narrow_scope != claim.scope
            {
                ClaimCommand::Narrow {
                    identity: target_id,
                    fence,
                    new_scope: narrow_scope,
                }
            } else {
                ClaimCommand::Release {
                    identity: target_id,
                    fence,
                    note: String::from("sim-diff-release"),
                }
            }
        }
    };

    pure.apply_claim(cmd.clone(), now_ms)?;
    sqlite.apply_claim(cmd, now_ms)
}

fn step_spec_update(
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    rng: &mut SimRng,
    now_ms: u64,
) -> Result<(), String> {
    let Some(host) = pure
        .world
        .hosts
        .get(rng.next_usize(pure.world.hosts.len().max(1)))
        .cloned()
    else {
        return Ok(());
    };
    let actual_gen = pure
        .world
        .specs
        .get(&host)
        .map_or(0, |spec| spec.spec_generation);
    let expected_generation = if actual_gen > 0 && rng.chance(1, 5) {
        Some(actual_gen.saturating_sub(1))
    } else {
        Some(actual_gen)
    };
    let rev_suffix = rng.next_u64() & 0xffff;
    let req = SpecUpdateRequest {
        machine: host.clone(),
        target_rev: format!("rev-{rev_suffix:04x}"),
        target_flake_ref: format!("github:OnixResearch/onix-core#{host}"),
        expected_generation,
    };
    pure.apply_spec(&req, now_ms);
    sqlite.apply_spec(&req, now_ms)
}

fn step_observed_status(
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    rng: &mut SimRng,
    now_ms: u64,
) -> Result<(), String> {
    let Some(host) = pure
        .world
        .hosts
        .get(rng.next_usize(pure.world.hosts.len().max(1)))
        .cloned()
    else {
        return Ok(());
    };
    let (target_rev, spec_gen) = match pure.world.specs.get(&host) {
        Some(spec) => (spec.target_rev.clone(), spec.spec_generation),
        None => (String::from("rev-0000"), 0),
    };
    let inject_degraded = rng.chance(1, 4);
    let report_drifted = !inject_degraded && rng.chance(1, 3);
    let (obs_rev, obs_gen) = if report_drifted {
        (Some(String::from("rev-old")), spec_gen.saturating_sub(1))
    } else {
        (Some(target_rev), spec_gen)
    };

    let mut status = pure
        .world
        .observed
        .get(&host)
        .cloned()
        .unwrap_or_else(|| MachineObservedStatus {
            machine: host.clone(),
            observed_rev: obs_rev.clone(),
            observed_generation: obs_gen,
            system_path: Some(format!(
                "/nix/store/00000000000000000000000000000000-nixos-{host}"
            )),
            conditions: Vec::new(),
            reported_ms: now_ms,
        });
    status.observed_rev = obs_rev;
    status.observed_generation = obs_gen;
    status.reported_ms = now_ms;

    let _ = upsert_condition(
        &mut status,
        MachineCondition {
            kind: MachineConditionKind::Ready,
            status: if inject_degraded {
                ConditionStatus::False
            } else {
                ConditionStatus::True
            },
            observed_generation: obs_gen,
            reason: String::from(if inject_degraded {
                "unit failed"
            } else {
                "ready"
            }),
            updated_ms: now_ms,
        },
    );
    let _ = upsert_condition(
        &mut status,
        MachineCondition {
            kind: MachineConditionKind::Degraded,
            status: if inject_degraded {
                ConditionStatus::True
            } else {
                ConditionStatus::False
            },
            observed_generation: obs_gen,
            reason: String::from(if inject_degraded {
                "smoke check failed"
            } else {
                "healthy"
            }),
            updated_ms: now_ms,
        },
    );
    let _ = upsert_condition(
        &mut status,
        MachineCondition {
            kind: MachineConditionKind::SmokePassed,
            status: if inject_degraded && rng.chance(1, 2) {
                ConditionStatus::False
            } else {
                ConditionStatus::True
            },
            observed_generation: obs_gen,
            reason: String::from(if inject_degraded {
                "smoke probe error"
            } else {
                "smoke ok"
            }),
            updated_ms: now_ms,
        },
    );

    pure.apply_status(status.clone(), now_ms);
    sqlite.apply_status(status, now_ms)
}

fn step_pause_and_taints(
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    rng: &mut SimRng,
    now_ms: u64,
) -> Result<(), String> {
    let Some(host) = pure
        .world
        .hosts
        .get(rng.next_usize(pure.world.hosts.len().max(1)))
        .cloned()
    else {
        return Ok(());
    };
    let cpu_pct = Some(u8::try_from(rng.next_range_u64(50, 99)).unwrap_or(95));
    let mem_pct = Some(u8::try_from(rng.next_range_u64(50, 99)).unwrap_or(95));
    let taints = synthesize_pressure_taints(
        cpu_pct,
        mem_pct,
        DEFAULT_CPU_SHED_PCT,
        DEFAULT_MEMORY_SHED_PCT,
    );
    pure.apply_taints(&host, taints.clone(), now_ms);
    sqlite.apply_taints(&host, taints, now_ms)?;

    let is_paused = matches!(
        pure.world.pauses.get(&host),
        Some(PauseState::Paused { .. })
    );
    if !is_paused && rng.chance(3, 4) {
        let reason = String::from("sim-diff-rolling-deploy");
        pure.apply_pause(&host, reason.clone(), now_ms);
        sqlite.apply_pause(&host, reason, now_ms)?;
    } else if is_paused {
        pure.apply_resume(&host, now_ms);
        sqlite.apply_resume(&host, now_ms)?;
    }
    Ok(())
}

fn step_finalizer(
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    rng: &mut SimRng,
    now_ms: u64,
    next_attempt_seq: &mut u64,
) -> Result<(), String> {
    let active_ids: Vec<String> = pure
        .world
        .finalizers
        .iter()
        .filter(|(_, state)| !state.phase.is_terminal())
        .map(|(id, _)| id.clone())
        .collect();

    if active_ids.is_empty() || (active_ids.len() < 3 && rng.chance(1, 3)) {
        let seq = *next_attempt_seq;
        *next_attempt_seq = next_attempt_seq.saturating_add(1);
        let attempt_id = format!("attempt-{seq:04}");
        let key_count = rng.next_usize(3).saturating_add(1);
        for offset in 0..key_count {
            if let Some(&key) = FinalizerKey::ALL.get(offset % FinalizerKey::ALL.len()) {
                let cmd = FinalizerCommand::Attach { key };
                pure.apply_finalizer(&attempt_id, cmd.clone(), now_ms);
                sqlite.apply_finalizer(&attempt_id, cmd, now_ms)?;
            }
        }
        return Ok(());
    }

    let Some(attempt_id) = active_ids
        .get(rng.next_usize(active_ids.len()))
        .cloned()
    else {
        return Ok(());
    };
    let Some(state) = pure.world.finalizers.get(&attempt_id).cloned() else {
        return Ok(());
    };

    let cmd = match &state.phase {
        AttemptLifecyclePhase::Running => {
            if state.pending.is_empty() || rng.chance(3, 4) {
                let target = match rng.next_usize(3) {
                    0 => TargetOutcome::Succeeded,
                    1 => TargetOutcome::Failed,
                    _ => TargetOutcome::Cancelled,
                };
                FinalizerCommand::RequestFinish { target, now_ms }
            } else {
                let key = FinalizerKey::ALL
                    .get(rng.next_usize(FinalizerKey::ALL.len()))
                    .copied()
                    .unwrap_or(FinalizerKey::ClaimReleased);
                FinalizerCommand::Attach { key }
            }
        }
        AttemptLifecyclePhase::Terminating { .. } => {
            let Some(&key) = state.pending.iter().next() else {
                return Ok(());
            };
            if rng.chance(2, 5) {
                FinalizerCommand::FailAttempt {
                    key,
                    error: String::from("simulated cleanup timeout"),
                    now_ms,
                }
            } else if rng.chance(1, 5) {
                FinalizerCommand::OperatorForceClear {
                    key,
                    operator: String::from(SIM_ACTOR),
                    reason: String::from("sim operator force-clear"),
                    now_ms,
                }
            } else {
                FinalizerCommand::Complete { key, now_ms }
            }
        }
        AttemptLifecyclePhase::FinalizerStuck { stuck_key, .. } => {
            if rng.chance(3, 4) {
                FinalizerCommand::OperatorForceClear {
                    key: *stuck_key,
                    operator: String::from(SIM_ACTOR),
                    reason: String::from("sim unstuck force-clear"),
                    now_ms,
                }
            } else {
                FinalizerCommand::Complete {
                    key: *stuck_key,
                    now_ms,
                }
            }
        }
        AttemptLifecyclePhase::Terminal { .. } => return Ok(()),
    };

    pure.apply_finalizer(&attempt_id, cmd.clone(), now_ms);
    sqlite.apply_finalizer(&attempt_id, cmd, now_ms)
}

fn step_admit_work(
    pure: &mut PureReferenceBackend,
    sqlite: &mut RealSqliteBackend,
    seed: u64,
    now_ms: u64,
    next_work_seq: &mut u64,
) -> Result<(), String> {
    let seq = *next_work_seq;
    *next_work_seq = next_work_seq.saturating_add(1);
    let spec = OperatorWorkSpec {
        repository: String::from(SIM_REPO),
        title: format!("diff-work-{seed:08x}-{seq}"),
        requested_outcome: format!("verify sqlite parity item {seq} for seed {seed:#x}"),
        priority: u16::try_from((seq % 10).saturating_add(1)).unwrap_or(5),
        permitted_paths: vec![format!("work-items/item-{seq}")],
        interactive: seq % 2 == 1,
        budget_attempts: 2,
    };
    pure.apply_admit_work(&spec)?;
    sqlite.apply_admit_work(&spec, now_ms)
}

fn default_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from([String::from(SIM_REPO)]),
        actors: BTreeSet::from([String::from(SIM_ACTOR)]),
    }
}

fn build_operator_work(spec: &OperatorWorkSpec) -> Result<ImplementationWork, String> {
    let mut hasher = blake3::Hasher::new();
    for field in [
        OPERATOR_WORK_IDENTITY_DOMAIN,
        spec.repository.as_str(),
        spec.title.as_str(),
        spec.requested_outcome.as_str(),
    ] {
        let len = u32::try_from(field.len()).unwrap_or(u32::MAX);
        hasher.update(&len.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    let native_id = hasher.finalize().to_hex().to_string();
    let source_version = ContentId::from_blake3_hex(&native_id)
        .map_err(|err| format!("source version invalid: {}", err.message))?;
    let source_ref = SourceRef {
        kind: WorkSourceKind::CairnArtifact,
        source: ExternalRef::new("kiln", "operator_work", &native_id)
            .map_err(|err| format!("source ref invalid: {}", err.message))?,
        native_id,
        version: source_version,
    };
    let mut permitted_effects = BTreeSet::from([String::from("write_source")]);
    if spec.interactive {
        permitted_effects.insert(String::from(INTERACTIVE_AGENT_EFFECT));
    }
    let project = spec
        .repository
        .rsplit('/')
        .find(|segment| !segment.is_empty())
        .unwrap_or(&spec.repository)
        .chars()
        .take(100)
        .collect();
    let verification_hex = blake3::hash(b"kiln.operator.verification-profile.v1")
        .to_hex()
        .to_string();
    let verification_profile = ContentId::from_blake3_hex(verification_hex)
        .map_err(|err| format!("verification profile invalid: {}", err.message))?;
    let priority = u8::try_from(spec.priority).map_err(|_| String::from("priority out of range"))?;
    let attempts =
        u8::try_from(spec.budget_attempts).map_err(|_| String::from("budget out of range"))?;

    Ok(ImplementationWork {
        schema: String::from(IMPLEMENTATION_WORK_SCHEMA),
        revision: 1,
        actor: String::from(SIM_ACTOR),
        repository: spec.repository.clone(),
        project,
        base: None,
        title: spec.title.clone(),
        requested_outcome: spec.requested_outcome.clone(),
        acceptance: vec![AcceptanceObligation {
            id: String::from("operator_outcome"),
            statement: spec.requested_outcome.clone(),
        }],
        dependencies: Vec::new(),
        permitted_paths: spec.permitted_paths.clone(),
        permitted_effects,
        verification_profile,
        budget: WorkBudget {
            attempts,
            minutes_per_attempt: OPERATOR_WORK_MINUTES_PER_ATTEMPT,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority,
        aliases: vec![source_ref],
    })
}

fn init_engine_fixture(root: &Path) -> Result<(ServiceProfile, String), String> {
    let repository_path = root.join("repository");
    let repository = git2::Repository::init(&repository_path)
        .map_err(|err| format!("git init fixture repo failed: {err}"))?;
    std::fs::write(
        repository_path.join("source.txt"),
        b"kiln differential sqlite fixture\n",
    )
    .map_err(|err| format!("write fixture source failed: {err}"))?;
    let mut index = repository
        .index()
        .map_err(|err| format!("git index failed: {err}"))?;
    index
        .add_path(Path::new("source.txt"))
        .map_err(|err| format!("git add_path failed: {err}"))?;
    let tree_id = index
        .write_tree()
        .map_err(|err| format!("git write_tree failed: {err}"))?;
    let tree = repository
        .find_tree(tree_id)
        .map_err(|err| format!("git find_tree failed: {err}"))?;
    let fixed_time = git2::Time::new(1_800_000_000, 0);
    let signature = git2::Signature::new("kiln-sim", "sim@example.invalid", &fixed_time)
        .map_err(|err| format!("git signature failed: {err}"))?;
    let revision = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            "kiln-sim differential fixture commit",
            &tree,
            &[],
        )
        .map_err(|err| format!("git commit failed: {err}"))?;

    let profile_val = serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "kiln-sim-diff",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {
            "certificate_path": root.join("cert.pem"),
            "private_key_path": root.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": root.join("operator.token"),
        "worker_token_file": root.join("worker.token"),
        "state_directory": root.join("engine-state"),
        "projects": [{
            "id": SIM_PROJECT_ID,
            "label": "Differential Fixture",
            "repository_path": repository_path,
            "reference": "refs/heads/main",
            "source_limits": {
                "max_entries": 32,
                "max_path_bytes": 1024,
                "max_file_bytes": 4096,
                "max_total_bytes": 16384
            },
            "workflow": {
                "socket_path": root.join("lattice.sock"),
                "allowed_user_ids": [1000],
                "transport_limits": {
                    "maximum_frame_bytes": 1_048_576,
                    "maximum_log_bytes": 65536,
                    "maximum_connections": 4,
                    "read_deadline_milliseconds": 1000,
                    "write_deadline_milliseconds": 1000
                },
                "adapter_limits": {
                    "maximum_request_bytes": 1_048_576,
                    "maximum_response_bytes": 1_048_576
                },
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{
                    "id": "job",
                    "kind": "test",
                    "effect_class": "test",
                    "adapter_kind": "local",
                    "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {
                    "max_nodes": 8,
                    "max_edges": 16,
                    "max_log_references": 32,
                    "max_log_read_bytes": 4096,
                    "max_total_log_bytes": 65536
                }
            }
        }],
        "bounds": {
            "max_request_bytes": 16384,
            "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096,
            "max_connections": 4,
            "timeout_seconds": 2,
            "poll_interval_ms": 10,
            "max_projects": 2,
            "max_runs": CI_MAX_RUNS,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096,
            "max_requests": 64,
            "max_events_per_run": 8,
            "max_state_bytes": 1_048_576
        }
    });
    let profile: ServiceProfile = serde_json::from_value(profile_val)
        .map_err(|err| format!("service profile decode failed: {err}"))?;
    Ok((profile, revision.to_string()))
}

fn open_engine_with_port(
    profile: &ServiceProfile,
    shared: Arc<Mutex<SharedPortState>>,
) -> Result<Engine, String> {
    let project = profile
        .projects
        .first()
        .ok_or_else(|| String::from("service profile missing fixture project"))?;
    let capability = project.execution_capabilities(profile.bounds.max_runs)?;
    let mut ports: BTreeMap<String, Box<dyn WorkflowPort + Send>> = BTreeMap::new();
    ports.insert(
        project.id.clone(),
        Box::new(DifferentialWorkflowPort {
            profile: capability,
            shared,
        }),
    );
    Engine::open_with_ports(profile.clone(), ports)
}

fn read_engine_log_stream(
    engine: &mut Engine,
    run_id: &str,
    stream: &str,
) -> Result<(u64, String), String> {
    let target = format!("/api/runs/{run_id}/logs?node_id=job&stream={stream}&cursor=0&max_bytes=4096");
    let resp = engine.api("GET", &target, &[], Role::Viewer)?;
    if resp.status != 200 {
        return Err(format!(
            "reopened engine GET {target} failed with {}",
            resp.status
        ));
    }
    let body: serde_json::Value = serde_json::from_slice(&resp.body)
        .map_err(|err| format!("reopened log response decode failed: {err}"))?;
    let encoded = body
        .get("body_base64")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("reopened log response missing body_base64"))?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|err| format!("reopened log base64 decode failed: {err}"))?;
    let byte_len = u64::try_from(raw.len()).unwrap_or(u64::MAX);
    let digest = blake3::hash(&raw).to_hex().to_string();
    Ok((byte_len, digest))
}

fn inject_sqlite_fault(
    impl_db_path: &Path,
    engine_db_path: &Path,
    fault: SqliteFaultInjection,
) -> Result<(), String> {
    match fault {
        SqliteFaultInjection::None => Ok(()),
        SqliteFaultInjection::CorruptImplementerClaim => {
            let conn = Connection::open(impl_db_path)
                .map_err(|err| format!("open implementer sqlite for fault injection: {err}"))?;
            let target: Option<(String, String)> = conn
                .query_row(
                    "SELECT claim_id, payload_json FROM fleet_claims ORDER BY claim_id ASC LIMIT 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .ok();
            let Some((claim_id, payload_json)) = target else {
                return Err(String::from(
                    "expected at least one row in fleet_claims for fault injection",
                ));
            };
            let mut val: serde_json::Value = serde_json::from_str(&payload_json)
                .map_err(|err| format!("decode fleet_claims payload_json: {err}"))?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    String::from("purpose"),
                    serde_json::Value::String(String::from("sqlite-injected-divergence")),
                );
            }
            let mutated = serde_json::to_string(&val)
                .map_err(|err| format!("encode mutated fleet_claims payload_json: {err}"))?;
            let changed = conn
                .execute(
                    "UPDATE fleet_claims SET payload_json = ?1 WHERE claim_id = ?2",
                    params![mutated, claim_id],
                )
                .map_err(|err| format!("mutate fleet_claims failed: {err}"))?;
            if changed == 0 {
                return Err(String::from("fleet_claims fault injection modified 0 rows"));
            }
            Ok(())
        }
        SqliteFaultInjection::CorruptImplementerFinalizer => {
            let conn = Connection::open(impl_db_path)
                .map_err(|err| format!("open implementer sqlite for finalizer fault: {err}"))?;
            let target: Option<String> = conn
                .query_row(
                    "SELECT attempt_id FROM fleet_finalizers ORDER BY attempt_id ASC LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .ok();
            let Some(attempt_id) = target else {
                return Err(String::from(
                    "expected at least one row in fleet_finalizers for fault injection",
                ));
            };
            let changed = conn
                .execute(
                    "DELETE FROM fleet_finalizers WHERE attempt_id = ?1",
                    params![attempt_id],
                )
                .map_err(|err| format!("delete fleet_finalizers row failed: {err}"))?;
            if changed == 0 {
                return Err(String::from(
                    "fleet_finalizers fault injection modified 0 rows",
                ));
            }
            Ok(())
        }
        SqliteFaultInjection::CorruptEngineRunLog => {
            let conn = Connection::open(engine_db_path)
                .map_err(|err| format!("open engine service.sqlite for log fault: {err}"))?;
            // Delete the highest-seq log chunk for the first run that has logs:
            // removing the tail chunk preserves contiguous cursors so Engine::open_with_ports
            // reopens cleanly and differential comparison catches the silent log loss!
            let target: Option<(String, String)> = conn
                .query_row(
                    "SELECT run_id, chunk_id FROM run_logs ORDER BY run_id ASC, seq DESC LIMIT 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .ok();
            let Some((run_id, chunk_id)) = target else {
                return Err(String::from(
                    "expected at least one row in run_logs for fault injection",
                ));
            };
            let changed = conn
                .execute(
                    "DELETE FROM run_logs WHERE run_id = ?1 AND chunk_id = ?2",
                    params![run_id, chunk_id],
                )
                .map_err(|err| format!("delete run_logs row failed: {err}"))?;
            if changed == 0 {
                return Err(String::from("run_logs fault injection modified 0 rows"));
            }
            Ok(())
        }
    }
}

fn normalize_taints(
    taints: &BTreeMap<String, Vec<MachineTaint>>,
) -> BTreeMap<String, Vec<MachineTaint>> {
    taints
        .iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(host, list)| (host.clone(), list.clone()))
        .collect()
}

fn normalize_pauses(
    pauses: &BTreeMap<String, PauseState>,
    hosts: &[String],
) -> BTreeMap<String, PauseState> {
    let mut normalized = BTreeMap::new();
    for host in hosts {
        let state = pauses.get(host).cloned().unwrap_or(PauseState::Active);
        normalized.insert(host.clone(), state);
    }
    for (host, state) in pauses {
        normalized
            .entry(host.clone())
            .or_insert_with(|| state.clone());
    }
    normalized
}

fn compute_canonical_digest(
    world: &SimWorld,
    snapshot: &CanonicalBackendSnapshot,
) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.sim.diff.sqlite-canonical.v1");
    hasher.update(&world.seed.to_le_bytes());
    hasher.update(&(world.steps_executed as u64).to_le_bytes());
    hasher.update(&world.claims_granted.to_le_bytes());
    hasher.update(&world.claims_denied.to_le_bytes());
    hasher.update(&world.pauses_applied.to_le_bytes());
    hasher.update(&world.pauses_denied_fdb.to_le_bytes());
    hasher.update(&world.drift_transitions.to_le_bytes());
    hasher.update(&world.finalizers_completed.to_le_bytes());
    hasher.update(&world.finalizers_force_cleared.to_le_bytes());
    hasher.update(&world.watch_events_emitted.to_le_bytes());
    hasher.update(&world.invariants_checked.to_le_bytes());
    let encoded = serde_json::to_vec(snapshot)
        .map_err(|err| format!("canonical snapshot encode failed: {err}"))?;
    hasher.update(&(encoded.len() as u64).to_le_bytes());
    hasher.update(&encoded);
    Ok(hasher.finalize().to_hex().to_string())
}
