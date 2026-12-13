use crate::profile::AdmittedGiteaConfig;
use crate::replay::REPLAY_SCHEMA;
use crate::service::RunRecord;

// r[impl kiln.dashboard.repositories.gitea_export]
// The profile is admitted, but its secret references are never resolved here.
kiln_forge_shell::define_forge_export!(
    prefix: "gitea",
    display_name: "Gitea",
    observation_schema: "kiln.gitea-observation.v1",
    admitted_config: AdmittedGiteaConfig,
    replay_schema: REPLAY_SCHEMA,
    run_record: RunRecord,
);
