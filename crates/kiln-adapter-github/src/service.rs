use crate::events::VerifiedEvent;
use crate::outbox::{FORGE, OUTBOX_SCHEMA, SqliteOutboxStore, update_from_status_plan};
use crate::profile::{AdmittedGithubConfig, GithubConfig, WorkflowConfig};
use crate::replay::SqliteStore;
use crate::status::{StatusPlan, StatusPort, admit_plan_for_config, plan_status, request_identity};

// r[impl kiln.github.workflow]
// r[impl kiln.github.replay]
// r[impl kiln.github.status]
// r[impl kiln.ci.forge.outbox]
kiln_forge_shell::define_forge_service_module!(
    prefix: "github",
    display_name: "GitHub",
    run_schema: "kiln.github-run.v1",
    forge: FORGE,
    outbox_schema: OUTBOX_SCHEMA,
    pub struct GithubService<W, P>;
    driver: GithubServiceDriver,
    config: GithubConfig,
    admitted_config: AdmittedGithubConfig,
    workflow_config: WorkflowConfig,
    verified_event: VerifiedEvent,
    store: SqliteStore,
    outbox_store: SqliteOutboxStore,
    status_port: StatusPort,
    status_plan: StatusPlan,
    plan_status: plan_status,
    request_identity: request_identity,
    update_from_status_plan: update_from_status_plan,
    // Fail closed before anything is queued or written: the shadow
    // context is published only under an admitted isolation policy.
    admit_plan: |config, plan| admit_plan_for_config(&config.status, plan),
);
