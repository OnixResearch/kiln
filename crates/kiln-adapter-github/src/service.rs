use std::path::Path;

use kiln_ci_core::forge_projection::{CandidateBinding, StatusUpdate};
use kiln_ci_core::workflow::{WorkflowEffectPlan, WorkflowSourceContext};
use kiln_forge_shell::outbox_store::OutboxStoreSchema;
pub use kiln_forge_shell::service_runtime::error_code;
use kiln_forge_shell::service_runtime::{
    ForgeRunRecord, ForgeServiceDriver, ForgeStatusPlan, ForgeStatusRecord, PlanEventInputs,
    ServiceSchema, WorkflowEdgeSpec, WorkflowNodeSpec, WorkflowPlanSpec, build_workflow_plan,
    plan_forge_event,
};
use kiln_provider_api::PortResult;
use kiln_types::ContentId;

use crate::events::VerifiedEvent;
use crate::outbox::{FORGE, OUTBOX_SCHEMA, SqliteOutboxStore, update_from_status_plan};
use crate::profile::{AdmittedGithubConfig, GithubConfig, WorkflowConfig};
use crate::replay::SqliteStore;
use crate::status::{StatusPlan, StatusPort, StatusState, admit_plan_for_config, plan_status};

pub use kiln_ci_core::forge_adapter::{PublicationPhase, RunPhase};

pub const RUN_SCHEMA: &str = "kiln.github-run.v1";

const SERVICE_SCHEMA: ServiceSchema = kiln_forge_shell::service_schema!(
    prefix: "github",
    display_name: "GitHub",
    run_schema: RUN_SCHEMA,
    forge: FORGE,
);

pub type StatusRecord = ForgeStatusRecord<StatusPlan>;
pub type RunRecord = ForgeRunRecord<StatusPlan>;

impl ForgeStatusPlan for StatusPlan {
    const SERVICE_SCHEMA: ServiceSchema = SERVICE_SCHEMA;

    fn owner(&self) -> &str {
        &self.owner
    }
    fn repository(&self) -> &str {
        &self.repository
    }
    fn context(&self) -> &str {
        &self.context
    }
    fn revision(&self) -> &str {
        &self.revision
    }
    fn run_identity(&self) -> &ContentId {
        &self.run_identity
    }
    fn status_state(&self) -> StatusState {
        self.state
    }
    fn request_identity(&self) -> PortResult<ContentId> {
        crate::status::request_identity(self)
    }
    fn to_status_update(
        &self,
        binding: &CandidateBinding,
        sequence: u64,
    ) -> PortResult<StatusUpdate> {
        update_from_status_plan(binding, self, sequence)
    }
}

fn workflow_plan_spec(config: &WorkflowConfig) -> WorkflowPlanSpec<'_> {
    WorkflowPlanSpec {
        policy_id: &config.policy_id,
        provider_profile_id: &config.provider_profile_id,
        platform: &config.platform,
        nodes: config
            .nodes
            .iter()
            .map(|node| WorkflowNodeSpec {
                id: &node.id,
                kind: &node.kind,
                effect_class: node.effect_class.into(),
                adapter_kind: &node.adapter_kind,
                operation_identity: &node.operation_identity,
            })
            .collect(),
        edges: config
            .edges
            .iter()
            .map(|edge| WorkflowEdgeSpec {
                source: &edge.source,
                target: &edge.target,
            })
            .collect(),
        controls: config.controls,
        bounds: config.bounds,
    }
}

pub fn workflow_plan(
    config: &WorkflowConfig,
    run: &ContentId,
    pipeline: &ContentId,
    candidate: &ContentId,
    source: Option<WorkflowSourceContext>,
) -> PortResult<WorkflowEffectPlan> {
    build_workflow_plan(
        &SERVICE_SCHEMA,
        &workflow_plan_spec(config),
        run,
        pipeline,
        candidate,
        source,
    )
}

// r[impl kiln.github.workflow]
// r[impl kiln.github.replay]
pub fn plan_event(admitted: &AdmittedGithubConfig, event: &VerifiedEvent) -> PortResult<RunRecord> {
    let spec = workflow_plan_spec(&admitted.config.workflow);
    plan_forge_event(
        &PlanEventInputs {
            profile_identity: &admitted.identity,
            pipeline_identity: &admitted.pipeline_identity,
            candidate_identity: event.candidate_identity(),
            repository: event.repository(),
            revision: event.revision(),
        },
        &spec,
        |revision, identity| {
            plan_status(
                &admitted.config.status,
                revision,
                identity,
                StatusState::Pending,
            )
        },
    )
}

#[derive(Debug)]
struct GithubServiceDriver(GithubConfig);

impl GithubServiceDriver {
    const fn new(config: GithubConfig) -> Self {
        Self(config)
    }
}

impl ForgeServiceDriver for GithubServiceDriver {
    type Plan = StatusPlan;

    fn status_owner(&self) -> &str {
        &self.0.status.owner
    }
    fn status_repository(&self) -> &str {
        &self.0.status.repository
    }
    fn replay_database_path(&self) -> &Path {
        &self.0.replay_database_path
    }
    fn maximum_active_runs(&self) -> usize {
        self.0.maximum_active_runs
    }
    fn maximum_workflow_polls(&self) -> usize {
        self.0.maximum_workflow_polls
    }
    fn outbox_schema(&self) -> OutboxStoreSchema {
        OUTBOX_SCHEMA
    }
    fn plan_status(
        &self,
        revision: &str,
        run_identity: ContentId,
        state: StatusState,
    ) -> PortResult<Self::Plan> {
        plan_status(&self.0.status, revision, run_identity, state)
    }
    fn admit_plan(&self, plan: &Self::Plan) -> PortResult<()> {
        // Fail closed before anything is queued or written: the shadow
        // context is published only under an admitted isolation policy.
        admit_plan_for_config(&self.0.status, plan)
    }
}

// r[impl kiln.github.workflow]
// r[impl kiln.github.status]
// r[impl kiln.ci.forge.outbox]
kiln_forge_shell::define_forge_service!(
    pub struct GithubService<W, P>;
    config: GithubConfig,
    store: SqliteStore,
    outbox_store: SqliteOutboxStore,
    run_record: RunRecord,
    status_port: StatusPort,
    status_plan: StatusPlan,
    driver: GithubServiceDriver,
);
