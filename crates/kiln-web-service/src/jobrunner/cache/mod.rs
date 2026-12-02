//! Worker cache transport uses the same pinned HTTPS/auth client as job ingress.
//! All manifests are verified in full before any restoration writes occur.

mod apply;
mod digest;
mod net;
mod scan;
#[cfg(test)]
mod suite;

pub use self::digest::{
    collect_local, collect_outputs, local_key, require_absent_outputs, restore_local,
};

pub(crate) struct TransferTarget<'a> {
    pub(crate) service: &'a crate::jobrunner::rpc::ServiceClient,
    pub(crate) binding: &'a crate::jobrunner::rpc::http::RunBinding,
    pub(crate) node_id: &'a str,
    pub(crate) config: &'a crate::cache::WorkerCacheProfile,
    pub(crate) checkout: &'a std::path::Path,
}

pub(crate) fn restore(
    target: &TransferTarget<'_>,
    project_id: &str,
) -> Result<(crate::cache::CacheKey, crate::cache::CacheObservation), String> {
    net::restore(target, project_id)
}

/// Caller may only invoke after child success and admitted log/report/artifact
/// ingress. The explicit flag is the authenticated worker's observed evidence;
/// it is not a claim that the cache server independently ran the child.
pub(crate) fn publish(
    target: &TransferTarget<'_>,
    key: &crate::cache::CacheKey,
    is_observed_success: bool,
) -> Result<crate::cache::CacheObservation, String> {
    net::publish(target, key, is_observed_success)
}
