//! Distributed CI job DAG realization, checked port routing, remote closure
//! offload, and turn-committed dataspace eventing backed by
//! `molten-job-dag-core` and `molten-dataspace-core`.
//!
//! Pure lowering and dataspace transitions execute with canonical packed
//! Preserves (`blake3:`) identities and zero shell/network/clock ambient state.
// r[impl kiln.aspen_molten.job_dag_dataspace]

use std::collections::{BTreeMap, BTreeSet};

use kiln_ci_core::ci_scheduler::{
    CapabilityTier, StepEffectKind, StepInputSource, StepNode, StepPlan, StepPropertyType,
    admit_step_capability,
};
use kiln_types::{CoreResult, Diagnostic};
use molten_dataspace_core::dataspace::{RuntimeSnapshot, RuntimeState};
use molten_dataspace_core::predicates::{PredicateDecision, RuntimePredicateReceipt};
use molten_dataspace_core::spine::{
    ContractDecision, IntegrationEvidence, integration_evidence, nickel_contract_decision,
};
use molten_dataspace_core::turn::{RuntimeEvent, RuntimeStep, RuntimeTurnCause};
use molten_dataspace_core::value::RuntimeValue;
use molten_job_dag_core::delegation::{
    DeliveryBinding, JobWorkerRequest, JobWorkerRequestValueInput, WorkerReceiptValueInput,
    WorkerResultValueInput, WorkerStatusValueInput, job_worker_assignment_value,
    job_worker_receipt_value, job_worker_request_value, job_worker_result_value,
    job_worker_status_value, parse_job_worker_request_value, worker_stage_receipts,
};
use molten_job_dag_core::denial::JobDagError;
use molten_job_dag_core::graph::{
    AmbientTokenOrder, DagValueInput, EdgeValueInput, JobDag, LegacyOnly, NodeValueInput,
    builtin_stage_operation_ref, job_dag_value, job_edge_value, job_node_value,
    parse_job_dag_value, validate_node_id,
};
use molten_job_dag_core::intake::{
    AdmissionRequestValueInput, ExecutionRequestValueInput, JobAdmissionRequest,
    JobExecutionRequest, JobOutputRequest, JobSyncRequest, SyncRequestValueInput,
    default_output_request, job_admission_request_value, job_execution_request_value,
    job_sync_request_value, parse_job_admission_request_value, parse_job_execution_request_value,
    parse_job_sync_request_value,
};
use molten_job_dag_core::offload::{
    RemoteExecutionAdmissionInput, RemoteExecutionAdmissionReceipt,
    RemoteExecutionClosureDescriptor, RemoteExecutionClosureDescriptorInput,
    RemoteExecutionClosurePlan, RemoteExecutionClosurePlanInput, RemoteExecutionRequest,
    RemoteExecutionRequestInput, admit_remote_execution, parse_remote_execution_closure_descriptor,
    parse_remote_execution_request, plan_remote_execution_closure,
    remote_execution_closure_descriptor_value, remote_execution_request_value,
};
use molten_job_dag_core::ordering::{
    DependencyOracle, ExecutionPlan, dependencies_ready, dependency_ids, execution_plan,
    find_job_node, gather_inputs, sink_nodes,
};
use molten_job_dag_core::outcomes::{
    AdmissionPlanRecordInput, JobAdmissionReceipt, JobAdmissionReceiptValueInput,
    JobAdmissionStageVerdict, JobReceipt, JobReceiptInput, job_admission_plan_value,
    job_admission_receipt_value, job_receipt_value, parse_job_admission_receipt_value,
    parse_job_receipt,
};
use molten_preserves_core::build::{
    bool_value, canonical_hash, content_ref_from_bytes, record, sequence, string, u64_value,
};
use molten_preserves_core::model::PackedValue;

/// Canonical schema id for Kiln CI job DAG dataspace lifecycle assertions.
pub const KILN_JOB_DAG_LIFECYCLE_SCHEMA: &str = "kiln.aspen-molten.job-dag-lifecycle.v1";

/// Default step dependency output port when no typed property edge is declared.
pub const DEFAULT_STEP_OUTPUT_PORT: &str = "step_out";
/// Default step dependency input port when no typed property edge is declared.
pub const DEFAULT_STEP_INPUT_PORT: &str = "dep_in";

const CONTRACT_ID: &str = "kiln.aspen-molten.job-dag-dataspace.v1";
const CONTRACT_SOURCE: &[u8] = b"kiln.aspen-molten.job-dag-dataspace.contract.v1";
const HANDLER_PROFILE_DEFAULT: &str = "kiln-aspen-ci-worker-v1";
const STORAGE_PROFILE_SEED: &[u8] = b"kiln.aspen.storage-profile.v1";
const CACHE_PROFILE_SEED: &[u8] = b"kiln.aspen.cache-profile.v1";
const CHUNK_PROFILE_SEED: &[u8] = b"kiln.aspen.chunk-profile.v1";
const SIZE_BOUND_SEED: &[u8] = b"kiln.aspen.closure-size-bound.v1";
const ARTIFACT_KIND_STEP: &str = "kiln-ci-step-bundle-v1";

/// Deterministic smallest-index-first Kahn topological oracle for `molten_job_dag_core`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DeterministicKahnOracle;

impl DependencyOracle for DeterministicKahnOracle {
    fn topological_order(&self, edges: &[(u64, u64)], node_count: u64) -> Option<Vec<u64>> {
        let count = usize::try_from(node_count).ok()?;
        let mut indegree = vec![0_usize; count];
        let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); count];

        for &(from, to) in edges {
            let from_idx = usize::try_from(from).ok()?;
            let to_idx = usize::try_from(to).ok()?;
            if from_idx >= count || to_idx >= count {
                return None;
            }
            let deg = indegree.get_mut(to_idx)?;
            *deg = deg.checked_add(1)?;
            outgoing.get_mut(from_idx)?.push(to_idx);
        }

        let mut ready = BTreeSet::new();
        for (idx, &deg) in indegree.iter().enumerate() {
            if deg == 0 {
                ready.insert(idx);
            }
        }

        let mut order = Vec::with_capacity(count);
        while let Some(next_idx) = ready.pop_first() {
            let next_u64 = u64::try_from(next_idx).ok()?;
            order.push(next_u64);
            if let Some(neighbors) = outgoing.get(next_idx) {
                for &target in neighbors {
                    let deg = indegree.get_mut(target)?;
                    *deg = deg.checked_sub(1)?;
                    if *deg == 0 {
                        ready.insert(target);
                    }
                }
            }
        }

        if order.len() == count {
            Some(order)
        } else {
            None
        }
    }

    fn is_topological_order(&self, edges: &[(u64, u64)], node_count: u64, order: &[u64]) -> bool {
        let Ok(count) = usize::try_from(node_count) else {
            return false;
        };
        if order.len() != count {
            return false;
        }
        let mut positions = vec![None; count];
        for (pos, &node) in order.iter().enumerate() {
            let Ok(idx) = usize::try_from(node) else {
                return false;
            };
            let Some(slot) = positions.get_mut(idx) else {
                return false;
            };
            if slot.is_some() {
                return false;
            }
            *slot = Some(pos);
        }
        edges.iter().all(|&(from, to)| {
            let Ok(from_idx) = usize::try_from(from) else {
                return false;
            };
            let Ok(to_idx) = usize::try_from(to) else {
                return false;
            };
            match (
                positions.get(from_idx).and_then(|entry| *entry),
                positions.get(to_idx).and_then(|entry| *entry),
            ) {
                (Some(from_pos), Some(to_pos)) => from_pos < to_pos,
                _ => false,
            }
        })
    }

    fn deps_satisfied(&self, deps: &[u64], completed: &[u64]) -> bool {
        let done: BTreeSet<u64> = completed.iter().copied().collect();
        deps.iter().all(|dep| done.contains(dep))
    }

    fn unsatisfied_count(&self, deps: &[u64], completed: &[u64]) -> u64 {
        let done: BTreeSet<u64> = completed.iter().copied().collect();
        let missing = deps.iter().filter(|dep| !done.contains(*dep)).count();
        u64::try_from(missing).unwrap_or(u64::MAX)
    }
}

/// Canonical packed-byte ambient token order port for `molten_job_dag_core`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CanonicalAmbientTokenOrder;

impl AmbientTokenOrder for CanonicalAmbientTokenOrder {
    fn first_ambient_token(&self, value: &PackedValue) -> Result<Option<String>, JobDagError> {
        molten_preserves_core::inspect::catalog::find_ambient_job_token(value)
            .map(|found| found.map(|token| token.token))
            .map_err(|err| JobDagError::rejected(err.to_string()))
    }
}

/// Named Aspen worker host admission descriptor for remote closure offload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerHostTarget {
    pub host_id: String,
    pub handler_profile: String,
    pub present_artifact_refs: Vec<String>,
    pub admitted_capability_refs: Vec<String>,
    pub local_policy_refs: Vec<String>,
    pub provenance_receipt_refs: Vec<String>,
    pub source_gate_receipt_refs: Vec<String>,
    pub resource_receipt_refs: Vec<String>,
}

impl WorkerHostTarget {
    /// Construct a deterministic Aspen worker host target with canonical
    /// `blake3:` policy/capability/evidence refs derived from `host_id`.
    #[must_use]
    pub fn canonical_host(host_id: impl Into<String>) -> Self {
        let host_id = host_id.into();
        let cap_ref = domain_ref("kiln.aspen.host.capability.v1", &host_id);
        let policy_ref = domain_ref("kiln.aspen.host.policy.v1", "kiln-ci-default-policy");
        let provenance_ref = domain_ref("kiln.aspen.host.provenance.v1", &host_id);
        let source_gate_ref = domain_ref("kiln.aspen.host.source-gate.v1", &host_id);
        let resource_ref = domain_ref("kiln.aspen.host.resource.v1", &host_id);
        Self {
            host_id,
            handler_profile: HANDLER_PROFILE_DEFAULT.to_owned(),
            present_artifact_refs: Vec::new(),
            admitted_capability_refs: vec![cap_ref],
            local_policy_refs: vec![policy_ref],
            provenance_receipt_refs: vec![provenance_ref],
            source_gate_receipt_refs: vec![source_gate_ref],
            resource_receipt_refs: vec![resource_ref],
        }
    }
}

/// Deterministic worker-host routing policy for offloading CI DAG stages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OffloadRoutingPolicy {
    pub hosts: Vec<WorkerHostTarget>,
    pub step_host_overrides: BTreeMap<String, String>,
}

impl OffloadRoutingPolicy {
    /// Construct a round-robin routing policy across the given named Aspen hosts.
    #[must_use]
    pub fn across_hosts(hosts: Vec<WorkerHostTarget>) -> Self {
        Self {
            hosts,
            step_host_overrides: BTreeMap::new(),
        }
    }

    /// Pin a specific step to a named Aspen worker host.
    #[must_use]
    pub fn with_step_override(
        mut self,
        step_id: impl Into<String>,
        host_id: impl Into<String>,
    ) -> Self {
        self.step_host_overrides
            .insert(step_id.into(), host_id.into());
        self
    }

    fn validate(&self) -> CoreResult<BTreeMap<String, &WorkerHostTarget>> {
        if self.hosts.is_empty() {
            return Err(diag(
                "aspen_offload_no_hosts",
                "aspen.job_dag.routing",
                "offload routing requires at least one named Aspen worker host",
            ));
        }
        let mut by_id = BTreeMap::new();
        for host in &self.hosts {
            if host.host_id.trim().is_empty() {
                return Err(diag(
                    "aspen_offload_empty_host_id",
                    "aspen.job_dag.routing",
                    "Aspen worker host identifier cannot be empty",
                ));
            }
            if by_id.insert(host.host_id.clone(), host).is_some() {
                return Err(diag(
                    "aspen_offload_duplicate_host",
                    "aspen.job_dag.routing",
                    format!("duplicate Aspen worker host {}", host.host_id),
                ));
            }
        }
        for (step_id, target_host) in &self.step_host_overrides {
            if !by_id.contains_key(target_host) {
                return Err(diag(
                    "aspen_offload_unknown_override_host",
                    "aspen.job_dag.routing",
                    format!("step {step_id} pins unknown Aspen host {target_host}"),
                ));
            }
        }
        Ok(by_id)
    }
}

/// Complete `molten_job_dag_core` intake, offload, admission, and worker
/// delegation bundle realized for one step on its routed Aspen host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepOffloadPlan {
    pub step_id: String,
    pub target_host: String,
    pub stage_artifact_ref: String,
    pub sync_request: JobSyncRequest,
    pub admission_request: JobAdmissionRequest,
    pub admission_receipt: JobAdmissionReceipt,
    pub execution_request: JobExecutionRequest,
    pub worker_request: JobWorkerRequest,
    pub closure_descriptor: RemoteExecutionClosureDescriptor,
    pub closure_request: RemoteExecutionRequest,
    pub closure_plan: RemoteExecutionClosurePlan,
    pub closure_admission: RemoteExecutionAdmissionReceipt,
}

/// Realized `molten_job_dag_core` DAG, topological plan, checked port routing,
/// and per-step remote closure offload bundle lowered from a Kiln `StepPlan`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RealizedMoltenJobDag {
    pub candidate_id: String,
    pub capability_tier: CapabilityTier,
    pub dag: JobDag,
    pub execution_plan: ExecutionPlan,
    pub output_request: JobOutputRequest,
    pub sink_steps: Vec<String>,
    pub step_offloads: BTreeMap<String, StepOffloadPlan>,
    pub policy_refs: Vec<String>,
    pub contract_decision: ContractDecision,
    pub integration_evidence: IntegrationEvidence,
    pub skipped_steps: Vec<String>,
}

impl RealizedMoltenJobDag {
    /// Return all steps whose dependencies are satisfied according to
    /// `molten_job_dag_core::ordering::dependencies_ready` and are not yet
    /// completed.
    #[must_use]
    pub fn ready_steps(&self, completed_steps: &BTreeSet<String>) -> Vec<String> {
        let completed_indices: Vec<u64> = completed_steps
            .iter()
            .filter_map(|id| self.execution_plan.node_index.get(id).copied())
            .collect();
        self.execution_plan
            .order_ids
            .iter()
            .filter(|id| {
                !completed_steps.contains(*id)
                    && dependencies_ready(
                        &self.execution_plan,
                        id,
                        &completed_indices,
                        &DeterministicKahnOracle,
                    )
            })
            .cloned()
            .collect()
    }

    /// Return the sorted dependency node ids for `step_id`.
    pub fn step_dependencies(&self, step_id: &str) -> CoreResult<Vec<String>> {
        dependency_ids(&self.execution_plan, step_id).map_err(|err| {
            diag(
                "aspen_job_dag_dependency_lookup",
                "aspen.job_dag.ordering",
                err.to_string(),
            )
        })
    }

    /// Gather routed upstream stage outputs along checked incoming edges using
    /// `molten_job_dag_core::ordering::gather_inputs`.
    pub fn gather_routed_inputs(
        &self,
        step_id: &str,
        outputs_by_index: &[Option<Vec<PackedValue>>],
    ) -> CoreResult<Vec<PackedValue>> {
        let node = find_job_node(&self.dag.nodes, step_id).map_err(|err| {
            diag(
                "aspen_job_dag_unknown_node",
                "aspen.job_dag.routing",
                err.to_string(),
            )
        })?;
        gather_inputs(node, &self.dag.edges, outputs_by_index, &self.execution_plan).map_err(
            |err| {
                diag(
                    "aspen_job_dag_gather_inputs",
                    "aspen.job_dag.routing",
                    err.to_string(),
                )
            },
        )
    }
}

/// Lower a Kiln [`StepPlan`] (and optional affected-slice node allow-list) into
/// a canonical `molten_job_dag_core` DAG with deterministic topological order,
/// checked port routing, and admitted remote closure offload plans per host.
// r[impl kiln.aspen_molten.job_dag_dataspace]
pub fn lower_step_plan_to_molten_dag(
    plan: &StepPlan,
    affected_slice: Option<&BTreeSet<String>>,
    routing: &OffloadRoutingPolicy,
) -> CoreResult<RealizedMoltenJobDag> {
    let hosts_by_id = routing.validate()?;
    if plan.steps.is_empty() {
        return Err(diag(
            "aspen_job_dag_empty_plan",
            "aspen.job_dag.plan",
            "cannot lower empty Kiln StepPlan into molten-job-dag-core",
        ));
    }

    validate_plan_semantics(plan)?;

    let full_policy_refs = collect_shared_policy_refs(&routing.hosts);
    let full_dag_value = build_dag_packed_value(&plan.steps, plan.capability_tier, &full_policy_refs)?;
    let full_dag = parse_job_dag_value(
        &full_dag_value,
        &DeterministicKahnOracle,
        &LegacyOnly,
        &CanonicalAmbientTokenOrder,
    )
    .map_err(|err| {
        diag(
            "aspen_job_dag_parse_rejected",
            "aspen.job_dag.graph",
            err.to_string(),
        )
    })?;
    let full_exec_plan =
        execution_plan(&full_dag.nodes, &full_dag.edges, &DeterministicKahnOracle).map_err(
            |err| {
                diag(
                    "aspen_job_dag_topology_rejected",
                    "aspen.job_dag.ordering",
                    err.to_string(),
                )
            },
        )?;

    let (dag, exec_plan, skipped_steps) = match affected_slice {
        None => (full_dag, full_exec_plan, Vec::new()),
        Some(allowed) => {
            let (projected_steps, skipped) = project_affected_slice(plan, &full_exec_plan, allowed)?;
            if projected_steps.is_empty() {
                return Err(diag(
                    "aspen_job_dag_empty_slice",
                    "aspen.job_dag.slice",
                    "affected slice selected zero steps from StepPlan",
                ));
            }
            let sliced_value =
                build_dag_packed_value(&projected_steps, plan.capability_tier, &full_policy_refs)?;
            let sliced_dag = parse_job_dag_value(
                &sliced_value,
                &DeterministicKahnOracle,
                &LegacyOnly,
                &CanonicalAmbientTokenOrder,
            )
            .map_err(|err| {
                diag(
                    "aspen_job_dag_slice_parse_rejected",
                    "aspen.job_dag.slice",
                    err.to_string(),
                )
            })?;
            let sliced_plan =
                execution_plan(&sliced_dag.nodes, &sliced_dag.edges, &DeterministicKahnOracle)
                    .map_err(|err| {
                        diag(
                            "aspen_job_dag_slice_topology_rejected",
                            "aspen.job_dag.slice",
                            err.to_string(),
                        )
                    })?;
            (sliced_dag, sliced_plan, skipped)
        }
    };

    let output_request = default_output_request(&dag).map_err(|err| {
        diag(
            "aspen_job_dag_output_request_rejected",
            "aspen.job_dag.intake",
            err.to_string(),
        )
    })?;
    let sink_steps = sink_nodes(&dag).map_err(|err| {
        diag(
            "aspen_job_dag_sinks_rejected",
            "aspen.job_dag.ordering",
            err.to_string(),
        )
    })?;

    let mut step_offloads = BTreeMap::new();
    for (topo_idx, step_id) in exec_plan.order_ids.iter().enumerate() {
        let target_host = select_host_for_step(step_id, topo_idx, routing, &hosts_by_id)?;
        let offload_plan = realize_step_offload(&dag, &exec_plan, step_id, target_host)?;
        step_offloads.insert(step_id.clone(), offload_plan);
    }

    let contract_decision = nickel_contract_decision(CONTRACT_ID, CONTRACT_SOURCE);
    let dag_bytes = molten_preserves_core::writer::encode_canonical(&dag.value);
    let out_req_bytes = molten_preserves_core::writer::encode_canonical(&output_request.value);
    let route_bytes = routing_canonical_bytes(&step_offloads);
    let policy_bytes = full_policy_refs.join(",").into_bytes();
    let evidence = integration_evidence(&dag_bytes, &route_bytes, &out_req_bytes, &policy_bytes);

    Ok(RealizedMoltenJobDag {
        candidate_id: plan.candidate_id.as_str().to_owned(),
        capability_tier: plan.capability_tier,
        dag,
        execution_plan: exec_plan,
        output_request,
        sink_steps,
        step_offloads,
        policy_refs: full_policy_refs,
        contract_decision,
        integration_evidence: evidence,
        skipped_steps,
    })
}

/// Lifecycle event categories committed into `molten_dataspace_core`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum JobLifecycleEventKind {
    StepAdmitted,
    StepOffloaded,
    StepCompleted,
    StepFailed,
    DagTerminal,
}

impl JobLifecycleEventKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StepAdmitted => "step_admitted",
            Self::StepOffloaded => "step_offloaded",
            Self::StepCompleted => "step_completed",
            Self::StepFailed => "step_failed",
            Self::DagTerminal => "dag_terminal",
        }
    }
}

/// Terminal outcome recorded for one step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StepTerminalOutcome {
    Completed {
        attempt_id: String,
        output_ref: String,
        receipt_ref: String,
    },
    Failed {
        attempt_id: String,
        exit_code: i32,
        reason: String,
        receipt_ref: String,
    },
}

/// Terminal outcome recorded for the overall DAG.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DagTerminalOutcome {
    Succeeded,
    Failed { exit_code: i32 },
    Cancelled,
}

impl DagTerminalOutcome {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed { .. } => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Atomic committed turn record returned by [`JobDagDataspaceSession`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommittedLifecycleTurn {
    pub kind: JobLifecycleEventKind,
    pub step_id: Option<String>,
    pub fact_ref: String,
    pub turn_ref: String,
    pub snapshot_ref: String,
    pub receipt_ref: Option<String>,
    pub worker_receipt_ref: Option<String>,
    pub events: Vec<RuntimeEvent>,
    pub predicate_decision: PredicateDecision,
}

/// Recorded rollback witness emitted when a turn fault or invalid transition
/// rolls back without mutating committed dataspace state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolledBackLifecycleTurn {
    pub actor: String,
    pub reason: String,
    pub events: Vec<RuntimeEvent>,
    pub receipt: RuntimePredicateReceipt,
    pub snapshot_ref: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum StepRuntimePhase {
    Admitted,
    Offloaded { host: String, attempt_id: String },
    Terminal(StepTerminalOutcome),
}

/// Turn-committed `molten_dataspace_core` session executing a realized
/// `molten_job_dag_core` CI DAG with strict transition guards and fail-closed
/// turn rollback.
// r[impl kiln.aspen_molten.job_dag_dataspace]
#[derive(Clone, Debug)]
pub struct JobDagDataspaceSession {
    realized: RealizedMoltenJobDag,
    state: RuntimeState,
    coordinator_actor: String,
    last_turn_ref: Option<String>,
    step_phases: BTreeMap<String, StepRuntimePhase>,
    outputs_by_index: Vec<Option<Vec<PackedValue>>>,
    dag_terminal: Option<DagTerminalOutcome>,
    committed_turns: Vec<CommittedLifecycleTurn>,
    rolled_back_turns: Vec<RolledBackLifecycleTurn>,
}

impl JobDagDataspaceSession {
    /// Start a new turn-committed dataspace session for `realized`, admitting
    /// every step in deterministic topological order via atomic turns.
    pub fn new(realized: RealizedMoltenJobDag, seed: u64) -> CoreResult<Self> {
        let mut state = RuntimeState::new(seed);
        let coordinator_actor = format!("kiln-dag-coordinator:{}", realized.candidate_id);

        // Register a dataspace observer for lifecycle assertions so turns emit
        // real `AssertionObserved` events alongside `AssertionCommitted`.
        let observer_pattern = RuntimeValue::new(record(
            "observe-record-v1",
            vec![string("kiln-job-dag-lifecycle-v1")],
        ));
        let observe_step = RuntimeStep::Observe {
            actor: format!("kiln-dag-observer:{}", realized.candidate_id),
            pattern: observer_pattern,
        };
        let observe_turn = state.begin_turn_with_cause(
            &observe_step,
            &RuntimeTurnCause::external("job-dag-session-init"),
        );
        let (observe_events, observe_receipt) = state
            .commit_turn_with_predicate_receipt(observe_turn)
            .map_err(|err| {
                diag(
                    "aspen_dataspace_init_denied",
                    "aspen.dataspace.init",
                    err.to_string(),
                )
            })?;
        if observe_receipt.decision != PredicateDecision::Pass {
            return Err(diag(
                "aspen_dataspace_init_predicate_failed",
                "aspen.dataspace.init",
                "dataspace observer registration did not pass turn predicate",
            ));
        }

        let last_turn_ref = extract_committed_turn_ref(&observe_events);
        let outputs_by_index = vec![None; realized.dag.nodes.len()];
        let mut session = Self {
            realized,
            state,
            coordinator_actor,
            last_turn_ref,
            step_phases: BTreeMap::new(),
            outputs_by_index,
            dag_terminal: None,
            committed_turns: Vec::new(),
            rolled_back_turns: Vec::new(),
        };

        let order = session.realized.execution_plan.order_ids.clone();
        for step_id in order {
            let offload = session
                .realized
                .step_offloads
                .get(&step_id)
                .ok_or_else(|| {
                    diag(
                        "aspen_job_dag_missing_offload",
                        "aspen.job_dag.admit",
                        format!("missing offload plan for admitted step {step_id}"),
                    )
                })?
                .clone();
            let fact = build_lifecycle_fact(LifecycleFactInput {
                job_ref: &session.realized.dag.job_ref,
                kind: JobLifecycleEventKind::StepAdmitted,
                step_id: Some(&step_id),
                host_id: Some(&offload.target_host),
                attempt_id: None,
                receipt_ref: Some(&offload.admission_receipt.receipt_ref),
                output_ref: None,
                detail: "admitted",
            });
            let turn = session.commit_lifecycle_fact(
                session.coordinator_actor.clone(),
                JobLifecycleEventKind::StepAdmitted,
                Some(step_id.clone()),
                fact,
                Some(offload.admission_receipt.receipt_ref),
                None,
            )?;
            session
                .step_phases
                .insert(step_id, StepRuntimePhase::Admitted);
            session.committed_turns.push(turn);
        }

        Ok(session)
    }

    #[must_use]
    pub fn realized(&self) -> &RealizedMoltenJobDag {
        &self.realized
    }

    #[must_use]
    pub fn snapshot(&self) -> RuntimeSnapshot {
        self.state.snapshot()
    }

    #[must_use]
    pub fn snapshot_ref(&self) -> String {
        self.state.snapshot().snapshot_ref()
    }

    #[must_use]
    pub fn committed_turns(&self) -> &[CommittedLifecycleTurn] {
        &self.committed_turns
    }

    #[must_use]
    pub fn rolled_back_turns(&self) -> &[RolledBackLifecycleTurn] {
        &self.rolled_back_turns
    }

    #[must_use]
    pub fn completed_steps(&self) -> BTreeSet<String> {
        self.step_phases
            .iter()
            .filter(|(_, phase)| {
                matches!(
                    phase,
                    StepRuntimePhase::Terminal(StepTerminalOutcome::Completed { .. })
                )
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Return currently ready steps whose upstream dependencies have committed
    /// `StepCompleted` turns.
    #[must_use]
    pub fn ready_steps(&self) -> Vec<String> {
        let completed = self.completed_steps();
        self.realized
            .ready_steps(&completed)
            .into_iter()
            .filter(|id| matches!(self.step_phases.get(id), Some(StepRuntimePhase::Admitted)))
            .collect()
    }

    /// Gather canonical routed inputs for `step_id` from committed upstream
    /// stage outputs via `molten_job_dag_core::ordering::gather_inputs`.
    pub fn gather_step_inputs(&self, step_id: &str) -> CoreResult<Vec<PackedValue>> {
        self.realized
            .gather_routed_inputs(step_id, &self.outputs_by_index)
    }

    /// Offload an admitted step to its routed Aspen worker host once all
    /// upstream dependencies are completed.
    pub fn offload_step(
        &mut self,
        step_id: &str,
        attempt_id: &str,
    ) -> CoreResult<CommittedLifecycleTurn> {
        let actor = self.coordinator_actor.clone();
        if self.dag_terminal.is_some() {
            return Err(self.reject_and_rollback(
                &actor,
                "aspen_dag_already_terminal",
                format!("cannot offload step {step_id}: DAG is already terminal"),
            ));
        }
        if attempt_id.trim().is_empty() {
            return Err(self.reject_and_rollback(
                &actor,
                "aspen_step_empty_attempt",
                format!("cannot offload step {step_id} with empty attempt id"),
            ));
        }
        let Some(offload) = self.realized.step_offloads.get(step_id).cloned() else {
            return Err(self.reject_and_rollback(
                &actor,
                "aspen_step_unknown",
                format!("cannot offload unknown step {step_id}"),
            ));
        };
        match self.step_phases.get(step_id) {
            Some(StepRuntimePhase::Admitted) => {}
            Some(StepRuntimePhase::Offloaded { .. }) => {
                return Err(self.reject_and_rollback(
                    &actor,
                    "aspen_step_already_offloaded",
                    format!("step {step_id} is already offloaded"),
                ));
            }
            Some(StepRuntimePhase::Terminal(_)) => {
                return Err(self.reject_and_rollback(
                    &actor,
                    "aspen_step_already_terminal",
                    format!("cannot offload step {step_id}: step already reached terminal outcome"),
                ));
            }
            None => {
                return Err(self.reject_and_rollback(
                    &actor,
                    "aspen_step_unadmitted",
                    format!("step {step_id} was not admitted"),
                ));
            }
        }

        let completed_indices: Vec<u64> = self
            .completed_steps()
            .iter()
            .filter_map(|id| self.realized.execution_plan.node_index.get(id).copied())
            .collect();
        if !dependencies_ready(
            &self.realized.execution_plan,
            step_id,
            &completed_indices,
            &DeterministicKahnOracle,
        ) {
            return Err(self.reject_and_rollback(
                &actor,
                "aspen_step_dependencies_unsatisfied",
                format!("cannot offload step {step_id}: upstream dependencies are not completed"),
            ));
        }

        let fact = build_lifecycle_fact(LifecycleFactInput {
            job_ref: &self.realized.dag.job_ref,
            kind: JobLifecycleEventKind::StepOffloaded,
            step_id: Some(step_id),
            host_id: Some(&offload.target_host),
            attempt_id: Some(attempt_id),
            receipt_ref: Some(&offload.closure_admission.receipt_ref),
            output_ref: None,
            detail: "offloaded",
        });
        let turn = self.commit_lifecycle_fact(
            actor,
            JobLifecycleEventKind::StepOffloaded,
            Some(step_id.to_owned()),
            fact,
            Some(offload.closure_admission.receipt_ref),
            None,
        )?;
        self.step_phases.insert(
            step_id.to_owned(),
            StepRuntimePhase::Offloaded {
                host: offload.target_host,
                attempt_id: attempt_id.to_owned(),
            },
        );
        self.committed_turns.push(turn.clone());
        Ok(turn)
    }

    /// Record a terminal `StepCompleted` outcome with canonical packed outputs
    /// and a `molten_job_dag_core` stage + worker receipt, committing atomically
    /// to `molten_dataspace_core`.
    pub fn record_step_completed(
        &mut self,
        step_id: &str,
        attempt_id: &str,
        outputs: Vec<PackedValue>,
    ) -> CoreResult<CommittedLifecycleTurn> {
        let (host, offload) = self.require_offloaded_step(step_id, attempt_id)?;
        let actor = format!("worker:{host}");

        let output_refs: Vec<String> = outputs.iter().map(canonical_hash).collect();
        let routed_inputs = self.gather_step_inputs(step_id)?;
        let input_refs: Vec<String> = routed_inputs.iter().map(canonical_hash).collect();

        let receipt_value = job_receipt_value(JobReceiptInput {
            operation: "stage",
            decision: "pass",
            job_ref: Some(&self.realized.dag.job_ref),
            request_ref: Some(&self.realized.output_request.request_ref),
            stage_id: Some(step_id),
            input_refs: &input_refs,
            output_refs: &output_refs,
            cache_ref: None,
            effect_refs: &[],
            policy_refs: &self.realized.policy_refs,
            evidence_refs: std::slice::from_ref(&offload.closure_admission.receipt_ref),
            diagnostics: &[],
            checks: &[("step-output-canonical", "pass")],
        })
        .map_err(|err| {
            diag(
                "aspen_stage_receipt_invalid",
                "aspen.job_dag.outcomes",
                err.to_string(),
            )
        })?;
        let stage_receipt: JobReceipt = parse_job_receipt(&receipt_value).map_err(|err| {
            diag(
                "aspen_stage_receipt_parse",
                "aspen.job_dag.outcomes",
                err.to_string(),
            )
        })?;

        let worker_receipt_ref = build_worker_receipt_ref(&WorkerReceiptContext {
            worker_request: &offload.worker_request,
            from_peer: &self.coordinator_actor,
            step_id,
            stage_receipt_ref: &stage_receipt.receipt_ref,
            output_refs: &output_refs,
            resource_receipt_ref: &offload.closure_admission.receipt_ref,
            decision: "pass",
            worker_state: "completed",
            diagnostics: &[],
        })?;

        let primary_output_ref = output_refs
            .first()
            .cloned()
            .unwrap_or_else(|| stage_receipt.receipt_ref.clone());
        let fact = build_lifecycle_fact(LifecycleFactInput {
            job_ref: &self.realized.dag.job_ref,
            kind: JobLifecycleEventKind::StepCompleted,
            step_id: Some(step_id),
            host_id: Some(&host),
            attempt_id: Some(attempt_id),
            receipt_ref: Some(&stage_receipt.receipt_ref),
            output_ref: Some(&primary_output_ref),
            detail: "completed",
        });

        let turn = self.commit_lifecycle_fact(
            actor,
            JobLifecycleEventKind::StepCompleted,
            Some(step_id.to_owned()),
            fact,
            Some(stage_receipt.receipt_ref.clone()),
            Some(worker_receipt_ref),
        )?;

        if let Some(&idx_u64) = self.realized.execution_plan.node_index.get(step_id)
            && let Ok(idx) = usize::try_from(idx_u64)
            && let Some(slot) = self.outputs_by_index.get_mut(idx)
        {
            *slot = Some(outputs);
        }

        self.step_phases.insert(
            step_id.to_owned(),
            StepRuntimePhase::Terminal(StepTerminalOutcome::Completed {
                attempt_id: attempt_id.to_owned(),
                output_ref: primary_output_ref,
                receipt_ref: stage_receipt.receipt_ref,
            }),
        );
        self.committed_turns.push(turn.clone());
        Ok(turn)
    }

    /// Record a `StepFailed` outcome. When `terminal` is `true`, no subsequent
    /// completion, failure, or re-offload is permitted for `step_id`. When
    /// `terminal` is `false` (retryable attempt failure), the step returns to
    /// `Admitted` so a fresh attempt may be offloaded.
    pub fn record_step_failed(
        &mut self,
        step_id: &str,
        attempt_id: &str,
        exit_code: i32,
        reason: &str,
        terminal: bool,
    ) -> CoreResult<CommittedLifecycleTurn> {
        let (host, offload) = self.require_offloaded_step(step_id, attempt_id)?;
        let actor = format!("worker:{host}");
        let diagnostic_entry = format!("exit_code={exit_code}:{reason}");
        let diagnostics = [diagnostic_entry];

        let receipt_value = job_receipt_value(JobReceiptInput {
            operation: "deny",
            decision: "deny",
            job_ref: Some(&self.realized.dag.job_ref),
            request_ref: Some(&self.realized.output_request.request_ref),
            stage_id: Some(step_id),
            input_refs: &[],
            output_refs: &[],
            cache_ref: None,
            effect_refs: &[],
            policy_refs: &self.realized.policy_refs,
            evidence_refs: std::slice::from_ref(&offload.closure_admission.receipt_ref),
            diagnostics: &diagnostics,
            checks: &[("step-failure-recorded", "pass")],
        })
        .map_err(|err| {
            diag(
                "aspen_stage_failure_receipt_invalid",
                "aspen.job_dag.outcomes",
                err.to_string(),
            )
        })?;
        let stage_receipt = parse_job_receipt(&receipt_value).map_err(|err| {
            diag(
                "aspen_stage_failure_receipt_parse",
                "aspen.job_dag.outcomes",
                err.to_string(),
            )
        })?;

        let worker_receipt_ref = build_worker_receipt_ref(&WorkerReceiptContext {
            worker_request: &offload.worker_request,
            from_peer: &self.coordinator_actor,
            step_id,
            stage_receipt_ref: &stage_receipt.receipt_ref,
            output_refs: &[],
            resource_receipt_ref: &offload.closure_admission.receipt_ref,
            decision: "deny",
            worker_state: "denied",
            diagnostics: &diagnostics,
        })?;

        let detail = if terminal {
            format!("failed_terminal:{exit_code}:{reason}")
        } else {
            format!("failed_retryable:{exit_code}:{reason}")
        };
        let fact = build_lifecycle_fact(LifecycleFactInput {
            job_ref: &self.realized.dag.job_ref,
            kind: JobLifecycleEventKind::StepFailed,
            step_id: Some(step_id),
            host_id: Some(&host),
            attempt_id: Some(attempt_id),
            receipt_ref: Some(&stage_receipt.receipt_ref),
            output_ref: None,
            detail: &detail,
        });

        let turn = self.commit_lifecycle_fact(
            actor,
            JobLifecycleEventKind::StepFailed,
            Some(step_id.to_owned()),
            fact,
            Some(stage_receipt.receipt_ref.clone()),
            Some(worker_receipt_ref),
        )?;

        if terminal {
            self.step_phases.insert(
                step_id.to_owned(),
                StepRuntimePhase::Terminal(StepTerminalOutcome::Failed {
                    attempt_id: attempt_id.to_owned(),
                    exit_code,
                    reason: reason.to_owned(),
                    receipt_ref: stage_receipt.receipt_ref,
                }),
            );
        } else {
            self.step_phases
                .insert(step_id.to_owned(), StepRuntimePhase::Admitted);
        }
        self.committed_turns.push(turn.clone());
        Ok(turn)
    }

    /// Execute a faulted dataspace turn (attempting to retract an unheld
    /// assertion) through `molten_dataspace_core`, proving that native staged
    /// rollback emits `TurnRolledBack` without mutating any committed fact.
    pub fn apply_faulted_turn_rollback(
        &mut self,
        actor: &str,
        unheld_fact: RuntimeValue,
    ) -> CoreResult<RolledBackLifecycleTurn> {
        let before_ref = self.snapshot_ref();
        let retract = RuntimeStep::Retract {
            actor: actor.to_owned(),
            value: unheld_fact,
        };
        let pending = self.state.begin_turn_with_cause(&retract, &self.next_cause());
        let (events, receipt) = self
            .state
            .commit_turn_with_predicate_receipt(pending)
            .map_err(|err| {
                diag(
                    "aspen_dataspace_fault_turn_error",
                    "aspen.dataspace.rollback",
                    err.to_string(),
                )
            })?;
        let after_ref = self.snapshot_ref();
        if before_ref != after_ref {
            return Err(diag(
                "aspen_dataspace_rollback_corrupted_state",
                "aspen.dataspace.rollback",
                "faulted turn unexpectedly mutated committed dataspace snapshot",
            ));
        }
        let reason = events
            .iter()
            .find_map(|ev| match ev {
                RuntimeEvent::TurnRolledBack { reason, .. } => Some(reason.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                diag(
                    "aspen_dataspace_expected_rollback",
                    "aspen.dataspace.rollback",
                    "faulted turn did not emit TurnRolledBack",
                )
            })?;
        let rolled = RolledBackLifecycleTurn {
            actor: actor.to_owned(),
            reason,
            events,
            receipt,
            snapshot_ref: after_ref,
        };
        self.rolled_back_turns.push(rolled.clone());
        Ok(rolled)
    }

    /// Commit the terminal `DagTerminal` lifecycle event. Rejects any duplicate
    /// or conflicting DAG terminal commit without mutating committed state.
    pub fn record_dag_terminal(
        &mut self,
        outcome: DagTerminalOutcome,
    ) -> CoreResult<CommittedLifecycleTurn> {
        let actor = self.coordinator_actor.clone();
        if self.dag_terminal.is_some() {
            return Err(self.reject_and_rollback(
                &actor,
                "aspen_dag_conflicting_terminal",
                "conflicting duplicate DAG terminal outcome rejected".to_owned(),
            ));
        }
        let snapshot_before = self.snapshot_ref();
        let fact = build_lifecycle_fact(LifecycleFactInput {
            job_ref: &self.realized.dag.job_ref,
            kind: JobLifecycleEventKind::DagTerminal,
            step_id: None,
            host_id: None,
            attempt_id: None,
            receipt_ref: Some(&snapshot_before),
            output_ref: Some(&self.realized.output_request.request_ref),
            detail: outcome.as_str(),
        });
        let turn = self.commit_lifecycle_fact(
            actor,
            JobLifecycleEventKind::DagTerminal,
            None,
            fact,
            None,
            None,
        )?;
        self.dag_terminal = Some(outcome);
        self.committed_turns.push(turn.clone());
        Ok(turn)
    }

    fn require_offloaded_step(
        &mut self,
        step_id: &str,
        attempt_id: &str,
    ) -> CoreResult<(String, StepOffloadPlan)> {
        let actor = self.coordinator_actor.clone();
        if self.dag_terminal.is_some() {
            return Err(self.reject_and_rollback(
                &actor,
                "aspen_dag_already_terminal",
                format!("cannot finalize step {step_id}: DAG is already terminal"),
            ));
        }
        let Some(offload) = self.realized.step_offloads.get(step_id).cloned() else {
            return Err(self.reject_and_rollback(
                &actor,
                "aspen_step_unknown",
                format!("unknown step {step_id}"),
            ));
        };
        match self.step_phases.get(step_id) {
            Some(StepRuntimePhase::Offloaded {
                host,
                attempt_id: active_attempt,
            }) => {
                if active_attempt != attempt_id {
                    return Err(self.reject_and_rollback(
                        &actor,
                        "aspen_step_attempt_mismatch",
                        format!(
                            "step {step_id} attempt mismatch: expected {active_attempt}, got {attempt_id}"
                        ),
                    ));
                }
                Ok((host.clone(), offload))
            }
            Some(StepRuntimePhase::Terminal(_)) => Err(self.reject_and_rollback(
                &actor,
                "aspen_step_conflicting_terminal",
                format!("conflicting duplicate terminal outcome for step {step_id}"),
            )),
            Some(StepRuntimePhase::Admitted) => Err(self.reject_and_rollback(
                &actor,
                "aspen_step_not_offloaded",
                format!("step {step_id} cannot complete or fail before offload"),
            )),
            None => Err(self.reject_and_rollback(
                &actor,
                "aspen_step_unadmitted",
                format!("step {step_id} was not admitted"),
            )),
        }
    }

    fn next_cause(&self) -> RuntimeTurnCause {
        match &self.last_turn_ref {
            Some(turn_ref) => RuntimeTurnCause::PriorTurn {
                turn_ref: turn_ref.clone(),
            },
            None => RuntimeTurnCause::external("job-dag-lifecycle"),
        }
    }

    fn commit_lifecycle_fact(
        &mut self,
        actor: String,
        kind: JobLifecycleEventKind,
        step_id: Option<String>,
        fact: RuntimeValue,
        receipt_ref: Option<String>,
        worker_receipt_ref: Option<String>,
    ) -> CoreResult<CommittedLifecycleTurn> {
        let fact_ref = fact.value_ref().to_owned();
        let step = RuntimeStep::Assert {
            actor: actor.clone(),
            value: fact,
        };
        let pending = self.state.begin_turn_with_cause(&step, &self.next_cause());
        let (events, receipt) = self
            .state
            .commit_turn_with_predicate_receipt(pending)
            .map_err(|err| {
                diag(
                    "aspen_dataspace_commit_denied",
                    "aspen.dataspace.turn",
                    err.to_string(),
                )
            })?;
        if receipt.decision != PredicateDecision::Pass {
            return Err(diag(
                "aspen_dataspace_predicate_denied",
                "aspen.dataspace.turn",
                format!("dataspace predicate denied {} commit for {actor}", kind.as_str()),
            ));
        }
        let turn_ref = extract_committed_turn_ref(&events).ok_or_else(|| {
            diag(
                "aspen_dataspace_missing_commit_event",
                "aspen.dataspace.turn",
                "committed dataspace turn did not emit TurnCommitted event",
            )
        })?;
        self.last_turn_ref = Some(turn_ref.clone());
        Ok(CommittedLifecycleTurn {
            kind,
            step_id,
            fact_ref,
            turn_ref,
            snapshot_ref: self.snapshot_ref(),
            receipt_ref,
            worker_receipt_ref,
            events,
            predicate_decision: receipt.decision,
        })
    }

    fn reject_and_rollback(&mut self, actor: &str, code: &str, reason: String) -> Diagnostic {
        let rejected_fact = RuntimeValue::new(record(
            "kiln-job-dag-rejected-transition-v1",
            vec![
                string(KILN_JOB_DAG_LIFECYCLE_SCHEMA),
                string(&self.realized.dag.job_ref),
                string(code),
                string(&reason),
            ],
        ));
        let step = RuntimeStep::Assert {
            actor: actor.to_owned(),
            value: rejected_fact,
        };
        let pending = self.state.begin_turn_with_cause(&step, &self.next_cause());
        let (events, receipt) =
            self.state
                .rollback_turn_with_predicate_receipt(pending, actor, reason.clone());
        self.rolled_back_turns.push(RolledBackLifecycleTurn {
            actor: actor.to_owned(),
            reason: reason.clone(),
            events,
            receipt,
            snapshot_ref: self.snapshot_ref(),
        });
        diag(code, "aspen.job_dag.dataspace", &reason)
    }
}

fn validate_plan_semantics(plan: &StepPlan) -> CoreResult<()> {
    let mut outputs_by_step: BTreeMap<String, BTreeMap<String, StepPropertyType>> = BTreeMap::new();
    for step in &plan.steps {
        let id_str = step.id.as_str();
        validate_node_id(id_str).map_err(|err| {
            diag(
                "aspen_job_dag_invalid_step_id",
                "aspen.job_dag.node",
                err.to_string(),
            )
        })?;
        admit_step_capability(plan.capability_tier, step.effect)?;
        if outputs_by_step.contains_key(id_str) {
            return Err(diag(
                "aspen_job_dag_duplicate_step",
                "aspen.job_dag.node",
                format!("duplicate step id {id_str} in StepPlan"),
            ));
        }
        let mut declared = BTreeMap::new();
        for output in &step.outputs {
            if declared
                .insert(output.schema.name.clone(), output.schema.property_type)
                .is_some()
            {
                return Err(diag(
                    "aspen_job_dag_duplicate_output_port",
                    "aspen.job_dag.port",
                    format!("step {id_str} declares duplicate output port {}", output.schema.name),
                ));
            }
        }
        outputs_by_step.insert(id_str.to_owned(), declared);
    }

    for step in &plan.steps {
        let dep_set: BTreeSet<&str> = step.depends_on.iter().map(|alias| alias.as_str()).collect();
        for input in &step.inputs {
            if let StepInputSource::UpstreamOutput {
                producer_step,
                output_name,
            } = &input.source
            {
                let producer_id = producer_step.as_str();
                if !dep_set.contains(producer_id) {
                    return Err(diag(
                        "aspen_job_dag_undeclared_upstream_dep",
                        "aspen.job_dag.port",
                        format!(
                            "step {} input {} references producer {producer_id} not listed in depends_on",
                            step.id.as_str(),
                            input.schema.name
                        ),
                    ));
                }
                let Some(producer_outputs) = outputs_by_step.get(producer_id) else {
                    return Err(diag(
                        "aspen_job_dag_unknown_producer",
                        "aspen.job_dag.port",
                        format!("unknown upstream producer step {producer_id}"),
                    ));
                };
                let Some(&producer_ty) = producer_outputs.get(output_name) else {
                    return Err(diag(
                        "aspen_job_dag_unknown_output_port",
                        "aspen.job_dag.port",
                        format!("producer step {producer_id} does not declare output port {output_name}"),
                    ));
                };
                if producer_ty != input.schema.property_type {
                    return Err(diag(
                        "aspen_job_dag_port_type_mismatch",
                        "aspen.job_dag.port",
                        format!(
                            "port type mismatch from {producer_id}.{output_name} to {}.{}",
                            step.id.as_str(),
                            input.schema.name
                        ),
                    ));
                }
            }
        }
    }

    Ok(())
}

fn build_dag_packed_value(
    steps: &[StepNode],
    capability_tier: CapabilityTier,
    policy_refs: &[String],
) -> CoreResult<PackedValue> {
    let mut dependents_count: BTreeMap<&str, usize> = BTreeMap::new();
    for step in steps {
        for dep in &step.depends_on {
            let entry = dependents_count.entry(dep.as_str()).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }

    let mut nodes = Vec::with_capacity(steps.len());
    let mut edges = Vec::new();
    let mut output_roots = Vec::new();

    for step in steps {
        let id = step.id.as_str();
        let has_dependents = dependents_count.get(id).copied().unwrap_or(0) > 0;
        let kind = stage_kind_for_step(step, has_dependents);
        let op_ref = builtin_stage_operation_ref(builtin_op_for_kind(kind)).map_err(|err| {
            diag(
                "aspen_job_dag_stage_op_ref",
                "aspen.job_dag.node",
                err.to_string(),
            )
        })?;

        let mut input_ports = vec![DEFAULT_STEP_INPUT_PORT.to_owned()];
        for input in &step.inputs {
            if !input_ports.contains(&input.schema.name) {
                input_ports.push(input.schema.name.clone());
            }
        }
        let mut output_ports = vec![DEFAULT_STEP_OUTPUT_PORT.to_owned()];
        for output in &step.outputs {
            if !output_ports.contains(&output.schema.name) {
                output_ports.push(output.schema.name.clone());
            }
        }

        let config = record(
            "kiln-step-stage-v1",
            vec![
                record("step-kind", vec![string(step.kind.as_str())]),
                record("effect-class", vec![string(step_effect_label(step.effect))]),
                record(
                    "capability-tier",
                    vec![string(capability_tier_label(capability_tier))],
                ),
                record("retry-limit", vec![u64_value(u64::from(step.retry_limit))]),
                record("stage-op-ref", vec![string(&op_ref)]),
            ],
        );

        let node_val = job_node_value(
            NodeValueInput {
                id,
                kind,
                stage_artifact_ref: Some(&op_ref),
                input_ports: &input_ports,
                output_ports: &output_ports,
                config,
                effect_manifest_refs: &[domain_ref(
                    "kiln.aspen.step.effect-manifest.v1",
                    step_effect_label(step.effect),
                )],
                policy_refs,
                evidence_refs: &[],
            },
            &CanonicalAmbientTokenOrder,
        )
        .map_err(|err| {
            diag(
                "aspen_job_dag_node_build",
                "aspen.job_dag.node",
                err.to_string(),
            )
        })?;
        nodes.push(node_val);

        if !has_dependents {
            output_roots.push(id.to_owned());
        }

        let mut covered_deps: BTreeSet<String> = BTreeSet::new();
        for input in &step.inputs {
            if let StepInputSource::UpstreamOutput {
                producer_step,
                output_name,
            } = &input.source
            {
                let edge_val = job_edge_value(EdgeValueInput {
                    from_node: producer_step.as_str(),
                    from_port: output_name,
                    to_node: id,
                    to_port: &input.schema.name,
                    schema_ref: Some(&domain_ref(
                        "kiln.aspen.step.port-schema.v1",
                        step_property_type_label(input.schema.property_type),
                    )),
                    partitioning: "single",
                    materialization: "typed-ref",
                })
                .map_err(|err| {
                    diag(
                        "aspen_job_dag_edge_build",
                        "aspen.job_dag.edge",
                        err.to_string(),
                    )
                })?;
                edges.push(edge_val);
                covered_deps.insert(producer_step.as_str().to_owned());
            }
        }

        for dep in &step.depends_on {
            if covered_deps.contains(dep.as_str()) {
                continue;
            }
            let edge_val = job_edge_value(EdgeValueInput {
                from_node: dep.as_str(),
                from_port: DEFAULT_STEP_OUTPUT_PORT,
                to_node: id,
                to_port: DEFAULT_STEP_INPUT_PORT,
                schema_ref: None,
                partitioning: "single",
                materialization: "content-ref",
            })
            .map_err(|err| {
                diag(
                    "aspen_job_dag_edge_build",
                    "aspen.job_dag.edge",
                    err.to_string(),
                )
            })?;
            edges.push(edge_val);
        }
    }

    output_roots.sort();
    job_dag_value(DagValueInput {
        nodes,
        edges,
        output_roots: &output_roots,
        schema_refs: &[],
        effect_manifest_refs: &[],
        policy_refs,
        evidence_refs: &[],
    })
    .map_err(|err| {
        diag(
            "aspen_job_dag_value_build",
            "aspen.job_dag.graph",
            err.to_string(),
        )
    })
}

fn project_affected_slice(
    plan: &StepPlan,
    full_exec_plan: &ExecutionPlan,
    allowed: &BTreeSet<String>,
) -> CoreResult<(Vec<StepNode>, Vec<String>)> {
    let steps_by_id: BTreeMap<&str, &StepNode> = plan
        .steps
        .iter()
        .map(|step| (step.id.as_str(), step))
        .collect();

    let mut selected_ancestors: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for id in &full_exec_plan.order_ids {
        let mut effective = BTreeSet::new();
        if let Some(step) = steps_by_id.get(id.as_str()) {
            for dep in &step.depends_on {
                let dep_id = dep.as_str();
                if allowed.contains(dep_id) {
                    effective.insert(dep_id.to_owned());
                } else if let Some(inherited) = selected_ancestors.get(dep_id) {
                    effective.extend(inherited.iter().cloned());
                }
            }
        }
        selected_ancestors.insert(id.clone(), effective);
    }

    let mut projected = Vec::new();
    let mut skipped = Vec::new();
    for step in &plan.steps {
        let id = step.id.as_str();
        if !allowed.contains(id) {
            skipped.push(id.to_owned());
            continue;
        }
        let mut projected_step = step.clone();
        let dep_names = selected_ancestors.get(id).cloned().unwrap_or_default();
        let mut new_deps = Vec::with_capacity(dep_names.len());
        for dep_name in &dep_names {
            new_deps.push(kiln_types::Alias::new(dep_name.clone())?);
        }
        projected_step.depends_on = new_deps;
        // Retain upstream typed inputs only when their direct producer remains in the slice.
        projected_step.inputs.retain(|input| match &input.source {
            StepInputSource::UpstreamOutput { producer_step, .. } => {
                allowed.contains(producer_step.as_str())
            }
            StepInputSource::Constant { .. } | StepInputSource::ForceParam { .. } => true,
        });
        projected.push(projected_step);
    }
    Ok((projected, skipped))
}

fn select_host_for_step<'a>(
    step_id: &str,
    topo_idx: usize,
    routing: &'a OffloadRoutingPolicy,
    hosts_by_id: &BTreeMap<String, &'a WorkerHostTarget>,
) -> CoreResult<&'a WorkerHostTarget> {
    if let Some(pinned_host) = routing.step_host_overrides.get(step_id) {
        return hosts_by_id.get(pinned_host).copied().ok_or_else(|| {
            diag(
                "aspen_offload_unknown_override_host",
                "aspen.job_dag.routing",
                format!("step {step_id} references unknown host {pinned_host}"),
            )
        });
    }
    let idx = topo_idx % routing.hosts.len();
    routing.hosts.get(idx).ok_or_else(|| {
        diag(
            "aspen_offload_no_hosts",
            "aspen.job_dag.routing",
            "offload host pool is empty",
        )
    })
}

fn realize_step_offload(
    dag: &JobDag,
    exec_plan: &ExecutionPlan,
    step_id: &str,
    target: &WorkerHostTarget,
) -> CoreResult<StepOffloadPlan> {
    let stage_ids = vec![step_id.to_owned()];
    let node = find_job_node(&dag.nodes, step_id).map_err(|err| {
        diag(
            "aspen_offload_missing_node",
            "aspen.job_dag.offload",
            err.to_string(),
        )
    })?;
    let stage_artifact_ref = node
        .stage_artifact_ref
        .clone()
        .unwrap_or_else(|| domain_ref("kiln.aspen.stage-artifact.v1", step_id));

    let sync_val = job_sync_request_value(SyncRequestValueInput {
        job_ref: &dag.job_ref,
        stage_ids: &stage_ids,
        target_peer: &target.host_id,
        policy_refs: &target.local_policy_refs,
        capability_refs: &target.admitted_capability_refs,
        evidence_refs: &target.provenance_receipt_refs,
    })
    .map_err(|err| {
        diag(
            "aspen_sync_request_build",
            "aspen.job_dag.intake",
            err.to_string(),
        )
    })?;
    let sync_request = parse_job_sync_request_value(&sync_val).map_err(|err| {
        diag(
            "aspen_sync_request_parse",
            "aspen.job_dag.intake",
            err.to_string(),
        )
    })?;

    let admission_req_val = job_admission_request_value(AdmissionRequestValueInput {
        job_ref: &dag.job_ref,
        sync_ref: &sync_request.request_ref,
        stage_ids: &stage_ids,
        target_peer: &target.host_id,
        policy_refs: &target.local_policy_refs,
        capability_refs: &target.admitted_capability_refs,
        evidence_refs: &target.provenance_receipt_refs,
        resource_refs: &target.resource_receipt_refs,
    })
    .map_err(|err| {
        diag(
            "aspen_admission_request_build",
            "aspen.job_dag.intake",
            err.to_string(),
        )
    })?;
    let admission_request = parse_job_admission_request_value(&admission_req_val).map_err(|err| {
        diag(
            "aspen_admission_request_parse",
            "aspen.job_dag.intake",
            err.to_string(),
        )
    })?;

    let dep_ids = dependency_ids(exec_plan, step_id).map_err(|err| {
        diag(
            "aspen_offload_dependency_ids",
            "aspen.job_dag.ordering",
            err.to_string(),
        )
    })?;
    let mut closure_deps = vec![stage_artifact_ref.clone()];
    for dep_id in &dep_ids {
        let dep_ref = domain_ref("kiln.aspen.stage-dep-closure.v1", dep_id);
        if !closure_deps.contains(&dep_ref) {
            closure_deps.push(dep_ref);
        }
    }

    let verdicts = vec![JobAdmissionStageVerdict {
        stage_id: step_id.to_owned(),
        decision: "pass".to_owned(),
        diagnostics: Vec::new(),
    }];
    let admission_plan_val = job_admission_plan_value(AdmissionPlanRecordInput {
        request: &admission_request,
        closure_refs: &closure_deps,
        stage_order: &stage_ids,
        stage_verdicts: &verdicts,
        authority_receipt_refs: &target.admitted_capability_refs,
        resource_verdict: "pass",
        decision: "pass",
        diagnostics: &[],
        checks: &[("target-closure-admitted", "pass")],
    });
    let admission_plan_ref = canonical_hash(&admission_plan_val);

    let admission_receipt_val = job_admission_receipt_value(JobAdmissionReceiptValueInput {
        operation: "admit-stage",
        decision: "pass",
        request: &admission_request,
        plan_ref: &admission_plan_ref,
        closure_refs: &closure_deps,
        stage_order: &stage_ids,
        authority_receipt_refs: &target.admitted_capability_refs,
        source_gate_validation_refs: &target.source_gate_receipt_refs,
        resource_verdict: "pass",
        diagnostics: &[],
        checks: &[("target-side-admitted", "pass")],
    })
    .map_err(|err| {
        diag(
            "aspen_admission_receipt_build",
            "aspen.job_dag.outcomes",
            err.to_string(),
        )
    })?;
    let admission_receipt =
        parse_job_admission_receipt_value(&admission_receipt_val).map_err(|err| {
            diag(
                "aspen_admission_receipt_parse",
                "aspen.job_dag.outcomes",
                err.to_string(),
            )
        })?;

    let storage_ref = content_ref_from_bytes(STORAGE_PROFILE_SEED);
    let cache_ref = content_ref_from_bytes(CACHE_PROFILE_SEED);
    let chunk_ref = content_ref_from_bytes(CHUNK_PROFILE_SEED);
    let exec_req_val = job_execution_request_value(ExecutionRequestValueInput {
        job_ref: &dag.job_ref,
        admission_ref: &admission_receipt.receipt_ref,
        stage_ids: &stage_ids,
        target_peer: &target.host_id,
        storage_profile_ref: &storage_ref,
        cache_profile_ref: &cache_ref,
        chunk_profile_ref: &chunk_ref,
        policy_refs: &target.local_policy_refs,
        capability_refs: &target.admitted_capability_refs,
        resource_refs: &target.resource_receipt_refs,
    })
    .map_err(|err| {
        diag(
            "aspen_execution_request_build",
            "aspen.job_dag.intake",
            err.to_string(),
        )
    })?;
    let execution_request = parse_job_execution_request_value(&exec_req_val).map_err(|err| {
        diag(
            "aspen_execution_request_parse",
            "aspen.job_dag.intake",
            err.to_string(),
        )
    })?;

    let peer_bootstrap_ref = domain_ref("kiln.aspen.peer-bootstrap.v1", &target.host_id);
    let node_identity_ref = domain_ref("kiln.aspen.node-identity.v1", &target.host_id);
    let worker_req_val = job_worker_request_value(JobWorkerRequestValueInput {
        job_ref: &dag.job_ref,
        target_peer: &target.host_id,
        stage_ids: &stage_ids,
        sync_ref: &sync_request.request_ref,
        admission_ref: &admission_receipt.receipt_ref,
        execution_request_ref: &execution_request.request_ref,
        authority_refs: &target.admitted_capability_refs,
        resource_refs: &target.resource_receipt_refs,
        peer_bootstrap_refs: &[peer_bootstrap_ref],
        node_identity_refs: &[node_identity_ref],
        evidence_refs: &target.provenance_receipt_refs,
    })
    .map_err(|err| {
        diag(
            "aspen_worker_request_build",
            "aspen.job_dag.delegation",
            err.to_string(),
        )
    })?;
    let worker_request =
        parse_job_worker_request_value(&worker_req_val, &CanonicalAmbientTokenOrder).map_err(
            |err| {
                diag(
                    "aspen_worker_request_parse",
                    "aspen.job_dag.delegation",
                    err.to_string(),
                )
            },
        )?;

    let effect_manifest_ref = node
        .effect_manifest_refs
        .first()
        .cloned()
        .unwrap_or_else(|| domain_ref("kiln.aspen.step.effect-manifest.v1", "build"));
    let size_bound_ref = content_ref_from_bytes(SIZE_BOUND_SEED);
    let replay_nonce_ref = domain_ref(
        "kiln.aspen.remote-exec.nonce.v1",
        &format!("{}:{}:{}", dag.job_ref, target.host_id, step_id),
    );
    let descriptor_val = remote_execution_closure_descriptor_value(
        &RemoteExecutionClosureDescriptorInput {
            root_artifact_ref: stage_artifact_ref.clone(),
            dependency_refs: closure_deps,
            closure_digest_ref: None,
            artifact_kind: ARTIFACT_KIND_STEP.to_owned(),
            size_bound_ref,
            effect_manifest_ref: effect_manifest_ref.clone(),
            handler_profile: target.handler_profile.clone(),
            policy_refs: target.local_policy_refs.clone(),
            evidence_refs: target.provenance_receipt_refs.clone(),
            replay_nonce_ref,
        },
    )
    .map_err(|err| {
        diag(
            "aspen_closure_descriptor_build",
            "aspen.job_dag.offload",
            err.to_string(),
        )
    })?;
    let closure_descriptor =
        parse_remote_execution_closure_descriptor(&descriptor_val).map_err(|err| {
            diag(
                "aspen_closure_descriptor_parse",
                "aspen.job_dag.offload",
                err.to_string(),
            )
        })?;

    let execution_id = format!("exec:{}:{}", target.host_id, step_id);
    let reply_route_ref = domain_ref("kiln.aspen.reply-route.v1", &target.host_id);
    let argument = record(
        "kiln-step-invocation-v1",
        vec![
            string(&dag.job_ref),
            string(step_id),
            string(&target.host_id),
        ],
    );
    let remote_req_val = remote_execution_request_value(
        &RemoteExecutionRequestInput {
            execution_id,
            root_artifact_ref: stage_artifact_ref.clone(),
            closure_descriptor: descriptor_val.clone(),
            entrypoint_id: step_id.to_owned(),
            argument,
            effect_manifest_ref,
            handler_profile: target.handler_profile.clone(),
            capability_refs: target.admitted_capability_refs.clone(),
            policy_refs: target.local_policy_refs.clone(),
            provenance_refs: target.provenance_receipt_refs.clone(),
            source_gate_refs: target.source_gate_receipt_refs.clone(),
            resource_refs: target.resource_receipt_refs.clone(),
            reply_route_ref,
            evidence_refs: target.provenance_receipt_refs.clone(),
        },
        &CanonicalAmbientTokenOrder,
    )
    .map_err(|err| {
        diag(
            "aspen_remote_exec_request_build",
            "aspen.job_dag.offload",
            err.to_string(),
        )
    })?;
    let closure_request = parse_remote_execution_request(&remote_req_val).map_err(|err| {
        diag(
            "aspen_remote_exec_request_parse",
            "aspen.job_dag.offload",
            err.to_string(),
        )
    })?;

    let closure_plan = plan_remote_execution_closure(RemoteExecutionClosurePlanInput {
        closure_descriptor: descriptor_val,
        receiver_present_refs: target.present_artifact_refs.clone(),
        sender_payload_refs: Vec::new(),
    })
    .map_err(|err| {
        diag(
            "aspen_closure_plan_failed",
            "aspen.job_dag.offload",
            err.to_string(),
        )
    })?;

    let fetched_refs = closure_plan.selected_fetch_refs.clone();
    let handler_admission_ref =
        domain_ref("kiln.aspen.handler-profile-admission.v1", &target.handler_profile);
    let closure_admission = admit_remote_execution(RemoteExecutionAdmissionInput {
        request: remote_req_val,
        closure_plan: closure_plan.value.clone(),
        fetched_refs: fetched_refs.clone(),
        verified_artifact_refs: fetched_refs,
        admitted_capability_refs: target.admitted_capability_refs.clone(),
        handler_profile_admission_ref: handler_admission_ref,
        local_policy_refs: target.local_policy_refs.clone(),
        provenance_receipt_refs: target.provenance_receipt_refs.clone(),
        source_gate_receipt_refs: target.source_gate_receipt_refs.clone(),
        resource_receipt_refs: target.resource_receipt_refs.clone(),
        evidence_refs: target.provenance_receipt_refs.clone(),
    })
    .map_err(|err| {
        diag(
            "aspen_remote_exec_admission_error",
            "aspen.job_dag.offload",
            err.to_string(),
        )
    })?;

    if closure_admission.decision != "pass" {
        return Err(diag(
            "aspen_remote_exec_admission_denied",
            "aspen.job_dag.offload",
            format!(
                "remote closure admission denied on {} for step {}: {}",
                target.host_id,
                step_id,
                closure_admission.diagnostics.join("; ")
            ),
        ));
    }

    Ok(StepOffloadPlan {
        step_id: step_id.to_owned(),
        target_host: target.host_id.clone(),
        stage_artifact_ref,
        sync_request,
        admission_request,
        admission_receipt,
        execution_request,
        worker_request,
        closure_descriptor,
        closure_request,
        closure_plan,
        closure_admission,
    })
}

struct WorkerReceiptContext<'a> {
    worker_request: &'a JobWorkerRequest,
    from_peer: &'a str,
    step_id: &'a str,
    stage_receipt_ref: &'a str,
    output_refs: &'a [String],
    resource_receipt_ref: &'a str,
    decision: &'a str,
    worker_state: &'a str,
    diagnostics: &'a [String],
}

fn build_worker_receipt_ref(ctx: &WorkerReceiptContext<'_>) -> CoreResult<String> {
    let envelope_ref = domain_ref(
        "kiln.aspen.delivery.envelope.v1",
        &ctx.worker_request.request_ref,
    );
    let operation_ref = domain_ref("kiln.aspen.delivery.operation.v1", ctx.step_id);
    let delivery = DeliveryBinding {
        from_peer: ctx.from_peer,
        envelope_ref: &envelope_ref,
        operation_ref: &operation_ref,
    };
    let assignment_val = job_worker_assignment_value(ctx.worker_request, delivery);
    let assignment_ref = canonical_hash(&assignment_val);

    let status_val = job_worker_status_value(WorkerStatusValueInput {
        request: ctx.worker_request,
        delivery,
        state: ctx.worker_state,
        execution_receipt_ref: Some(ctx.stage_receipt_ref),
        diagnostics: ctx.diagnostics,
        checks: &[("worker-turn-committed", "pass")],
    })
    .map_err(|err| {
        diag(
            "aspen_worker_status_build",
            "aspen.job_dag.delegation",
            err.to_string(),
        )
    })?;
    let status_ref = canonical_hash(&status_val);

    let stage_ids = vec![ctx.step_id.to_owned()];
    let receipt_refs = vec![ctx.stage_receipt_ref.to_owned()];
    let stage_receipts = worker_stage_receipts(&stage_ids, &receipt_refs).map_err(|err| {
        diag(
            "aspen_worker_stage_receipts",
            "aspen.job_dag.delegation",
            err.to_string(),
        )
    })?;
    let resource_receipts = [ctx.resource_receipt_ref.to_owned()];
    let result_val = job_worker_result_value(WorkerResultValueInput {
        decision: ctx.decision,
        request: ctx.worker_request,
        execution_receipt_ref: Some(ctx.stage_receipt_ref),
        output_refs: ctx.output_refs,
        stage_receipt_refs: &stage_receipts,
        resource_receipt_refs: &resource_receipts,
        delivery_log_ref: None,
        diagnostics: ctx.diagnostics,
        checks: &[("worker-output-bound", "pass")],
    })
    .map_err(|err| {
        diag(
            "aspen_worker_result_build",
            "aspen.job_dag.delegation",
            err.to_string(),
        )
    })?;
    let result_ref = canonical_hash(&result_val);

    let status_refs = [status_ref];
    let receipt_val = job_worker_receipt_value(WorkerReceiptValueInput {
        decision: ctx.decision,
        request: Some(ctx.worker_request),
        assignment_ref: &assignment_ref,
        status_refs: &status_refs,
        result_ref: &result_ref,
        execution_receipt_ref: Some(ctx.stage_receipt_ref),
        delivery_log_ref: None,
        diagnostics: ctx.diagnostics,
        checks: &[("worker-delegation-verified", "pass")],
    })
    .map_err(|err| {
        diag(
            "aspen_worker_receipt_build",
            "aspen.job_dag.delegation",
            err.to_string(),
        )
    })?;
    Ok(canonical_hash(&receipt_val))
}

struct LifecycleFactInput<'a> {
    job_ref: &'a str,
    kind: JobLifecycleEventKind,
    step_id: Option<&'a str>,
    host_id: Option<&'a str>,
    attempt_id: Option<&'a str>,
    receipt_ref: Option<&'a str>,
    output_ref: Option<&'a str>,
    detail: &'a str,
}

fn build_lifecycle_fact(input: LifecycleFactInput<'_>) -> RuntimeValue {
    RuntimeValue::new(record(
        "kiln-job-dag-lifecycle-v1",
        vec![
            string(KILN_JOB_DAG_LIFECYCLE_SCHEMA),
            record("job", vec![string(input.job_ref)]),
            record("event", vec![string(input.kind.as_str())]),
            record("step", vec![string(input.step_id.unwrap_or(""))]),
            record("host", vec![string(input.host_id.unwrap_or(""))]),
            record("attempt", vec![string(input.attempt_id.unwrap_or(""))]),
            record("receipt", vec![string(input.receipt_ref.unwrap_or(""))]),
            record("output", vec![string(input.output_ref.unwrap_or(""))]),
            record("detail", vec![string(input.detail)]),
            record("canonical", vec![bool_value(true)]),
        ],
    ))
}

fn extract_committed_turn_ref(events: &[RuntimeEvent]) -> Option<String> {
    events.iter().rev().find_map(|event| match event {
        RuntimeEvent::TurnCommitted { .. } => Some(event.event_ref()),
        _ => None,
    })
}

fn collect_shared_policy_refs(hosts: &[WorkerHostTarget]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for host in hosts {
        for policy_ref in &host.local_policy_refs {
            set.insert(policy_ref.clone());
        }
    }
    if set.is_empty() {
        set.insert(domain_ref(
            "kiln.aspen.host.policy.v1",
            "kiln-ci-default-policy",
        ));
    }
    set.into_iter().collect()
}

fn routing_canonical_bytes(offloads: &BTreeMap<String, StepOffloadPlan>) -> Vec<u8> {
    let entries: Vec<PackedValue> = offloads
        .iter()
        .map(|(step_id, plan)| {
            record(
                "route-entry-v1",
                vec![
                    string(step_id),
                    string(&plan.target_host),
                    string(&plan.closure_admission.receipt_ref),
                ],
            )
        })
        .collect();
    let val = record("kiln-offload-routes-v1", vec![sequence(entries)]);
    molten_preserves_core::writer::encode_canonical(&val)
}

fn stage_kind_for_step(step: &StepNode, has_dependents: bool) -> &'static str {
    if step.depends_on.is_empty() {
        "source"
    } else if !has_dependents {
        "materialize"
    } else if step.depends_on.len() > 1 {
        "reduce"
    } else if step.effect == StepEffectKind::Test {
        "filter"
    } else {
        "map"
    }
}

const fn builtin_op_for_kind(kind: &str) -> &'static str {
    match kind.as_bytes() {
        b"source" => "source",
        b"materialize" => "materialize",
        b"filter" => "keep-all",
        b"reduce" => "concat-lists",
        _ => "identity",
    }
}

const fn step_effect_label(effect: StepEffectKind) -> &'static str {
    match effect {
        StepEffectKind::ReadOnly => "read_only",
        StepEffectKind::Build => "build",
        StepEffectKind::Test => "test",
        StepEffectKind::CachePublish => "cache_publish",
        StepEffectKind::ProductionDeploy => "production_deploy",
        StepEffectKind::SecretAccess => "secret_access",
    }
}

const fn capability_tier_label(tier: CapabilityTier) -> &'static str {
    match tier {
        CapabilityTier::TrustedCanonical => "trusted_canonical",
        CapabilityTier::UntrustedTryOrFork => "untrusted_try_or_fork",
    }
}

const fn step_property_type_label(ty: StepPropertyType) -> &'static str {
    match ty {
        StepPropertyType::Bool => "bool",
        StepPropertyType::Int => "int",
        StepPropertyType::Text => "text",
        StepPropertyType::ContentDigest => "content_digest",
        StepPropertyType::StorePath => "store_path",
    }
}

fn diag(code: &str, field: &str, message: impl AsRef<str>) -> Diagnostic {
    Diagnostic::new(code, field, message.as_ref())
}

fn domain_ref(domain: &str, seed: &str) -> String {
    let payload = record("domain-ref-v1", vec![string(domain), string(seed)]);
    canonical_hash(&payload)
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::ci_scheduler::{
        StepInputBinding, StepOutputBinding, StepPropertySchema,
    };
    use kiln_types::{Alias, CandidateId};

    use super::*;

    type TestResult = CoreResult<()>;

    fn alias(raw: &str) -> CoreResult<Alias> {
        Alias::new(raw)
    }

    fn diamond_step_plan() -> CoreResult<StepPlan> {
        Ok(StepPlan {
            candidate_id: CandidateId::new("cand-diamond-aspen")?,
            capability_tier: CapabilityTier::TrustedCanonical,
            steps: vec![
                StepNode {
                    id: alias("fetch")?,
                    kind: alias("source-fetch")?,
                    effect: StepEffectKind::ReadOnly,
                    depends_on: Vec::new(),
                    inputs: Vec::new(),
                    outputs: vec![StepOutputBinding {
                        schema: StepPropertySchema {
                            name: "source_tree".to_owned(),
                            property_type: StepPropertyType::ContentDigest,
                        },
                    }],
                    retry_limit: 1,
                },
                StepNode {
                    id: alias("build_a")?,
                    kind: alias("cargo-build")?,
                    effect: StepEffectKind::Build,
                    depends_on: vec![alias("fetch")?],
                    inputs: vec![StepInputBinding {
                        schema: StepPropertySchema {
                            name: "src".to_owned(),
                            property_type: StepPropertyType::ContentDigest,
                        },
                        source: StepInputSource::UpstreamOutput {
                            producer_step: alias("fetch")?,
                            output_name: "source_tree".to_owned(),
                        },
                    }],
                    outputs: vec![StepOutputBinding {
                        schema: StepPropertySchema {
                            name: "artifact_a".to_owned(),
                            property_type: StepPropertyType::ContentDigest,
                        },
                    }],
                    retry_limit: 2,
                },
                StepNode {
                    id: alias("build_b")?,
                    kind: alias("cargo-build")?,
                    effect: StepEffectKind::Build,
                    depends_on: vec![alias("fetch")?],
                    inputs: vec![StepInputBinding {
                        schema: StepPropertySchema {
                            name: "src".to_owned(),
                            property_type: StepPropertyType::ContentDigest,
                        },
                        source: StepInputSource::UpstreamOutput {
                            producer_step: alias("fetch")?,
                            output_name: "source_tree".to_owned(),
                        },
                    }],
                    outputs: vec![StepOutputBinding {
                        schema: StepPropertySchema {
                            name: "artifact_b".to_owned(),
                            property_type: StepPropertyType::ContentDigest,
                        },
                    }],
                    retry_limit: 2,
                },
                StepNode {
                    id: alias("verify")?,
                    kind: alias("integration-verify")?,
                    effect: StepEffectKind::Test,
                    depends_on: vec![alias("build_a")?, alias("build_b")?],
                    inputs: vec![
                        StepInputBinding {
                            schema: StepPropertySchema {
                                name: "in_a".to_owned(),
                                property_type: StepPropertyType::ContentDigest,
                            },
                            source: StepInputSource::UpstreamOutput {
                                producer_step: alias("build_a")?,
                                output_name: "artifact_a".to_owned(),
                            },
                        },
                        StepInputBinding {
                            schema: StepPropertySchema {
                                name: "in_b".to_owned(),
                                property_type: StepPropertyType::ContentDigest,
                            },
                            source: StepInputSource::UpstreamOutput {
                                producer_step: alias("build_b")?,
                                output_name: "artifact_b".to_owned(),
                            },
                        },
                    ],
                    outputs: Vec::new(),
                    retry_limit: 1,
                },
            ],
        })
    }

    fn aspen_hosts_routing() -> OffloadRoutingPolicy {
        OffloadRoutingPolicy::across_hosts(vec![
            WorkerHostTarget::canonical_host("britton-desktop"),
            WorkerHostTarget::canonical_host("aspen3"),
            WorkerHostTarget::canonical_host("aspen1"),
        ])
        .with_step_override("fetch", "britton-desktop")
        .with_step_override("build_a", "aspen3")
        .with_step_override("build_b", "aspen1")
        .with_step_override("verify", "britton-desktop")
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn diamond_dag_lowers_offloads_across_aspen_hosts_and_commits_deterministic_turns() -> TestResult
    {
        let plan = diamond_step_plan()?;
        let routing = aspen_hosts_routing();

        let run_once = || -> CoreResult<(String, String, Vec<String>)> {
            let realized = lower_step_plan_to_molten_dag(&plan, None, &routing)?;
            assert!(realized.dag.job_ref.starts_with("blake3:"));
            assert_eq!(
                realized.execution_plan.order_ids,
                vec!["fetch", "build_a", "build_b", "verify"]
            );
            assert_eq!(realized.sink_steps, vec!["verify"]);
            assert_eq!(
                realized
                    .step_offloads
                    .get("fetch")
                    .map(|p| p.target_host.as_str()),
                Some("britton-desktop")
            );
            assert_eq!(
                realized
                    .step_offloads
                    .get("build_a")
                    .map(|p| p.target_host.as_str()),
                Some("aspen3")
            );
            assert_eq!(
                realized
                    .step_offloads
                    .get("build_b")
                    .map(|p| p.target_host.as_str()),
                Some("aspen1")
            );

            let mut session = JobDagDataspaceSession::new(realized, 42)?;
            assert_eq!(session.ready_steps(), vec!["fetch"]);

            session.offload_step("fetch", "att-1")?;
            let fetch_out = record("step-output-v1", vec![string("fetch"), string("tree-v1")]);
            session.record_step_completed("fetch", "att-1", vec![fetch_out.clone()])?;

            assert_eq!(session.ready_steps(), vec!["build_a", "build_b"]);
            assert_eq!(session.gather_step_inputs("build_a")?, vec![fetch_out.clone()]);
            assert_eq!(session.gather_step_inputs("build_b")?, vec![fetch_out]);

            session.offload_step("build_a", "att-2")?;
            session.offload_step("build_b", "att-3")?;
            let a_out = record("step-output-v1", vec![string("build_a"), string("bin-a")]);
            let b_out = record("step-output-v1", vec![string("build_b"), string("bin-b")]);
            session.record_step_completed("build_a", "att-2", vec![a_out.clone()])?;
            session.record_step_completed("build_b", "att-3", vec![b_out.clone()])?;

            assert_eq!(session.ready_steps(), vec!["verify"]);
            assert_eq!(
                session.gather_step_inputs("verify")?,
                vec![a_out, b_out]
            );

            session.offload_step("verify", "att-4")?;
            let v_out = record("step-output-v1", vec![string("verify"), string("ok")]);
            session.record_step_completed("verify", "att-4", vec![v_out])?;

            let terminal = session.record_dag_terminal(DagTerminalOutcome::Succeeded)?;
            assert_eq!(terminal.kind, JobLifecycleEventKind::DagTerminal);
            assert_eq!(terminal.predicate_decision, PredicateDecision::Pass);

            let turn_refs: Vec<String> = session
                .committed_turns()
                .iter()
                .map(|turn| turn.turn_ref.clone())
                .collect();
            assert_eq!(turn_refs.len(), 4 + 4 + 4 + 1);
            assert!(session.rolled_back_turns().is_empty());
            Ok((
                session.realized().dag.job_ref.clone(),
                session.snapshot_ref(),
                turn_refs,
            ))
        };

        let (job_ref_1, snap_1, turns_1) = run_once()?;
        let (job_ref_2, snap_2, turns_2) = run_once()?;
        assert_eq!(job_ref_1, job_ref_2);
        assert_eq!(snap_1, snap_2);
        assert_eq!(turns_1, turns_2);
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace.scenario]
    #[test]
    fn faulted_dataspace_turn_rolls_back_cleanly_preserving_committed_step_outputs() -> TestResult {
        let plan = diamond_step_plan()?;
        let routing = aspen_hosts_routing();
        let realized = lower_step_plan_to_molten_dag(&plan, None, &routing)?;
        let mut session = JobDagDataspaceSession::new(realized, 7)?;

        // Remote worker executes step 1 ("fetch") and commits deterministic BLAKE3 output.
        session.offload_step("fetch", "att-fetch-1")?;
        let fetch_out = record("step-output-v1", vec![string("fetch"), string("digest-1")]);
        let expected_output_ref = canonical_hash(&fetch_out);
        let committed_fetch =
            session.record_step_completed("fetch", "att-fetch-1", vec![fetch_out])?;
        assert!(committed_fetch.fact_ref.starts_with("blake3:"));
        assert!(committed_fetch.turn_ref.starts_with("blake3:"));

        // Offload step 2 ("build_a") onto aspen3 and commit its output.
        session.offload_step("build_a", "att-build-a-1")?;
        let build_a_out = record("step-output-v1", vec![string("build_a"), string("bin-a")]);
        let committed_build_a =
            session.record_step_completed("build_a", "att-build-a-1", vec![build_a_out])?;

        let snapshot_before_fault = session.snapshot();
        let snapshot_ref_before_fault = snapshot_before_fault.snapshot_ref();
        let assertions_before = snapshot_before_fault.assertions.len();

        // Subsequent step on aspen1 triggers a native dataspace turn fault (unheld retraction).
        let unheld = RuntimeValue::string("uncommitted-phantom-step-fact");
        let rolled = session.apply_faulted_turn_rollback("worker:aspen1", unheld)?;
        assert_eq!(rolled.snapshot_ref, snapshot_ref_before_fault);
        assert!(rolled.events.iter().any(|ev| matches!(
            ev,
            RuntimeEvent::TurnRolledBack { actor, .. } if actor == "worker:aspen1"
        )));
        assert!(!rolled.events.iter().any(|ev| matches!(
            ev,
            RuntimeEvent::TurnCommitted { .. } | RuntimeEvent::AssertionCommitted { .. }
        )));

        // Conflicting duplicate terminal outcome on already-completed `build_a` also rolls back cleanly.
        let conflict = session.record_step_failed("build_a", "att-build-a-1", 1, "late-fault", true);
        assert!(conflict.is_err());

        // Committed dataspace state and deterministic BLAKE3 identities remain intact.
        let snapshot_after_fault = session.snapshot();
        assert_eq!(snapshot_after_fault.snapshot_ref(), snapshot_ref_before_fault);
        assert_eq!(snapshot_after_fault.assertions.len(), assertions_before);
        assert_eq!(session.rolled_back_turns().len(), 2);

        // Downstream input routing still yields exact committed BLAKE3 output from `fetch`.
        let routed_for_b = session.gather_step_inputs("build_b")?;
        assert_eq!(routed_for_b.len(), 1);
        assert_eq!(
            routed_for_b.first().map(canonical_hash).as_deref(),
            Some(expected_output_ref.as_str())
        );
        assert_eq!(
            committed_build_a.predicate_decision,
            PredicateDecision::Pass
        );
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn affected_slice_projection_preserves_transitive_edges() -> TestResult {
        let plan = diamond_step_plan()?;
        let routing = aspen_hosts_routing();
        let slice = BTreeSet::from(["fetch".to_owned(), "verify".to_owned()]);
        let realized = lower_step_plan_to_molten_dag(&plan, Some(&slice), &routing)?;
        assert_eq!(realized.execution_plan.order_ids, vec!["fetch", "verify"]);
        assert_eq!(realized.step_dependencies("verify")?, vec!["fetch"]);
        assert_eq!(realized.skipped_steps, vec!["build_a", "build_b"]);
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn rejects_cyclic_dag_fail_closed() -> TestResult {
        let cyclic = StepPlan {
            candidate_id: CandidateId::new("cand-cycle")?,
            capability_tier: CapabilityTier::TrustedCanonical,
            steps: vec![
                StepNode {
                    id: alias("step_a")?,
                    kind: alias("build")?,
                    effect: StepEffectKind::Build,
                    depends_on: vec![alias("step_b")?],
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    retry_limit: 0,
                },
                StepNode {
                    id: alias("step_b")?,
                    kind: alias("build")?,
                    effect: StepEffectKind::Build,
                    depends_on: vec![alias("step_a")?],
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    retry_limit: 0,
                },
            ],
        };
        let routing = aspen_hosts_routing();
        let err = match lower_step_plan_to_molten_dag(&cyclic, None, &routing) {
            Ok(_) => return Err(diag("test_expected_error", "test", "expected cyclic DAG to be rejected")),
            Err(err) => err,
        };
        assert_eq!(err.code, "aspen_job_dag_parse_rejected");
        assert!(err.message.contains("cyclic"));
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn rejects_missing_dependency_edge_fail_closed() -> TestResult {
        let missing_dep = StepPlan {
            candidate_id: CandidateId::new("cand-missing-dep")?,
            capability_tier: CapabilityTier::TrustedCanonical,
            steps: vec![StepNode {
                id: alias("build")?,
                kind: alias("build")?,
                effect: StepEffectKind::Build,
                depends_on: vec![alias("ghost_step")?],
                inputs: Vec::new(),
                outputs: Vec::new(),
                retry_limit: 0,
            }],
        };
        let routing = aspen_hosts_routing();
        let err = match lower_step_plan_to_molten_dag(&missing_dep, None, &routing) {
            Ok(_) => {
                return Err(diag(
                    "test_expected_error",
                    "test",
                    "expected missing dependency edge to be rejected",
                ));
            }
            Err(err) => err,
        };
        assert_eq!(err.code, "aspen_job_dag_parse_rejected");
        assert!(err.message.contains("unknown node ghost_step"));
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn rejects_out_of_order_offload_and_conflicting_terminal_outcomes() -> TestResult {
        let plan = diamond_step_plan()?;
        let routing = aspen_hosts_routing();
        let realized = lower_step_plan_to_molten_dag(&plan, None, &routing)?;
        let mut session = JobDagDataspaceSession::new(realized, 19)?;

        let snap_0 = session.snapshot_ref();
        // Cannot offload `build_a` before `fetch` completes.
        assert!(session.offload_step("build_a", "att-early").is_err());
        assert_eq!(session.snapshot_ref(), snap_0);

        // Complete `fetch` then try conflicting completion & failure.
        session.offload_step("fetch", "att-1")?;
        session.record_step_completed("fetch", "att-1", vec![string("done")])?;
        let snap_after_fetch = session.snapshot_ref();

        assert!(session.record_step_completed("fetch", "att-1", vec![string("dup")]).is_err());
        assert!(session.record_step_failed("fetch", "att-1", 2, "conflict", true).is_err());
        assert_eq!(session.snapshot_ref(), snap_after_fetch);

        // Record terminal DAG outcome then reject conflicting duplicate DAG terminal.
        session.record_dag_terminal(DagTerminalOutcome::Failed { exit_code: 1 })?;
        let snap_terminal = session.snapshot_ref();
        assert!(session.record_dag_terminal(DagTerminalOutcome::Succeeded).is_err());
        assert_eq!(session.snapshot_ref(), snap_terminal);
        Ok(())
    }
}
