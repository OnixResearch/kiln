mod project;
mod validate;

pub(crate) fn absolute(path: &std::path::Path) -> bool {
    kiln_review_service::support::absolute(path)
}

pub(crate) fn canonical_repository(path: &std::path::Path) -> String {
    kiln_review_service::support::canonical_repository(path)
}

#[doc(hidden)]
pub fn identifier(value: &str) -> bool {
    kiln_review_service::support::identifier(value)
}

pub const PROFILE_SCHEMA: &str = "kiln.web-service.v1";
pub const MAX_PROFILE_BYTES: usize = 1_048_576;

/// Largest admitted automatic failed-node retry count per run lineage.
pub const MAX_RETRY_FAILED: usize = 3;

const fn default_false() -> bool {
    false
}

const fn default_zero() -> usize {
    0
}

fn default_none<T>() -> Option<T> {
    None
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

// r[impl kiln.web.feeds.config]
// r[impl kiln.web.feeds.bounds]
fn default_feed_refresh_interval_ms() -> u64 {
    crate::feeds::DEFAULT_REFRESH_INTERVAL_MS
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceBounds {
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub max_header_bytes: usize,
    pub max_connections: usize,
    pub timeout_seconds: u64,
    pub poll_interval_ms: u64,
    pub max_projects: usize,
    pub max_runs: usize,
    pub max_artifact_bytes: usize,
    pub max_artifacts: usize,
    pub max_run_artifact_bytes: usize,
    pub max_total_artifact_bytes: usize,
    pub max_log_read_bytes: usize,
    pub max_requests: usize,
    pub max_events_per_run: usize,
    pub max_state_bytes: usize,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectProfile {
    pub id: String,
    pub label: String,
    pub repository_path: std::path::PathBuf,
    pub reference: String,
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub admitted_references: Vec<String>,
    pub source_limits: kiln_ci_core::source::GitSnapshotLimits,
    pub workflow: kiln_adapter_github::profile::WorkflowConfig,
    /// Optional native Nix BuildPort action, admitted from service-owned config.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub canonical_nix_build: Option<CanonicalNixBuildProfile>,
    /// Automatic failed-node retries on the exact same source. `0` (the
    /// default) keeps automatic retries disabled; the reviewed upper bound is
    /// [`MAX_RETRY_FAILED`].
    #[serde(default = "default_zero", skip_serializing_if = "is_zero")]
    pub retry_failed: usize,
    /// Optional monorepo path scope; absent keeps repository-wide behaviour.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub scope: Option<kiln_ci_core::monorepo::ProjectScope>,
    /// Operator declaration that this project's execution target runs each job
    /// in a per-job microVM without secrets, workload tokens or cache. Approved
    /// untrusted pull-request runs dispatch only to declared projects.
    #[serde(default = "default_false", skip_serializing_if = "std::ops::Not::not")]
    pub untrusted_capable: bool,
    /// Declared repository visibility for public projections (SVG badges).
    /// Absent means private: gate status is only revealed to authorized
    /// principals until an operator explicitly declares the project public.
    // r[impl kiln.ci.forge.badges]
    #[serde(
        default = "default_private_visibility",
        skip_serializing_if = "is_private_visibility"
    )]
    pub visibility: kiln_ci_core::forge_projection::RepoVisibility,
}

const fn default_private_visibility() -> kiln_ci_core::forge_projection::RepoVisibility {
    kiln_ci_core::forge_projection::RepoVisibility::Private
}

const fn is_private_visibility(value: &kiln_ci_core::forge_projection::RepoVisibility) -> bool {
    value.is_private()
}

/// Explicit operator opt-in for a canonical native Nix CI build action.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalNixBuildProfile {
    pub node_id: String,
    /// Exact provider-native revision whose source-bound derivation is admitted.
    pub source_revision: String,
    pub profile: kiln_adapter_nix::NixBuildProfileConfig,
}

pub fn canonical_nix_build_operation_identity(
    project_id: &str,
    build: &CanonicalNixBuildProfile,
) -> Result<kiln_types::ContentId, String> {
    crate::engine::identity(&(
        "kiln.web.canonical-nix-build.operation.v1",
        project_id,
        &build.node_id,
        &build.profile,
    ))
}

/// Optional repository feed publication and external subscription policy.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedsProfile {
    /// Dedicated read-only feed capability token, distinct from all role tokens.
    pub token_file: std::path::PathBuf,
    pub max_subscriptions: usize,
    pub max_entries_per_feed: usize,
    pub max_feed_bytes: usize,
    pub max_redirects: usize,
    pub timeout_seconds: u64,
    /// Background refresh cadence; `0` keeps refresh operator-only.
    #[serde(default = "default_feed_refresh_interval_ms")]
    pub refresh_interval_ms: u64,
    /// Explicit test/private-network admission. Production profiles keep this false.
    #[serde(default = "default_false", skip_serializing_if = "std::ops::Not::not")]
    pub allow_private_destinations: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceProfile {
    pub schema: String,
    pub service_id: String,
    pub listen_address: std::net::SocketAddr,
    pub origin: String,
    pub tls: kiln_adapter_http_observe::TlsProfile,
    pub operator_token_file: std::path::PathBuf,
    pub worker_token_file: std::path::PathBuf,
    pub state_directory: std::path::PathBuf,
    pub projects: Vec<ProjectProfile>,
    pub bounds: ServiceBounds,
    /// Optional repository feeds; absent keeps both publication and subscriptions disabled.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub feeds: Option<FeedsProfile>,
    /// When true, `/api/sources` and `/api/implementation/cairn` enforce
    /// restricted projection authority and fail closed without an active
    /// `SourceAuthority` / `AudienceView` observer session.
    #[serde(default = "default_false", skip_serializing_if = "std::ops::Not::not")]
    pub restricted_projection: bool,
}

impl kiln_review_service::support::ReviewProjectView for ProjectProfile {
    fn project_id(&self) -> &str {
        &self.id
    }
    fn project_label(&self) -> &str {
        &self.label
    }
    fn repository_path(&self) -> &std::path::Path {
        &self.repository_path
    }
    fn reference(&self) -> &str {
        &self.reference
    }
    fn admitted_references(&self) -> &[String] {
        &self.admitted_references
    }
    fn repository_key(&self) -> String {
        self.repository_key()
    }
    fn has_scope(&self) -> bool {
        self.scope.is_some()
    }
    fn admitted_scope(&self) -> Result<Option<kiln_ci_core::monorepo::AdmittedScope>, String> {
        self.admitted_scope()
    }
    fn untrusted_capable(&self) -> bool {
        self.untrusted_capable
    }
}

impl kiln_review_service::support::ReviewServiceView for ServiceProfile {
    type Project = ProjectProfile;

    fn projects(&self) -> &[Self::Project] {
        &self.projects
    }
}

/// Identify a reviewed workflow target before installing heartbeat authority.
pub fn worker_target_identity(
    provider_profile_id: &str,
    socket_path: &std::path::Path,
    platform: &str,
) -> Result<kiln_types::ContentId, String> {
    crate::engine::identity(&(
        "kiln.web-worker-target.v1",
        provider_profile_id,
        socket_path.to_str().ok_or("worker target path invalid")?,
        platform,
    ))
}

/// Generate a 32-byte feed capability token as 64 lowercase hex bytes.
///
/// The file is created exclusively with mode 0600. An existing file, symlink
/// or relative path is refused; the token is never printed or logged.
pub fn write_feed_token(path: &std::path::Path) -> Result<(), String> {
    write_feed_token_with(path, &crate::host::entropy())
}

pub fn write_feed_token_with(
    path: &std::path::Path,
    entropy: &crate::host::Entropy,
) -> Result<(), String> {
    use std::io::Write as _;
    if !path.is_absolute() {
        return Err("feed token path must be absolute".into());
    }
    let mut seed = [0_u8; 32];
    entropy
        .fill(&mut seed)
        .map_err(|_| "feed token randomness unavailable")?;
    let mut token = String::with_capacity(64);
    for byte in seed {
        use std::fmt::Write as _;
        write!(&mut token, "{byte:02x}").map_err(|_| "feed token encoding failed")?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|_| "feed token path must be new and writable")?;
    if file.write_all(token.as_bytes()).is_err() {
        drop(file);
        if std::fs::remove_file(path).is_err() {
            return Err("feed token write and cleanup failed".into());
        }
        return Err("feed token write failed".into());
    }
    if file.sync_all().is_err() {
        drop(file);
        if std::fs::remove_file(path).is_err() {
            return Err("feed token sync and cleanup failed".into());
        }
        return Err("feed token sync failed".into());
    }
    if let Some(parent) = path.parent()
        && let Ok(directory) = std::fs::File::open(parent)
        && directory.sync_all().is_err()
    {
        return Err("feed token directory sync failed".into());
    }
    Ok(())
}

pub(crate) fn read_token(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let bytes = crate::worker::files::regular(path, 64, true)
        .map_err(|_| "credential must be a bounded owned private regular file")?;
    if bytes.len() != 64 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err("credential must contain exactly 64 ASCII hex bytes".into());
    }
    Ok(bytes)
}
