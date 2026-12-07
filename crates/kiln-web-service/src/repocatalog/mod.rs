//! Durable operator-guarded repository catalog and read-only local/fleet aggregator.
//!
//! Persists imported remote/mirror registrations atomically in
//! `<state_directory>/repositories.json` with `request_id` replay/conflict
//! protection, observes coordinator-local checkouts (`git`, `jj`, `pijul`, and
//! `.cairn/changes` counts) strictly read-only, fetches proxied Fleet local
//! copies when configured, and reconciles everything via
//! [`kiln_ci_core::repository_catalog::reconcile_catalog`].
//!
//! Radicle RIDs are recorded strictly as read-only declarations; this module
//! never invokes Radicle init, signing, push, sync, or mirror publication.

mod gather;
mod model;
mod mutations;
mod store;
#[cfg(test)]
mod tests;
mod walk;

pub use self::model::{
    CatalogSourcesStatus, CatalogSummary, ConfiguredSource, HostCensusSummary, MutationResponse,
    RepositoriesResponse, SourceHealthStatus,
};

/// Maximum number of coordinator-local checkouts inspected per census.
pub const MAX_LOCAL_SCAN: usize = 128;
pub(super) const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_ERROR_BYTES: usize = 240;

pub(super) const REPOSITORIES_SCHEMA: &str = "kiln.repositories.v1";
pub(super) const MUTATION_SCHEMA: &str = "kiln.repository-mutation.v1";

pub(super) const CATALOG_NON_CLAIMS: [&str; 3] = [
    "Catalog registration does not grant CI workflow execution or Fleet agent dispatch.",
    "Observed remotes and local copies are read-only snapshots and do not prove upstream reachability or publication.",
    "Radicle RIDs are recorded as read-only declarations; Kiln performs no Radicle initialization, signing, push, or mirror publication.",
];

/// Stateful service managing the durable repository catalog and census aggregation.
pub struct CatalogService {
    state_directory: std::path::PathBuf,
    coordinator_machine: String,
    projects: Vec<model::ConfiguredProject>,
    sources: Vec<ConfiguredSource>,
    scan_roots: Vec<std::path::PathBuf>,
    store_lock: std::sync::Mutex<()>,
    save_seq: std::sync::atomic::AtomicU64,
    cached_snapshot: std::sync::Mutex<Option<RepositoriesResponse>>,
}

impl std::fmt::Debug for CatalogService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CatalogService")
            .field("state_directory", &self.state_directory)
            .field("coordinator_machine", &self.coordinator_machine)
            .field("projects", &self.projects.len())
            .field("sources", &self.sources.len())
            .field("scan_roots", &self.scan_roots.len())
            .finish_non_exhaustive()
    }
}

impl CatalogService {
    /// Construct a new catalog service bound to the service's state directory and configured roots.
    #[must_use]
    pub fn new(
        profile: &crate::profile::ServiceProfile,
        sources: Vec<ConfiguredSource>,
        scan_roots: Vec<std::path::PathBuf>,
    ) -> Self {
        Self {
            state_directory: profile.state_directory.clone(),
            coordinator_machine: store::resolve_coordinator_machine(),
            projects: profile
                .projects
                .iter()
                .map(model::ConfiguredProject::from)
                .collect(),
            sources,
            scan_roots,
            store_lock: std::sync::Mutex::new(()),
            save_seq: std::sync::atomic::AtomicU64::new(0),
            cached_snapshot: std::sync::Mutex::new(None),
        }
    }

    /// Dispatch `/api/repositories*` HTTP requests after caller authentication.
    pub(crate) fn response(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: crate::engine::Role,
        fleet: Option<&crate::fleet::Client>,
    ) -> crate::engine::ApiResponse {
        if role == crate::engine::Role::Worker {
            return error_json(
                403,
                "repositories_forbidden",
                "worker role cannot access repositories",
            );
        }
        if target.contains('#')
            || target
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        {
            return error_json(
                400,
                "repository_query_invalid",
                "request target contains invalid characters",
            );
        }
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (target, None),
        };
        if query.is_some() {
            return error_json(
                400,
                "repository_query_invalid",
                "repository endpoints do not accept query parameters",
            );
        }
        let Some(rest) = path.strip_prefix("/api/repositories") else {
            return error_json(404, "not_found", "unknown repository route");
        };
        self.route_request(method, rest, body, role, fleet)
    }

    fn route_request(
        &self,
        method: &str,
        rest: &str,
        body: &[u8],
        role: crate::engine::Role,
        fleet: Option<&crate::fleet::Client>,
    ) -> crate::engine::ApiResponse {
        match (method, rest) {
            ("GET", "") if !body.is_empty() => error_json(
                400,
                "unexpected_body",
                "GET /api/repositories takes no body",
            ),
            ("GET", "") => self.handle_list(fleet),
            ("POST", "") => error_json(
                405,
                "method_not_allowed",
                "POST /api/repositories is not allowed",
            ),
            ("POST", "/import") => self.require_operator(role, "import repositories", || {
                self.handle_import(body, fleet)
            }),
            ("POST", "/refresh") => {
                self.require_operator(role, "refresh census", || self.handle_refresh(body, fleet))
            }
            ("GET", "/import" | "/refresh") => {
                error_json(405, "method_not_allowed", "mutation endpoint requires POST")
            }
            ("POST", suffix) => self.require_operator(role, "mutate repositories", || {
                let Some(inner) = suffix.strip_prefix('/') else {
                    return error_json(404, "not_found", "unknown repository route");
                };
                let Some((id_hex, action)) = inner.split_once('/') else {
                    return error_json(404, "not_found", "unknown repository route");
                };
                match action {
                    "mirrors" => self.handle_attach_mirror(id_hex, body, fleet),
                    "remove" => self.handle_remove(id_hex, body),
                    _ => error_json(404, "not_found", "unknown repository action"),
                }
            }),
            ("GET", suffix) if suffix.ends_with("/mirrors") || suffix.ends_with("/remove") => {
                error_json(405, "method_not_allowed", "mutation endpoint requires POST")
            }
            _ => error_json(404, "not_found", "unknown repository route"),
        }
    }

    fn require_operator(
        &self,
        role: crate::engine::Role,
        action: &str,
        handler: impl FnOnce() -> crate::engine::ApiResponse,
    ) -> crate::engine::ApiResponse {
        if role != crate::engine::Role::Operator {
            return error_json(
                403,
                "operator_required",
                &format!("operator role required to {action}"),
            );
        }
        handler()
    }

    /// Return a deterministic version/digest string for SSE change detection.
    #[must_use]
    pub fn catalog_digest(&self) -> String {
        let _guard = self.store_lock.lock().unwrap_or_else(|e| e.into_inner());
        let loaded = self
            .load_store()
            .unwrap_or_else(|_| model::CatalogStore::default());
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.repositories.digest.v1\0");
        if let Ok(bytes) = serde_json::to_vec(&loaded.records) {
            hasher.update(&bytes);
        }
        hasher.finalize().to_hex().to_string()
    }
}

pub(super) fn truncate_text(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > max_bytes {
            break;
        }
        end = next;
    }
    input.get(..end).unwrap_or("").to_owned()
}

pub(super) fn json_api_response<T: serde::Serialize>(
    status: u16,
    value: &T,
) -> crate::engine::ApiResponse {
    match serde_json::to_vec(value) {
        Ok(body) if body.len() <= MAX_RESPONSE_BYTES => crate::engine::ApiResponse {
            status,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        _ => error_json(
            503,
            "repository_response_too_large",
            "repository response exceeded bounded size",
        ),
    }
}

pub(super) fn error_json(status: u16, code: &str, message: &str) -> crate::engine::ApiResponse {
    let body = serde_json::json!({ "code": code, "message": message })
        .to_string()
        .into_bytes();
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body,
        download_name: None,
        headers: vec![("Cache-Control", "no-store".to_owned())],
    }
}
