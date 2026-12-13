use crate::profile::AdmittedGithubConfig;
use crate::replay::REPLAY_SCHEMA;
use crate::service::RunRecord;

// r[impl kiln.dashboard.repositories.github_export]
// The profile is admitted, but its secret references are never resolved here.
kiln_forge_shell::define_forge_export!(
    prefix: "github",
    display_name: "GitHub",
    observation_schema: "kiln.github-observation.v1",
    admitted_config: AdmittedGithubConfig,
    replay_schema: REPLAY_SCHEMA,
    run_record: RunRecord,
);
