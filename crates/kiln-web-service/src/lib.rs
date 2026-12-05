//! Authenticated single-tenant CI application shell; provider mechanisms stay behind ports.

mod accessmod;
pub mod access {
    pub use crate::accessmod::*;
}
pub(crate) mod assets;
mod automod;
pub mod automation {
    pub use crate::automod::*;
}
pub mod badges;
mod blobvault;
pub mod cache {
    pub use crate::blobvault::*;
}
pub use kiln_cairn_service::cairn_authoring;
pub use kiln_cairn_service::cairn_workspace;
mod campaigncontrols;
pub mod campaign_controls {
    pub use crate::campaigncontrols::*;
}
mod ciproj;
pub mod ci_projection {
    pub use crate::ciproj::*;
}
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
mod deliveryobs;
mod devcli;
pub mod developer {
    pub use crate::devcli::*;
}
mod dispatchrec;
pub mod dispatch_recovery {
    pub use crate::dispatchrec::*;
}
mod egglogcheck;
pub mod egglog_verify {
    pub use crate::egglogcheck::*;
}
pub mod engine;
mod execartifacts;
pub mod execution;
pub mod execution_artifacts {
    pub use crate::execartifacts::*;
}
pub mod fanouts;
mod syndication;
pub mod feeds {
    pub use crate::syndication::*;
}
pub mod fleet;
mod guestmove;
mod upstreamfleet;
pub mod guest_move {
    pub use crate::guestmove::*;
}
pub mod host;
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
mod latticedrafts;
pub mod lattice_drafts {
    pub use crate::latticedrafts::*;
}
pub mod mantle;
pub use kiln_review_service::monorepo;
pub use kiln_review_service::preview;
mod cfgmodel;
pub mod profile {
    pub use crate::cfgmodel::*;
}
pub mod pulse;
pub use kiln_review_service::reports;
mod repocatalog;
pub mod repository_catalog {
    pub use crate::repocatalog::*;
}
pub use kiln_review_service::reviews;
pub use kiln_review_service::rollups;
pub mod runbooks;
mod runtimeev;
pub mod runtime_evidence {
    pub use crate::runtimeev::*;
}
mod cadence;
pub mod schedule {
    pub use crate::cadence::*;
}
mod treebundle;
pub mod snapshot {
    pub use crate::treebundle::*;
}
pub mod sources;
mod swarmview;
pub mod swarm_view {
    pub use crate::swarmview::*;
}
mod metricswire;
pub mod telemetry {
    pub use crate::metricswire::*;
}
pub use kiln_cairn_service::work;
mod jobrunner;
pub mod worker {
    pub use crate::jobrunner::*;
}

mod auth;
pub mod server;
mod wsconfig;
pub mod workspace_config {
    pub use crate::wsconfig::*;
}
