//! Jobrunner integration with `molten-job-dag-core` and `molten-dataspace-core`
//! for distributed CI job DAG realization, checked port routing, remote closure
//! offload, and turn-committed dataspace lifecycle eventing.
// r[impl kiln.aspen_molten.job_dag_dataspace]

use std::collections::{BTreeMap, BTreeSet};

use kiln_ci_core::ci_scheduler::{StepEffectKind, StepPlan, admit_step_capability};
use molten_dataspace_core::dataspace::{RuntimeSnapshot, RuntimeState};
use molten_dataspace_core::predicates::PredicateDecision;
use molten_dataspace_core::spine::{ContractDecision, nickel_contract_decision};
use molten_dataspace_core::turn::{RuntimeEvent, RuntimeStep, RuntimeTurnCause};
use molten_dataspace_core::value::RuntimeValue;
use molten_job_dag_core::delegation::{
    JobWorkerRequest, JobWorkerRequestValueInput, job_worker_request_value,
    parse_job_worker_request_value,
};
use molten_job_dag_core::denial::JobDagError;
use molten_job_dag_core::graph::{
    AmbientTokenOrder, DagValueInput, EdgeValueInput, JobDag, LegacyOnly, NodeValueInput,
    builtin_stage_operation_ref, job_dag_value, job_edge_value, job_node_value,
    parse_job_dag_value, validate_node_id,
};
use molten_job_dag_core::intake::{
    AdmissionRequestValueInput, ExecutionRequestValueInput, JobOutputRequest,
    SyncRequestValueInput, default_output_request, job_admission_request_value,
    job_execution_request_value, job_sync_request_value, parse_job_admission_request_value,
    parse_job_execution_request_value, parse_job_sync_request_value,
};
use molten_job_dag_core::offload::{
    RemoteExecutionAdmissionInput, RemoteExecutionAdmissionReceipt,
    RemoteExecutionClosureDescriptorInput, RemoteExecutionClosurePlanInput,
    RemoteExecutionRequestInput, admit_remote_execution, plan_remote_execution_closure,
    remote_execution_closure_descriptor_value, remote_execution_request_value,
};
use molten_job_dag_core::ordering::{
    DependencyOracle, ExecutionPlan, dependencies_ready, dependency_ids, execution_plan,
    find_job_node, gather_inputs,
};
use molten_job_dag_core::outcomes::{
    AdmissionPlanRecordInput, JobAdmissionReceiptValueInput, JobAdmissionStageVerdict,
    JobReceiptInput, job_admission_plan_value, job_admission_receipt_value, job_receipt_value,
    parse_job_admission_receipt_value, parse_job_receipt,
};
use molten_preserves_core::build::{
    bool_value, canonical_hash, content_ref_from_bytes, record, string, u64_value,
};
use molten_preserves_core::model::PackedValue;

use crate::jobrunner::slice_and_triage::{AdmittedStepSchedule, JobSlicePlan};

const LIFECYCLE_SCHEMA: &str = "kiln.jobrunner.molten-dag-lifecycle.v1";
const CONTRACT_ID: &str = "kiln.jobrunner.molten-dag-dataspace.v1";
const CONTRACT_SOURCE: &[u8] = b"kiln.jobrunner.molten-dag-dataspace.contract.v1";
const DEFAULT_HANDLER_PROFILE: &str = "kiln-aspen-ci-worker-v1";
const DEFAULT_OUT_PORT: &str = "step_out";
const DEFAULT_IN_PORT: &str = "dep_in";

#[derive(Clone, Copy, Debug, Default)]
struct DeterministicKahnOracle;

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

#[derive(Clone, Copy, Debug, Default)]
struct CanonicalAmbientTokenOrder;

impl AmbientTokenOrder for CanonicalAmbientTokenOrder {
    fn first_ambient_token(&self, value: &PackedValue) -> Result<Option<String>, JobDagError> {
        molten_preserves_core::inspect::catalog::find_ambient_job_token(value)
            .map(|found| found.map(|token| token.token))
            .map_err(|err| JobDagError::rejected(err.to_string()))
    }
}

/// Named Aspen worker host pool for jobrunner step offload routing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MoltenDagHostPool {
    pub hosts: Vec<String>,
    pub step_host_overrides: BTreeMap<String, String>,
}

impl MoltenDagHostPool {
    /// Default single-host pool targeting the local Aspen host.
    #[must_use]
    pub fn local_default() -> Self {
        Self {
            hosts: vec!["britton-desktop".to_owned()],
            step_host_overrides: BTreeMap::new(),
        }
    }

    /// Multi-host Aspen fleet pool (`britton-desktop`, `aspen3`, `aspen1`).
    #[must_use]
    pub fn aspen_fleet() -> Self {
        Self {
            hosts: vec![
                "britton-desktop".to_owned(),
                "aspen3".to_owned(),
                "aspen1".to_owned(),
            ],
            step_host_overrides: BTreeMap::new(),
        }
    }

    /// Pin a step to a specific named Aspen host in the pool.
    #[must_use]
    pub fn with_override(mut self, step_id: impl Into<String>, host_id: impl Into<String>) -> Self {
        self.step_host_overrides
            .insert(step_id.into(), host_id.into());
        self
    }

    fn validate(&self) -> Result<(), String> {
        if self.hosts.is_empty() {
            return Err("molten job DAG host pool cannot be empty".into());
        }
        let mut seen = BTreeSet::new();
        for host in &self.hosts {
            if host.trim().is_empty() {
                return Err("molten job DAG host identifier cannot be empty".into());
            }
            if !seen.insert(host.as_str()) {
                return Err(format!("duplicate molten job DAG host {host}"));
            }
        }
        for (step, host) in &self.step_host_overrides {
            if !seen.contains(host.as_str()) {
                return Err(format!(
                    "step {step} pins unknown molten job DAG host {host}"
                ));
            }
        }
        Ok(())
    }

    fn host_for_step(&self, step_id: &str, topo_idx: usize) -> Result<String, String> {
        if let Some(pinned) = self.step_host_overrides.get(step_id) {
            return Ok(pinned.clone());
        }
        self.hosts
            .get(topo_idx % self.hosts.len())
            .cloned()
            .ok_or_else(|| "molten job DAG host pool empty".to_owned())
    }
}

/// Step specification lowered into `molten_job_dag_core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MoltenStepSpec {
    pub node_id: String,
    pub depends_on: Vec<String>,
    pub effect: StepEffectKind,
    pub retry_limit: u8,
}

/// Summary of the realized `molten-job-dag-core` DAG and turn-committed
/// `molten-dataspace-core` lifecycle trace for a job execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MoltenDagExecutionSummary {
    pub job_ref: String,
    pub output_request_ref: String,
    pub contract_ref: String,
    pub final_snapshot_ref: String,
    pub topological_order: Vec<String>,
    pub host_assignments: BTreeMap<String, String>,
    pub committed_turn_refs: Vec<String>,
    pub committed_fact_refs: Vec<String>,
    pub rolled_back_turns: usize,
}

#[derive(Clone, Debug)]
struct OffloadBinding {
    host_id: String,
    admission_receipt_ref: String,
    closure_admission: RemoteExecutionAdmissionReceipt,
    _worker_request: JobWorkerRequest,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum StepPhase {
    Admitted,
    Offloaded { attempt_id: String },
    Completed { output_ref: String },
    FailedTerminal { exit_code: i32 },
}

/// Turn-committed `molten-job-dag-core` + `molten-dataspace-core` session wired
/// into the jobrunner DAG executor.
// r[impl kiln.aspen_molten.job_dag_dataspace]
#[derive(Clone, Debug)]
pub struct MoltenJobDagSession {
    dag: JobDag,
    execution_plan: ExecutionPlan,
    output_request: JobOutputRequest,
    contract_decision: ContractDecision,
    policy_refs: Vec<String>,
    offloads: BTreeMap<String, OffloadBinding>,
    state: RuntimeState,
    coordinator_actor: String,
    last_turn_ref: Option<String>,
    step_phases: BTreeMap<String, StepPhase>,
    outputs_by_index: Vec<Option<Vec<PackedValue>>>,
    dag_terminal: bool,
    committed_turn_refs: Vec<String>,
    committed_fact_refs: Vec<String>,
    rolled_back_turns: usize,
}

impl MoltenJobDagSession {
    /// Lower an admitted jobrunner schedule into `molten_job_dag_core` and
    /// initialize turn-committed `molten_dataspace_core` eventing.
    pub(crate) fn from_admitted_schedule(
        run_id: &str,
        profile: &crate::worker::WorkerProfile,
        schedule: &AdmittedStepSchedule,
        slice_plan: Option<&JobSlicePlan>,
        host_pool: &MoltenDagHostPool,
    ) -> Result<Self, String> {
        let mut specs = Vec::with_capacity(schedule.execution_order.len());
        for node_id in &schedule.execution_order {
            let idx = *schedule
                .step_indices
                .get(node_id)
                .ok_or_else(|| format!("admitted step index missing for {node_id}"))?;
            let step = profile
                .steps
                .get(idx)
                .ok_or_else(|| format!("admitted step definition missing for {node_id}"))?;
            let deps = schedule
                .effective_deps
                .get(node_id)
                .cloned()
                .unwrap_or_default();
            specs.push(MoltenStepSpec {
                node_id: node_id.clone(),
                depends_on: deps,
                effect: step.effect.unwrap_or(StepEffectKind::Build),
                retry_limit: step.retry_limit,
            });
        }
        let slice_id = slice_plan.map(|plan| plan.slice_identity().as_str());
        Self::admit_steps(run_id, &specs, host_pool, slice_id)
    }

    /// Lower a Kiln `StepPlan` directly into `molten_job_dag_core` and
    /// `molten_dataspace_core`, validating capability isolation, acyclicity, and
    /// dependency edges fail-closed.
    pub fn admit_from_step_plan(
        plan: &StepPlan,
        host_pool: &MoltenDagHostPool,
    ) -> Result<Self, String> {
        let mut specs = Vec::with_capacity(plan.steps.len());
        for step in &plan.steps {
            admit_step_capability(plan.capability_tier, step.effect)
                .map_err(|err| format!("step capability denied ({}): {}", err.code, err.message))?;
            specs.push(MoltenStepSpec {
                node_id: step.id.as_str().to_owned(),
                depends_on: step
                    .depends_on
                    .iter()
                    .map(|dep| dep.as_str().to_owned())
                    .collect(),
                effect: step.effect,
                retry_limit: step.retry_limit,
            });
        }
        Self::admit_steps(plan.candidate_id.as_str(), &specs, host_pool, None)
    }

    /// Lower explicit step specifications into a canonical `molten_job_dag_core`
    /// DAG, plan remote closure offload per host, and admit every step into
    /// `molten_dataspace_core` via atomic turns.
    pub fn admit_steps(
        run_id: &str,
        steps: &[MoltenStepSpec],
        host_pool: &MoltenDagHostPool,
        slice_identity: Option<&str>,
    ) -> Result<Self, String> {
        host_pool.validate()?;
        if steps.is_empty() {
            return Err("cannot admit empty jobrunner step DAG".into());
        }

        let policy_ref = domain_ref("kiln.jobrunner.policy.v1", "kiln-ci-default-policy");
        let policy_refs = vec![policy_ref];

        let mut dependents_count: BTreeMap<&str, usize> = BTreeMap::new();
        for step in steps {
            validate_node_id(&step.node_id)
                .map_err(|err| format!("molten job node id invalid: {err}"))?;
            for dep in &step.depends_on {
                validate_node_id(dep)
                    .map_err(|err| format!("molten job dependency id invalid: {err}"))?;
                let count = dependents_count.entry(dep.as_str()).or_insert(0);
                *count = count.saturating_add(1);
            }
        }

        let mut node_values = Vec::with_capacity(steps.len());
        let mut edge_values = Vec::new();
        let mut output_roots = Vec::new();

        for step in steps {
            let has_dependents = dependents_count
                .get(step.node_id.as_str())
                .copied()
                .unwrap_or(0)
                > 0;
            let kind = stage_kind_for(step, has_dependents);
            let op_ref = builtin_stage_operation_ref(op_for_kind(kind))
                .map_err(|err| format!("molten stage op ref failed: {err}"))?;
            let config = record(
                "kiln-jobrunner-stage-v1",
                vec![
                    record("effect-class", vec![string(effect_label(step.effect))]),
                    record("retry-limit", vec![u64_value(u64::from(step.retry_limit))]),
                    record("slice-id", vec![string(slice_identity.unwrap_or("full"))]),
                    record("stage-op-ref", vec![string(&op_ref)]),
                ],
            );
            let input_ports = vec![DEFAULT_IN_PORT.to_owned()];
            let output_ports = vec![DEFAULT_OUT_PORT.to_owned()];
            let effect_manifest =
                domain_ref("kiln.jobrunner.effect-manifest.v1", effect_label(step.effect));
            let node_val = job_node_value(
                NodeValueInput {
                    id: &step.node_id,
                    kind,
                    stage_artifact_ref: Some(&op_ref),
                    input_ports: &input_ports,
                    output_ports: &output_ports,
                    config,
                    effect_manifest_refs: &[effect_manifest],
                    policy_refs: &policy_refs,
                    evidence_refs: &[],
                },
                &CanonicalAmbientTokenOrder,
            )
            .map_err(|err| format!("molten job node rejected: {err}"))?;
            node_values.push(node_val);

            if !has_dependents {
                output_roots.push(step.node_id.clone());
            }

            for dep in &step.depends_on {
                let edge_val = job_edge_value(EdgeValueInput {
                    from_node: dep,
                    from_port: DEFAULT_OUT_PORT,
                    to_node: &step.node_id,
                    to_port: DEFAULT_IN_PORT,
                    schema_ref: None,
                    partitioning: "single",
                    materialization: "content-ref",
                })
                .map_err(|err| format!("molten job edge rejected: {err}"))?;
                edge_values.push(edge_val);
            }
        }

        output_roots.sort();
        let dag_value = job_dag_value(DagValueInput {
            nodes: node_values,
            edges: edge_values,
            output_roots: &output_roots,
            schema_refs: &[],
            effect_manifest_refs: &[],
            policy_refs: &policy_refs,
            evidence_refs: &[],
        })
        .map_err(|err| format!("molten job DAG construction rejected: {err}"))?;

        let dag = parse_job_dag_value(
            &dag_value,
            &DeterministicKahnOracle,
            &LegacyOnly,
            &CanonicalAmbientTokenOrder,
        )
        .map_err(|err| format!("molten job DAG admission rejected: {err}"))?;

        let exec_plan = execution_plan(&dag.nodes, &dag.edges, &DeterministicKahnOracle)
            .map_err(|err| format!("molten job DAG ordering rejected: {err}"))?;
        let output_request = default_output_request(&dag)
            .map_err(|err| format!("molten job output request rejected: {err}"))?;

        let mut offloads = BTreeMap::new();
        for (topo_idx, step_id) in exec_plan.order_ids.iter().enumerate() {
            let host_id = host_pool.host_for_step(step_id, topo_idx)?;
            let binding = realize_step_offload(&dag, &exec_plan, step_id, &host_id, &policy_refs)?;
            offloads.insert(step_id.clone(), binding);
        }

        let seed = deterministic_seed(&dag.job_ref);
        let mut state = RuntimeState::new(seed);
        let coordinator_actor = format!("kiln-jobrunner:{run_id}");
        let observer_pattern = RuntimeValue::new(record(
            "observe-record-v1",
            vec![string("kiln-jobrunner-lifecycle-v1")],
        ));
        let observe_step = RuntimeStep::Observe {
            actor: format!("kiln-jobrunner-observer:{run_id}"),
            pattern: observer_pattern,
        };
        let observe_turn = state.begin_turn_with_cause(
            &observe_step,
            &RuntimeTurnCause::external("jobrunner-molten-dag-init"),
        );
        let (observe_events, observe_receipt) = state
            .commit_turn_with_predicate_receipt(observe_turn)
            .map_err(|err| format!("molten dataspace observer init denied: {err}"))?;
        if observe_receipt.decision != PredicateDecision::Pass {
            return Err("molten dataspace observer init did not pass predicate".into());
        }
        let last_turn_ref = extract_committed_turn_ref(&observe_events);

        let outputs_by_index = vec![None; dag.nodes.len()];
        let mut session = Self {
            dag,
            execution_plan: exec_plan,
            output_request,
            contract_decision: nickel_contract_decision(CONTRACT_ID, CONTRACT_SOURCE),
            policy_refs,
            offloads,
            state,
            coordinator_actor,
            last_turn_ref,
            step_phases: BTreeMap::new(),
            outputs_by_index,
            dag_terminal: false,
            committed_turn_refs: Vec::new(),
            committed_fact_refs: Vec::new(),
            rolled_back_turns: 0,
        };

        let order = session.execution_plan.order_ids.clone();
        for step_id in order {
            let (host_id, receipt_ref) = session
                .offloads
                .get(&step_id)
                .map(|b| (b.host_id.clone(), b.admission_receipt_ref.clone()))
                .ok_or_else(|| format!("missing offload binding for {step_id}"))?;
            let fact = build_fact(FactInput {
                job_ref: &session.dag.job_ref,
                event: "step_admitted",
                step_id: &step_id,
                host_id: &host_id,
                attempt_id: "",
                receipt_ref: &receipt_ref,
                output_ref: "",
                detail: "admitted",
            });
            let actor = session.coordinator_actor.clone();
            session.commit_fact(&actor, fact)?;
            session.step_phases.insert(step_id, StepPhase::Admitted);
        }

        Ok(session)
    }

    #[must_use]
    pub fn job_ref(&self) -> &str {
        &self.dag.job_ref
    }

    #[must_use]
    pub fn execution_order(&self) -> &[String] {
        &self.execution_plan.order_ids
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
    pub fn host_for(&self, step_id: &str) -> Option<&str> {
        self.offloads.get(step_id).map(|b| b.host_id.as_str())
    }

    /// Return currently ready steps in deterministic topological order using
    /// `molten_job_dag_core::ordering::dependencies_ready`.
    #[must_use]
    pub fn ready_steps(&self, in_flight: &BTreeSet<String>) -> Vec<String> {
        let completed_indices = self.completed_indices();
        self.execution_plan
            .order_ids
            .iter()
            .filter(|id| {
                !in_flight.contains(*id)
                    && matches!(self.step_phases.get(*id), Some(StepPhase::Admitted))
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

    /// Gather routed upstream stage outputs along checked incoming DAG edges.
    pub fn gather_step_inputs(&self, step_id: &str) -> Result<Vec<PackedValue>, String> {
        let node = find_job_node(&self.dag.nodes, step_id)
            .map_err(|err| format!("molten job node missing: {err}"))?;
        gather_inputs(
            node,
            &self.dag.edges,
            &self.outputs_by_index,
            &self.execution_plan,
        )
        .map_err(|err| format!("molten job input routing failed: {err}"))
    }

    /// Commit `step_offloaded` after verifying topological dependency readiness.
    pub fn offload_step(&mut self, step_id: &str, attempt_id: &str) -> Result<String, String> {
        let actor = self.coordinator_actor.clone();
        if self.dag_terminal {
            return Err(self.rollback_rejection(
                &actor,
                format!("cannot offload step {step_id}: DAG already terminal"),
            ));
        }
        let Some((host_id, closure_receipt_ref)) = self
            .offloads
            .get(step_id)
            .map(|b| (b.host_id.clone(), b.closure_admission.receipt_ref.clone()))
        else {
            return Err(self.rollback_rejection(&actor, format!("unknown step {step_id}")));
        };
        if !matches!(self.step_phases.get(step_id), Some(StepPhase::Admitted)) {
            return Err(self.rollback_rejection(
                &actor,
                format!("step {step_id} is not in Admitted state for offload"),
            ));
        }
        let completed_indices = self.completed_indices();
        if !dependencies_ready(
            &self.execution_plan,
            step_id,
            &completed_indices,
            &DeterministicKahnOracle,
        ) {
            return Err(self.rollback_rejection(
                &actor,
                format!("step {step_id} dependencies are not satisfied"),
            ));
        }

        let fact = build_fact(FactInput {
            job_ref: &self.dag.job_ref,
            event: "step_offloaded",
            step_id,
            host_id: &host_id,
            attempt_id,
            receipt_ref: &closure_receipt_ref,
            output_ref: "",
            detail: "offloaded",
        });
        let turn_ref = self.commit_fact(&actor, fact)?;
        self.step_phases.insert(
            step_id.to_owned(),
            StepPhase::Offloaded {
                attempt_id: attempt_id.to_owned(),
            },
        );
        Ok(turn_ref)
    }

    /// Commit a terminal `step_completed` outcome with a canonical stage
    /// receipt and packed output identity.
    pub fn record_step_completed(
        &mut self,
        step_id: &str,
        attempt_id: &str,
        output_value: PackedValue,
    ) -> Result<String, String> {
        let (host_id, closure_receipt_ref) = self.require_offloaded(step_id, attempt_id)?;
        let actor = format!("worker:{host_id}");
        let output_ref = canonical_hash(&output_value);
        let routed_inputs = self.gather_step_inputs(step_id)?;
        let input_refs: Vec<String> = routed_inputs.iter().map(canonical_hash).collect();
        let output_refs = [output_ref.clone()];

        let receipt_val = job_receipt_value(JobReceiptInput {
            operation: "stage",
            decision: "pass",
            job_ref: Some(&self.dag.job_ref),
            request_ref: Some(&self.output_request.request_ref),
            stage_id: Some(step_id),
            input_refs: &input_refs,
            output_refs: &output_refs,
            cache_ref: None,
            effect_refs: &[],
            policy_refs: &self.policy_refs,
            evidence_refs: &[closure_receipt_ref],
            diagnostics: &[],
            checks: &[("step-output-canonical", "pass")],
        })
        .map_err(|err| format!("molten stage receipt invalid: {err}"))?;
        let receipt = parse_job_receipt(&receipt_val)
            .map_err(|err| format!("molten stage receipt parse failed: {err}"))?;

        let fact = build_fact(FactInput {
            job_ref: &self.dag.job_ref,
            event: "step_completed",
            step_id,
            host_id: &host_id,
            attempt_id,
            receipt_ref: &receipt.receipt_ref,
            output_ref: &output_ref,
            detail: "completed",
        });
        let turn_ref = self.commit_fact(&actor, fact)?;

        if let Some(&idx_u64) = self.execution_plan.node_index.get(step_id)
            && let Ok(idx) = usize::try_from(idx_u64)
            && let Some(slot) = self.outputs_by_index.get_mut(idx)
        {
            *slot = Some(vec![output_value]);
        }
        self.step_phases
            .insert(step_id.to_owned(), StepPhase::Completed { output_ref });
        Ok(turn_ref)
    }

    /// Commit `step_failed`. If `terminal` is `false`, returns the step to
    /// `Admitted` so an automatic retry may offload a fresh attempt; if `true`,
    /// seals the step against any conflicting duplicate terminal outcome.
    pub fn record_step_failed(
        &mut self,
        step_id: &str,
        attempt_id: &str,
        exit_code: i32,
        reason: &str,
        terminal: bool,
    ) -> Result<String, String> {
        let (host_id, closure_receipt_ref) = self.require_offloaded(step_id, attempt_id)?;
        let actor = format!("worker:{host_id}");
        let diagnostics = [format!("exit_code={exit_code}:{reason}")];
        let receipt_val = job_receipt_value(JobReceiptInput {
            operation: "deny",
            decision: "deny",
            job_ref: Some(&self.dag.job_ref),
            request_ref: Some(&self.output_request.request_ref),
            stage_id: Some(step_id),
            input_refs: &[],
            output_refs: &[],
            cache_ref: None,
            effect_refs: &[],
            policy_refs: &self.policy_refs,
            evidence_refs: &[closure_receipt_ref],
            diagnostics: &diagnostics,
            checks: &[("step-failure-recorded", "pass")],
        })
        .map_err(|err| format!("molten stage failure receipt invalid: {err}"))?;
        let receipt = parse_job_receipt(&receipt_val)
            .map_err(|err| format!("molten stage failure receipt parse failed: {err}"))?;

        let detail = if terminal {
            format!("failed_terminal:{exit_code}:{reason}")
        } else {
            format!("failed_retryable:{exit_code}:{reason}")
        };
        let fact = build_fact(FactInput {
            job_ref: &self.dag.job_ref,
            event: "step_failed",
            step_id,
            host_id: &host_id,
            attempt_id,
            receipt_ref: &receipt.receipt_ref,
            output_ref: "",
            detail: &detail,
        });
        let turn_ref = self.commit_fact(&actor, fact)?;
        if terminal {
            self.step_phases
                .insert(step_id.to_owned(), StepPhase::FailedTerminal { exit_code });
        } else {
            self.step_phases
                .insert(step_id.to_owned(), StepPhase::Admitted);
        }
        Ok(turn_ref)
    }

    /// Execute a native `molten_dataspace_core` staged rollback (retraction of
    /// an unheld assertion), ensuring committed snapshot identity is untouched.
    pub fn apply_faulted_turn_rollback(
        &mut self,
        actor: &str,
        unheld_fact: RuntimeValue,
    ) -> Result<Vec<RuntimeEvent>, String> {
        let before = self.snapshot_ref();
        let retract = RuntimeStep::Retract {
            actor: actor.to_owned(),
            value: unheld_fact,
        };
        let pending = self.state.begin_turn_with_cause(&retract, &self.next_cause());
        let (events, _receipt) = self
            .state
            .commit_turn_with_predicate_receipt(pending)
            .map_err(|err| format!("molten dataspace fault turn error: {err}"))?;
        let after = self.snapshot_ref();
        if before != after {
            return Err("molten dataspace rollback mutated committed snapshot".into());
        }
        if !events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::TurnRolledBack { .. }))
        {
            return Err("molten dataspace fault turn did not emit TurnRolledBack".into());
        }
        self.rolled_back_turns = self.rolled_back_turns.saturating_add(1);
        Ok(events)
    }

    /// Commit `dag_terminal` once, rejecting conflicting duplicate terminal
    /// commits without mutating committed dataspace state.
    pub fn record_dag_terminal(&mut self, exit_code: i32, cancelled: bool) -> Result<String, String> {
        let actor = self.coordinator_actor.clone();
        if self.dag_terminal {
            return Err(self.rollback_rejection(
                &actor,
                "conflicting duplicate DAG terminal outcome rejected".to_owned(),
            ));
        }
        let detail = if cancelled {
            "cancelled".to_owned()
        } else if exit_code == 0 {
            "succeeded".to_owned()
        } else {
            format!("failed:{exit_code}")
        };
        let snap_before = self.snapshot_ref();
        let fact = build_fact(FactInput {
            job_ref: &self.dag.job_ref,
            event: "dag_terminal",
            step_id: "",
            host_id: "",
            attempt_id: "",
            receipt_ref: &snap_before,
            output_ref: &self.output_request.request_ref,
            detail: &detail,
        });
        let turn_ref = self.commit_fact(&actor, fact)?;
        self.dag_terminal = true;
        Ok(turn_ref)
    }

    #[must_use]
    pub fn summary(&self) -> MoltenDagExecutionSummary {
        let host_assignments = self
            .offloads
            .iter()
            .map(|(step_id, binding)| (step_id.clone(), binding.host_id.clone()))
            .collect();
        MoltenDagExecutionSummary {
            job_ref: self.dag.job_ref.clone(),
            output_request_ref: self.output_request.request_ref.clone(),
            contract_ref: self.contract_decision.contract_ref.clone(),
            final_snapshot_ref: self.snapshot_ref(),
            topological_order: self.execution_plan.order_ids.clone(),
            host_assignments,
            committed_turn_refs: self.committed_turn_refs.clone(),
            committed_fact_refs: self.committed_fact_refs.clone(),
            rolled_back_turns: self.rolled_back_turns,
        }
    }

    fn completed_indices(&self) -> Vec<u64> {
        self.step_phases
            .iter()
            .filter_map(|(id, phase)| {
                matches!(phase, StepPhase::Completed { .. })
                    .then(|| self.execution_plan.node_index.get(id).copied())
                    .flatten()
            })
            .collect()
    }

    fn require_offloaded(&mut self, step_id: &str, attempt_id: &str) -> Result<(String, String), String> {
        let actor = self.coordinator_actor.clone();
        if self.dag_terminal {
            return Err(self.rollback_rejection(
                &actor,
                format!("cannot finalize step {step_id}: DAG already terminal"),
            ));
        }
        let Some((host_id, closure_receipt_ref)) = self
            .offloads
            .get(step_id)
            .map(|b| (b.host_id.clone(), b.closure_admission.receipt_ref.clone()))
        else {
            return Err(self.rollback_rejection(&actor, format!("unknown step {step_id}")));
        };
        match self.step_phases.get(step_id) {
            Some(StepPhase::Offloaded {
                attempt_id: active_attempt,
            }) => {
                if active_attempt != attempt_id {
                    return Err(self.rollback_rejection(
                        &actor,
                        format!(
                            "step {step_id} attempt mismatch: expected {active_attempt}, got {attempt_id}"
                        ),
                    ));
                }
                Ok((host_id, closure_receipt_ref))
            }
            Some(StepPhase::Completed { .. } | StepPhase::FailedTerminal { .. }) => {
                Err(self.rollback_rejection(
                    &actor,
                    format!("conflicting duplicate terminal outcome for step {step_id}"),
                ))
            }
            Some(StepPhase::Admitted) | None => Err(self.rollback_rejection(
                &actor,
                format!("step {step_id} cannot finalize before offload"),
            )),
        }
    }

    fn next_cause(&self) -> RuntimeTurnCause {
        match &self.last_turn_ref {
            Some(turn_ref) => RuntimeTurnCause::PriorTurn {
                turn_ref: turn_ref.clone(),
            },
            None => RuntimeTurnCause::external("jobrunner-molten-dag"),
        }
    }

    fn commit_fact(&mut self, actor: &str, fact: RuntimeValue) -> Result<String, String> {
        let fact_ref = fact.value_ref().to_owned();
        let step = RuntimeStep::Assert {
            actor: actor.to_owned(),
            value: fact,
        };
        let pending = self.state.begin_turn_with_cause(&step, &self.next_cause());
        let (events, receipt) = self
            .state
            .commit_turn_with_predicate_receipt(pending)
            .map_err(|err| format!("molten dataspace turn commit denied: {err}"))?;
        if receipt.decision != PredicateDecision::Pass {
            return Err("molten dataspace turn predicate denied commit".into());
        }
        let turn_ref = extract_committed_turn_ref(&events)
            .ok_or_else(|| "molten dataspace turn missing TurnCommitted event".to_owned())?;
        self.last_turn_ref = Some(turn_ref.clone());
        self.committed_turn_refs.push(turn_ref.clone());
        self.committed_fact_refs.push(fact_ref);
        Ok(turn_ref)
    }

    fn rollback_rejection(&mut self, actor: &str, reason: String) -> String {
        let rejected = RuntimeValue::new(record(
            "kiln-jobrunner-rejected-turn-v1",
            vec![
                string(LIFECYCLE_SCHEMA),
                string(&self.dag.job_ref),
                string(&reason),
            ],
        ));
        let step = RuntimeStep::Assert {
            actor: actor.to_owned(),
            value: rejected,
        };
        let pending = self.state.begin_turn_with_cause(&step, &self.next_cause());
        let _rolled =
            self.state
                .rollback_turn_with_predicate_receipt(pending, actor, reason.clone());
        self.rolled_back_turns = self.rolled_back_turns.saturating_add(1);
        reason
    }
}

fn realize_step_offload(
    dag: &JobDag,
    exec_plan: &ExecutionPlan,
    step_id: &str,
    host_id: &str,
    policy_refs: &[String],
) -> Result<OffloadBinding, String> {
    let stage_ids = vec![step_id.to_owned()];
    let node = find_job_node(&dag.nodes, step_id)
        .map_err(|err| format!("molten offload missing node {step_id}: {err}"))?;
    let stage_artifact_ref = node
        .stage_artifact_ref
        .clone()
        .unwrap_or_else(|| domain_ref("kiln.jobrunner.stage-artifact.v1", step_id));

    let capability_refs = vec![domain_ref("kiln.jobrunner.host.capability.v1", host_id)];
    let provenance_refs = vec![domain_ref("kiln.jobrunner.host.provenance.v1", host_id)];
    let source_gate_refs = vec![domain_ref("kiln.jobrunner.host.source-gate.v1", host_id)];
    let resource_refs = vec![domain_ref("kiln.jobrunner.host.resource.v1", host_id)];

    let sync_val = job_sync_request_value(SyncRequestValueInput {
        job_ref: &dag.job_ref,
        stage_ids: &stage_ids,
        target_peer: host_id,
        policy_refs,
        capability_refs: &capability_refs,
        evidence_refs: &provenance_refs,
    })
    .map_err(|err| format!("molten sync request failed: {err}"))?;
    let sync_req = parse_job_sync_request_value(&sync_val)
        .map_err(|err| format!("molten sync request parse failed: {err}"))?;

    let admission_req_val = job_admission_request_value(AdmissionRequestValueInput {
        job_ref: &dag.job_ref,
        sync_ref: &sync_req.request_ref,
        stage_ids: &stage_ids,
        target_peer: host_id,
        policy_refs,
        capability_refs: &capability_refs,
        evidence_refs: &provenance_refs,
        resource_refs: &resource_refs,
    })
    .map_err(|err| format!("molten admission request failed: {err}"))?;
    let admission_req = parse_job_admission_request_value(&admission_req_val)
        .map_err(|err| format!("molten admission request parse failed: {err}"))?;

    let dep_ids = dependency_ids(exec_plan, step_id)
        .map_err(|err| format!("molten dependency ids failed: {err}"))?;
    let mut closure_deps = vec![stage_artifact_ref.clone()];
    for dep_id in &dep_ids {
        let dep_ref = domain_ref("kiln.jobrunner.stage-dep.v1", dep_id);
        if !closure_deps.contains(&dep_ref) {
            closure_deps.push(dep_ref);
        }
    }

    let verdicts = vec![JobAdmissionStageVerdict {
        stage_id: step_id.to_owned(),
        decision: "pass".to_owned(),
        diagnostics: Vec::new(),
    }];
    let plan_val = job_admission_plan_value(AdmissionPlanRecordInput {
        request: &admission_req,
        closure_refs: &closure_deps,
        stage_order: &stage_ids,
        stage_verdicts: &verdicts,
        authority_receipt_refs: &capability_refs,
        resource_verdict: "pass",
        decision: "pass",
        diagnostics: &[],
        checks: &[("target-closure-admitted", "pass")],
    });
    let plan_ref = canonical_hash(&plan_val);

    let admission_receipt_val = job_admission_receipt_value(JobAdmissionReceiptValueInput {
        operation: "admit-stage",
        decision: "pass",
        request: &admission_req,
        plan_ref: &plan_ref,
        closure_refs: &closure_deps,
        stage_order: &stage_ids,
        authority_receipt_refs: &capability_refs,
        source_gate_validation_refs: &source_gate_refs,
        resource_verdict: "pass",
        diagnostics: &[],
        checks: &[("target-side-admitted", "pass")],
    })
    .map_err(|err| format!("molten admission receipt failed: {err}"))?;
    let admission_receipt = parse_job_admission_receipt_value(&admission_receipt_val)
        .map_err(|err| format!("molten admission receipt parse failed: {err}"))?;

    let storage_ref = content_ref_from_bytes(b"kiln.jobrunner.storage-profile.v1");
    let cache_ref = content_ref_from_bytes(b"kiln.jobrunner.cache-profile.v1");
    let chunk_ref = content_ref_from_bytes(b"kiln.jobrunner.chunk-profile.v1");
    let exec_req_val = job_execution_request_value(ExecutionRequestValueInput {
        job_ref: &dag.job_ref,
        admission_ref: &admission_receipt.receipt_ref,
        stage_ids: &stage_ids,
        target_peer: host_id,
        storage_profile_ref: &storage_ref,
        cache_profile_ref: &cache_ref,
        chunk_profile_ref: &chunk_ref,
        policy_refs,
        capability_refs: &capability_refs,
        resource_refs: &resource_refs,
    })
    .map_err(|err| format!("molten execution request failed: {err}"))?;
    let exec_req = parse_job_execution_request_value(&exec_req_val)
        .map_err(|err| format!("molten execution request parse failed: {err}"))?;

    let bootstrap_ref = domain_ref("kiln.jobrunner.peer-bootstrap.v1", host_id);
    let node_id_ref = domain_ref("kiln.jobrunner.node-identity.v1", host_id);
    let worker_req_val = job_worker_request_value(JobWorkerRequestValueInput {
        job_ref: &dag.job_ref,
        target_peer: host_id,
        stage_ids: &stage_ids,
        sync_ref: &sync_req.request_ref,
        admission_ref: &admission_receipt.receipt_ref,
        execution_request_ref: &exec_req.request_ref,
        authority_refs: &capability_refs,
        resource_refs: &resource_refs,
        peer_bootstrap_refs: &[bootstrap_ref],
        node_identity_refs: &[node_id_ref],
        evidence_refs: &provenance_refs,
    })
    .map_err(|err| format!("molten worker request failed: {err}"))?;
    let worker_request = parse_job_worker_request_value(&worker_req_val, &CanonicalAmbientTokenOrder)
        .map_err(|err| format!("molten worker request parse failed: {err}"))?;

    let effect_manifest_ref = node
        .effect_manifest_refs
        .first()
        .cloned()
        .unwrap_or_else(|| domain_ref("kiln.jobrunner.effect-manifest.v1", "build"));
    let size_bound_ref = content_ref_from_bytes(b"kiln.jobrunner.closure-size-bound.v1");
    let replay_nonce_ref = domain_ref(
        "kiln.jobrunner.remote-exec.nonce.v1",
        &format!("{}:{host_id}:{step_id}", dag.job_ref),
    );
    let descriptor_val = remote_execution_closure_descriptor_value(
        &RemoteExecutionClosureDescriptorInput {
            root_artifact_ref: stage_artifact_ref.clone(),
            dependency_refs: closure_deps,
            closure_digest_ref: None,
            artifact_kind: "kiln-jobrunner-step-v1".to_owned(),
            size_bound_ref,
            effect_manifest_ref: effect_manifest_ref.clone(),
            handler_profile: DEFAULT_HANDLER_PROFILE.to_owned(),
            policy_refs: policy_refs.to_vec(),
            evidence_refs: provenance_refs.clone(),
            replay_nonce_ref,
        },
    )
    .map_err(|err| format!("molten closure descriptor failed: {err}"))?;

    let reply_route_ref = domain_ref("kiln.jobrunner.reply-route.v1", host_id);
    let remote_req_val = remote_execution_request_value(
        &RemoteExecutionRequestInput {
            execution_id: format!("jobrunner:{host_id}:{step_id}"),
            root_artifact_ref: stage_artifact_ref,
            closure_descriptor: descriptor_val.clone(),
            entrypoint_id: step_id.to_owned(),
            argument: record(
                "kiln-jobrunner-step-arg-v1",
                vec![string(&dag.job_ref), string(step_id), string(host_id)],
            ),
            effect_manifest_ref,
            handler_profile: DEFAULT_HANDLER_PROFILE.to_owned(),
            capability_refs: capability_refs.clone(),
            policy_refs: policy_refs.to_vec(),
            provenance_refs: provenance_refs.clone(),
            source_gate_refs: source_gate_refs.clone(),
            resource_refs: resource_refs.clone(),
            reply_route_ref,
            evidence_refs: provenance_refs.clone(),
        },
        &CanonicalAmbientTokenOrder,
    )
    .map_err(|err| format!("molten remote execution request failed: {err}"))?;

    let closure_plan = plan_remote_execution_closure(RemoteExecutionClosurePlanInput {
        closure_descriptor: descriptor_val,
        receiver_present_refs: Vec::new(),
        sender_payload_refs: Vec::new(),
    })
    .map_err(|err| format!("molten closure plan failed: {err}"))?;

    let fetched = closure_plan.selected_fetch_refs.clone();
    let handler_admission_ref =
        domain_ref("kiln.jobrunner.handler-admission.v1", DEFAULT_HANDLER_PROFILE);
    let closure_admission = admit_remote_execution(RemoteExecutionAdmissionInput {
        request: remote_req_val,
        closure_plan: closure_plan.value,
        fetched_refs: fetched.clone(),
        verified_artifact_refs: fetched,
        admitted_capability_refs: capability_refs,
        handler_profile_admission_ref: handler_admission_ref,
        local_policy_refs: policy_refs.to_vec(),
        provenance_receipt_refs: provenance_refs.clone(),
        source_gate_receipt_refs: source_gate_refs,
        resource_receipt_refs: resource_refs,
        evidence_refs: provenance_refs,
    })
    .map_err(|err| format!("molten remote execution admission error: {err}"))?;
    if closure_admission.decision != "pass" {
        return Err(format!(
            "molten remote execution admission denied for {step_id} on {host_id}: {}",
            closure_admission.diagnostics.join("; ")
        ));
    }

    Ok(OffloadBinding {
        host_id: host_id.to_owned(),
        admission_receipt_ref: admission_receipt.receipt_ref,
        closure_admission,
        _worker_request: worker_request,
    })
}

struct FactInput<'a> {
    job_ref: &'a str,
    event: &'a str,
    step_id: &'a str,
    host_id: &'a str,
    attempt_id: &'a str,
    receipt_ref: &'a str,
    output_ref: &'a str,
    detail: &'a str,
}

fn build_fact(input: FactInput<'_>) -> RuntimeValue {
    RuntimeValue::new(record(
        "kiln-jobrunner-lifecycle-v1",
        vec![
            string(LIFECYCLE_SCHEMA),
            record("job", vec![string(input.job_ref)]),
            record("event", vec![string(input.event)]),
            record("step", vec![string(input.step_id)]),
            record("host", vec![string(input.host_id)]),
            record("attempt", vec![string(input.attempt_id)]),
            record("receipt", vec![string(input.receipt_ref)]),
            record("output", vec![string(input.output_ref)]),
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

fn stage_kind_for(step: &MoltenStepSpec, has_dependents: bool) -> &'static str {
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

const fn op_for_kind(kind: &str) -> &'static str {
    match kind.as_bytes() {
        b"source" => "source",
        b"materialize" => "materialize",
        b"filter" => "keep-all",
        b"reduce" => "concat-lists",
        _ => "identity",
    }
}

const fn effect_label(effect: StepEffectKind) -> &'static str {
    match effect {
        StepEffectKind::ReadOnly => "read_only",
        StepEffectKind::Build => "build",
        StepEffectKind::Test => "test",
        StepEffectKind::CachePublish => "cache_publish",
        StepEffectKind::ProductionDeploy => "production_deploy",
        StepEffectKind::SecretAccess => "secret_access",
    }
}

fn domain_ref(domain: &str, seed: &str) -> String {
    let payload = record("domain-ref-v1", vec![string(domain), string(seed)]);
    canonical_hash(&payload)
}

fn deterministic_seed(job_ref: &str) -> u64 {
    let hash = blake3::hash(job_ref.as_bytes());
    let bytes = hash.as_bytes();
    let mut acc = 0_u64;
    for byte in bytes.iter().take(8) {
        acc = (acc << 8) | u64::from(*byte);
    }
    acc.max(1)
}

/// Construct a canonical packed Preserves value describing a completed step
/// execution for `molten_job_dag_core` output routing and dataspace eventing.
#[must_use]
pub fn canonical_step_output_value(node_id: &str, attempt_id: &str, exit_code: i32) -> PackedValue {
    record(
        "kiln-step-result-v1",
        vec![
            string(node_id),
            string(attempt_id),
            string(exit_code.to_string()),
        ],
    )
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::ci_scheduler::{CapabilityTier, StepNode};
    use kiln_types::{Alias, CandidateId};

    use super::*;

    type TestResult = Result<(), String>;

    fn alias(raw: &str) -> Result<Alias, String> {
        Alias::new(raw).map_err(|err| format!("{}: {}", err.code, err.message))
    }

    fn diamond_plan() -> Result<StepPlan, String> {
        Ok(StepPlan {
            candidate_id: CandidateId::new("cand-jobrunner-diamond")
                .map_err(|err| format!("{}: {}", err.code, err.message))?,
            capability_tier: CapabilityTier::TrustedCanonical,
            steps: vec![
                StepNode {
                    id: alias("fetch")?,
                    kind: alias("jobrunner-step")?,
                    effect: StepEffectKind::ReadOnly,
                    depends_on: Vec::new(),
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    retry_limit: 1,
                },
                StepNode {
                    id: alias("build_a")?,
                    kind: alias("jobrunner-step")?,
                    effect: StepEffectKind::Build,
                    depends_on: vec![alias("fetch")?],
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    retry_limit: 1,
                },
                StepNode {
                    id: alias("build_b")?,
                    kind: alias("jobrunner-step")?,
                    effect: StepEffectKind::Build,
                    depends_on: vec![alias("fetch")?],
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    retry_limit: 1,
                },
                StepNode {
                    id: alias("verify")?,
                    kind: alias("jobrunner-step")?,
                    effect: StepEffectKind::Test,
                    depends_on: vec![alias("build_a")?, alias("build_b")?],
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    retry_limit: 1,
                },
            ],
        })
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn jobrunner_diamond_dag_offloads_across_aspen_hosts_deterministically() -> TestResult {
        let plan = diamond_plan()?;
        let pool = MoltenDagHostPool::aspen_fleet()
            .with_override("fetch", "britton-desktop")
            .with_override("build_a", "aspen3")
            .with_override("build_b", "aspen1")
            .with_override("verify", "britton-desktop");

        let execute = || -> Result<MoltenDagExecutionSummary, String> {
            let mut session = MoltenJobDagSession::admit_from_step_plan(&plan, &pool)?;
            assert_eq!(
                session.execution_order(),
                &["fetch", "build_a", "build_b", "verify"]
            );
            assert_eq!(session.host_for("fetch"), Some("britton-desktop"));
            assert_eq!(session.host_for("build_a"), Some("aspen3"));
            assert_eq!(session.host_for("build_b"), Some("aspen1"));

            let empty = BTreeSet::new();
            assert_eq!(session.ready_steps(&empty), vec!["fetch"]);

            session.offload_step("fetch", "att-1")?;
            let fetch_out = canonical_step_output_value("fetch", "att-1", 0);
            session.record_step_completed("fetch", "att-1", fetch_out.clone())?;

            assert_eq!(session.ready_steps(&empty), vec!["build_a", "build_b"]);
            assert_eq!(session.gather_step_inputs("build_a")?, vec![fetch_out.clone()]);
            assert_eq!(session.gather_step_inputs("build_b")?, vec![fetch_out]);

            session.offload_step("build_a", "att-2")?;
            session.offload_step("build_b", "att-3")?;
            let a_out = canonical_step_output_value("build_a", "att-2", 0);
            let b_out = canonical_step_output_value("build_b", "att-3", 0);
            session.record_step_completed("build_a", "att-2", a_out.clone())?;
            session.record_step_completed("build_b", "att-3", b_out.clone())?;

            assert_eq!(session.ready_steps(&empty), vec!["verify"]);
            assert_eq!(session.gather_step_inputs("verify")?, vec![a_out, b_out]);

            session.offload_step("verify", "att-4")?;
            session.record_step_completed(
                "verify",
                "att-4",
                canonical_step_output_value("verify", "att-4", 0),
            )?;
            session.record_dag_terminal(0, false)?;
            Ok(session.summary())
        };

        let first = execute()?;
        let second = execute()?;
        assert_eq!(first, second);
        assert!(first.job_ref.starts_with("blake3:"));
        assert!(first.final_snapshot_ref.starts_with("blake3:"));
        assert_eq!(first.rolled_back_turns, 0);
        assert_eq!(first.committed_turn_refs.len(), 13);
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace.scenario]
    #[test]
    fn jobrunner_faulted_turn_rolls_back_without_corrupting_committed_step_outputs() -> TestResult {
        let plan = diamond_plan()?;
        let pool = MoltenDagHostPool::aspen_fleet();
        let mut session = MoltenJobDagSession::admit_from_step_plan(&plan, &pool)?;

        session.offload_step("fetch", "att-1")?;
        let fetch_out = canonical_step_output_value("fetch", "att-1", 0);
        let expected_hash = canonical_hash(&fetch_out);
        session.record_step_completed("fetch", "att-1", fetch_out)?;

        let snap_before = session.snapshot();
        let snap_ref_before = snap_before.snapshot_ref();

        // Trigger a faulted turn on remote host aspen1.
        let unheld = RuntimeValue::string("phantom-uncommitted-observation");
        let events = session.apply_faulted_turn_rollback("worker:aspen1", unheld)?;
        assert!(events.iter().any(|ev| matches!(
            ev,
            RuntimeEvent::TurnRolledBack { actor, .. } if actor == "worker:aspen1"
        )));
        assert_eq!(session.snapshot_ref(), snap_ref_before);

        // Conflicting duplicate terminal outcome on already-completed step rolls back cleanly.
        let conflict = session.record_step_failed("fetch", "att-1", 1, "late-conflict", true);
        assert!(conflict.is_err());
        assert_eq!(session.snapshot_ref(), snap_ref_before);
        assert_eq!(session.snapshot().assertions.len(), snap_before.assertions.len());
        assert_eq!(session.summary().rolled_back_turns, 2);

        // Committed step output identity remains intact for downstream consumers.
        let routed = session.gather_step_inputs("build_a")?;
        assert_eq!(
            routed.first().map(canonical_hash).as_deref(),
            Some(expected_hash.as_str())
        );
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn jobrunner_rejects_cyclic_dag_and_missing_dependency_edges_fail_closed() -> TestResult {
        let pool = MoltenDagHostPool::aspen_fleet();
        let cyclic = vec![
            MoltenStepSpec {
                node_id: "a".to_owned(),
                depends_on: vec!["b".to_owned()],
                effect: StepEffectKind::Build,
                retry_limit: 0,
            },
            MoltenStepSpec {
                node_id: "b".to_owned(),
                depends_on: vec!["a".to_owned()],
                effect: StepEffectKind::Build,
                retry_limit: 0,
            },
        ];
        let cycle_err = match MoltenJobDagSession::admit_steps("run-cycle", &cyclic, &pool, None) {
            Ok(_) => return Err("expected cyclic DAG rejection".into()),
            Err(err) => err,
        };
        assert!(cycle_err.contains("cyclic"));

        let missing = vec![MoltenStepSpec {
            node_id: "compile".to_owned(),
            depends_on: vec!["nonexistent".to_owned()],
            effect: StepEffectKind::Build,
            retry_limit: 0,
        }];
        let missing_err =
            match MoltenJobDagSession::admit_steps("run-missing", &missing, &pool, None) {
                Ok(_) => return Err("expected missing dependency rejection".into()),
                Err(err) => err,
            };
        assert!(missing_err.contains("unknown node nonexistent"));
        Ok(())
    }

    // r[verify kiln.aspen_molten.job_dag_dataspace]
    #[test]
    fn jobrunner_rejects_conflicting_duplicate_terminal_outcomes() -> TestResult {
        let plan = diamond_plan()?;
        let pool = MoltenDagHostPool::aspen_fleet();
        let mut session = MoltenJobDagSession::admit_from_step_plan(&plan, &pool)?;

        session.offload_step("fetch", "att-1")?;
        session.record_step_completed(
            "fetch",
            "att-1",
            canonical_step_output_value("fetch", "att-1", 0),
        )?;
        let snap_after_fetch = session.snapshot_ref();

        assert!(
            session
                .record_step_completed(
                    "fetch",
                    "att-1",
                    canonical_step_output_value("fetch", "att-1", 0),
                )
                .is_err()
        );
        assert!(
            session
                .record_step_failed("fetch", "att-1", 1, "dup-fail", true)
                .is_err()
        );
        assert_eq!(session.snapshot_ref(), snap_after_fetch);

        session.record_dag_terminal(0, false)?;
        let snap_terminal = session.snapshot_ref();
        assert!(session.record_dag_terminal(1, false).is_err());
        assert_eq!(session.snapshot_ref(), snap_terminal);
        Ok(())
    }
}
