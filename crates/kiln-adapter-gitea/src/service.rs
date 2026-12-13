use crate::events::VerifiedEvent;
use crate::outbox::{FORGE, OUTBOX_SCHEMA, SqliteOutboxStore, update_from_status_plan};
use crate::profile::{AdmittedGiteaConfig, GiteaConfig, WorkflowConfig};
use crate::replay::SqliteStore;
use crate::status::{StatusPlan, StatusPort, plan_status, request_identity};

// r[impl kiln.gitea.workflow]
// r[impl kiln.gitea.replay]
// r[impl kiln.gitea.status]
// r[impl kiln.ci.forge.outbox]
kiln_forge_shell::define_forge_service_module!(
    prefix: "gitea",
    display_name: "Gitea",
    run_schema: "kiln.gitea-run.v1",
    forge: FORGE,
    outbox_schema: OUTBOX_SCHEMA,
    pub struct GiteaService<W, P>;
    driver: GiteaServiceDriver,
    config: GiteaConfig,
    admitted_config: AdmittedGiteaConfig,
    workflow_config: WorkflowConfig,
    verified_event: VerifiedEvent,
    store: SqliteStore,
    outbox_store: SqliteOutboxStore,
    status_port: StatusPort,
    status_plan: StatusPlan,
    plan_status: plan_status,
    request_identity: request_identity,
    update_from_status_plan: update_from_status_plan,
);
