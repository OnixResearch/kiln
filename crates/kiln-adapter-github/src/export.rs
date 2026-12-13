use std::path::Path;

pub use kiln_ci_core::forge_adapter::{
    MAXIMUM_EVENT_IDENTITY_BYTES, MAXIMUM_OBSERVATION_EXPORT_BYTES as MAXIMUM_EXPORT_BYTES,
};
use kiln_forge_shell::export_store::{
    ExportRequest, ExportSchema, encode_observation as encode_shared_observation,
    export_observation as export_shared_observation,
};
use kiln_provider_api::PortResult;
use kiln_types::ContentId;

use crate::profile::AdmittedGithubConfig;
use crate::replay::REPLAY_SCHEMA;
use crate::service::RunRecord;

pub const OBSERVATION_SCHEMA: &str = "kiln.github-observation.v1";

const EXPORT_SCHEMA: ExportSchema = kiln_forge_shell::export_schema!(
    prefix: "github",
    display_name: "GitHub",
    observation_schema: OBSERVATION_SCHEMA,
);

// r[impl kiln.dashboard.repositories.github_export]
// The profile is admitted, but its secret references are never resolved here.
pub fn encode_observation(
    admitted: &AdmittedGithubConfig,
    run: &ContentId,
    database_snapshot: Option<&Path>,
) -> PortResult<Vec<u8>> {
    encode_shared_observation::<RunRecord>(
        &REPLAY_SCHEMA,
        &EXPORT_SCHEMA,
        &ExportRequest {
            replay_database_path: &admitted.config.replay_database_path,
            profile_identity: &admitted.identity,
            maximum_record_bytes: admitted.config.maximum_record_bytes,
            run,
            database_snapshot,
        },
    )
}

// r[impl kiln.dashboard.repositories.github_export]
pub fn export_observation(
    admitted: &AdmittedGithubConfig,
    profile_path: &Path,
    run: &ContentId,
    output: &Path,
    database_snapshot: Option<&Path>,
) -> PortResult<()> {
    export_shared_observation::<RunRecord>(
        &REPLAY_SCHEMA,
        &EXPORT_SCHEMA,
        &ExportRequest {
            replay_database_path: &admitted.config.replay_database_path,
            profile_identity: &admitted.identity,
            maximum_record_bytes: admitted.config.maximum_record_bytes,
            run,
            database_snapshot,
        },
        profile_path,
        output,
    )
}
