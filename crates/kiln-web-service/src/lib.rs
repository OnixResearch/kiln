//! Authenticated single-tenant CI application shell; provider mechanisms stay behind ports.

mod accessmod;
pub mod access {
    pub use crate::accessmod::*;
}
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
mod metricswire;
pub mod sources;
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

pub(crate) fn json_value_response(
    status: u16,
    value: serde_json::Value,
) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: value.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

/// Return `true` when `path` is absolute and contains only root and normal components.
#[must_use]
pub fn is_clean_absolute_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| {
            matches!(
                part,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
}

/// Return `true` when `path` is a clean absolute path other than `/`.
#[must_use]
pub fn is_clean_nonroot_absolute_path(path: &std::path::Path) -> bool {
    path != std::path::Path::new("/") && is_clean_absolute_path(path)
}

pub(crate) fn parse_lower_hex64_content_id(raw: &str) -> Option<kiln_types::ContentId> {
    if !kiln_types::is_hex64(raw) {
        return None;
    }
    kiln_types::ContentId::from_blake3_hex(raw.to_owned()).ok()
}

pub(crate) fn is_failed_outcome(outcome: kiln_ci_core::domain::Outcome) -> bool {
    matches!(
        outcome,
        kiln_ci_core::domain::Outcome::DomainFailure
            | kiln_ci_core::domain::Outcome::Denied
            | kiln_ci_core::domain::Outcome::TimedOut
            | kiln_ci_core::domain::Outcome::ProviderError
    )
}

pub(crate) fn encode_json_no_store_response<T: serde::Serialize>(
    value: &T,
    error_code: &'static str,
) -> crate::engine::ApiResponse {
    match serde_json::to_vec(value) {
        Ok(body) => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        Err(_) => crate::server::wire::framing::error_response(500, error_code),
    }
}

pub(crate) fn fetch_fleet_json(
    fleet: Option<&crate::fleet::Client>,
    path: &str,
) -> Option<serde_json::Value> {
    fleet.and_then(|client| {
        client
            .call("GET", path, None)
            .ok()
            .filter(|reply| (200..300).contains(&reply.status))
            .and_then(|reply| serde_json::from_slice(&reply.body).ok())
    })
}

pub(crate) fn load_admitted_json<T, E>(
    path: &std::path::Path,
    max_bytes: usize,
    map_read_err: impl FnOnce(String) -> E,
    parse_error: E,
    admit: impl FnOnce(&T) -> Result<(), E>,
) -> Result<T, E>
where
    T: serde::de::DeserializeOwned,
{
    let bytes = crate::worker::files::regular(path, max_bytes, false).map_err(map_read_err)?;
    let parsed: T = serde_json::from_slice(&bytes).map_err(|_| parse_error)?;
    admit(&parsed)?;
    Ok(parsed)
}

pub(crate) fn load_named_json<T>(
    path: &std::path::Path,
    max_bytes: usize,
    label: &str,
    admit: impl FnOnce(&T) -> Result<(), String>,
) -> Result<T, String>
where
    T: serde::de::DeserializeOwned,
{
    load_admitted_json(
        path,
        max_bytes,
        |_| format!("{label} unavailable or unsafe"),
        format!("{label} malformed"),
        admit,
    )
}
