//! Authenticated single-tenant CI application shell; provider mechanisms stay behind ports.

pub mod access;
pub mod automation;
pub mod badges;
pub mod cache;
pub use kiln_cairn_service::cairn_authoring;
pub use kiln_cairn_service::cairn_workspace;
pub mod campaign_controls;
pub mod cobs;
pub mod cockpit;
pub mod code_review {
    pub use kiln_review_service::code_review::*;

    /// Read the current review store and canonical CI projection for a native Git effect boundary.
    pub fn observe_native_git_authority_from_profiles(
        service_profile_path: &std::path::Path,
        review_profile_path: &std::path::Path,
        change_id: &str,
        actor: &str,
    ) -> Result<kiln_implementer::native_publication::NativeGitReviewAuthority, String> {
        let service = crate::profile::ServiceProfile::load(service_profile_path)?;
        let ci = crate::engine::read_only_code_review_ci(&service)?;
        kiln_review_service::code_review::observe_native_git_authority_with(
            &service,
            review_profile_path,
            change_id,
            actor,
            &ci,
        )
    }
}
mod delivery_observations;
pub mod developer;
pub mod dispatch_recovery;
pub mod egglog_verify;
pub mod engine;
pub mod execution;
pub mod execution_artifacts;
pub mod fanouts;
pub mod feeds;
pub mod fleet;
pub mod guest_move;
pub mod implementation_campaign {
    pub use kiln_cairn_service::implementation_campaign::*;

    pub fn run_cli_args(arguments: &[String]) -> Result<String, String> {
        kiln_cairn_service::implementation_campaign::run_cli_args_with(
            arguments,
            Some(crate::code_review::observe_native_git_authority_from_profiles),
        )
    }

    pub fn continue_cli_args(arguments: &[String]) -> Result<String, String> {
        kiln_cairn_service::implementation_campaign::continue_cli_args_with(
            arguments,
            Some(crate::code_review::observe_native_git_authority_from_profiles),
        )
    }
}
pub use kiln_cairn_service::inventory;
pub use kiln_cairn_service::inventory_collection;
pub use kiln_cairn_service::lattice_authoring;
pub mod lattice_drafts;
pub use kiln_review_service::monorepo;
pub use kiln_review_service::preview;
pub mod profile;
pub use kiln_review_service::reports;
pub mod repository_catalog;
pub use kiln_review_service::reviews;
pub use kiln_review_service::rollups;
pub mod runbooks;
pub mod runtime_evidence;
pub mod schedule;
pub mod snapshot;
pub mod sources;
pub mod swarm_view;
pub mod telemetry;
pub use kiln_cairn_service::work;
pub mod worker;

mod auth;
pub mod server;
pub mod workspace_config;
