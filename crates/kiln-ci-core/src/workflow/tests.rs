use alloc::vec;

use super::*;

const MAX_NODES: usize = 8;
const MAX_EDGES: usize = 16;
const MAX_LOG_REFERENCES: usize = 8;
const MAX_LOG_READ_BYTES: usize = 4096;
const MAX_TOTAL_LOG_BYTES: usize = 16384;
const TERMINAL_SEQUENCE: u64 = 4;

fn alias(value: &str) -> Alias {
    Alias::new(value).unwrap_or_else(|_| unreachable!())
}

fn external(kind: &str, value: &str) -> ExternalRef {
    ExternalRef::new("lattice", kind, value).unwrap_or_else(|_| unreachable!())
}

fn plan() -> WorkflowEffectPlan {
    WorkflowEffectPlan::sample_build_test(
        "linux-x86_64",
        WorkflowControls {
            cancel: true,
            pause: true,
            resume: true,
        },
        WorkflowBounds {
            max_nodes: MAX_NODES,
            max_edges: MAX_EDGES,
            max_log_references: MAX_LOG_REFERENCES,
            max_log_read_bytes: MAX_LOG_READ_BYTES,
            max_total_log_bytes: MAX_TOTAL_LOG_BYTES,
        },
    )
    .unwrap_or_else(|_| unreachable!())
}

fn completed(plan: &WorkflowEffectPlan) -> WorkflowObservation {
    WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow: external("workflow", "workflow"),
        execution: external("execution", "execution"),
        sequence: TERMINAL_SEQUENCE,
        state: WorkflowState::Completed,
        terminal: true,
        successful: true,
        outcome: Outcome::Success,
        nodes: vec![
            WorkflowNodeObservation {
                node_id: alias("build"),
                state: WorkflowNodeState::Completed,
                terminal: true,
                successful: true,
                adapter: external("adapter", "build-adapter"),
                receipt: Some(external("receipt", "build-receipt")),
            },
            WorkflowNodeObservation {
                node_id: alias("test"),
                state: WorkflowNodeState::Completed,
                terminal: true,
                successful: true,
                adapter: external("adapter", "test-adapter"),
                receipt: Some(external("receipt", "test-receipt")),
            },
        ],
        logs: Vec::new(),
        receipt: Some(external("receipt", "workflow-receipt")),
    }
}

// r[verify kiln.lattice.request.scenario.valid]
#[test]
fn ordered_acyclic_plan_is_admitted() {
    assert_eq!(validate_workflow_plan(&plan()), Ok(()));
}

// r[verify kiln.lattice.request.scenario.graph]
#[test]
fn cyclic_plan_is_rejected() {
    let mut plan = plan();
    plan.edges.push(WorkflowEdge {
        source: alias("test"),
        target: alias("build"),
    });
    assert!(validate_workflow_plan(&plan).is_err());
}

// r[verify kiln.lattice.observation.scenario.complete]
#[test]
fn linked_completion_maps_to_success() {
    let plan = plan();
    assert_eq!(
        admit_workflow_observation(&plan, &completed(&plan)),
        Ok(Outcome::Success)
    );
}

// r[verify kiln.lattice.observation.scenario.pause]
#[test]
fn paused_execution_cannot_claim_terminal_success() {
    let plan = plan();
    let mut observation = completed(&plan);
    observation.state = WorkflowState::Paused;
    assert!(admit_workflow_observation(&plan, &observation).is_err());
}

// r[verify kiln.lattice.reconciliation.scenario.stale]
#[test]
fn stale_attempt_is_rejected() {
    let plan = plan();
    let mut observation = completed(&plan);
    observation.attempt_id = AttemptId::new("stale-attempt").unwrap_or_else(|_| unreachable!());
    assert!(admit_workflow_observation(&plan, &observation).is_err());
}
