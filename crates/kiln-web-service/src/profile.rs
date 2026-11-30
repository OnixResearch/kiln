use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use kiln_adapter_github::profile::WorkflowConfig;
use kiln_adapter_http_observe::TlsProfile;
use kiln_adapter_lattice::{LatticeAdapterLimits, LatticeProfile};
use kiln_core::monorepo::{AdmittedScope, MAX_PROJECTS_PER_REPOSITORY, ProjectScope, admit_scope};
use kiln_core::source::GitSnapshotLimits;
use kiln_core::types::ProviderProfileId;
use lattice_workflow_transport::{
    PeerPolicy, REQUIRED_NON_CLAIMS, TRANSPORT_PROFILE_SCHEMA, TransportProfile,
    validate_transport_profile,
};
use serde::{Deserialize, Serialize};

pub const PROFILE_SCHEMA: &str = "kiln.web-service.v1";
pub const MAX_PROFILE_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectProfile {
    pub id: String,
    pub label: String,
    pub repository_path: PathBuf,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub admitted_references: Vec<String>,
    pub source_limits: GitSnapshotLimits,
    pub workflow: WorkflowConfig,
    /// Optional native Nix BuildPort action, admitted from service-owned config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_nix_build: Option<CanonicalNixBuildProfile>,
    /// Automatic failed-node retries on the exact same source. `0` (the
    /// default) keeps automatic retries disabled; the reviewed upper bound is
    /// [`MAX_RETRY_FAILED`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retry_failed: usize,
    /// Optional monorepo path scope; absent keeps repository-wide behaviour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ProjectScope>,
    /// Operator declaration that this project's execution target runs each job
    /// in a per-job microVM without secrets, workload tokens or cache. Approved
    /// untrusted pull-request runs dispatch only to declared projects.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted_capable: bool,
}

/// Explicit operator opt-in for a canonical native Nix CI build action.
#[derive(Clone, Debug, Serialize, Deserialize)]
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
) -> Result<kiln_core::ContentId, String> {
    crate::engine::identity(&(
        "kiln.web.canonical-nix-build.operation.v1",
        project_id,
        &build.node_id,
        &build.profile,
    ))
}

/// Largest admitted automatic failed-node retry count per run lineage.
pub const MAX_RETRY_FAILED: usize = 3;

fn is_zero(value: &usize) -> bool {
    *value == 0
}

// r[impl kiln.web.feeds.config]
// r[impl kiln.web.feeds.bounds]
fn default_feed_refresh_interval_ms() -> u64 {
    crate::feeds::DEFAULT_REFRESH_INTERVAL_MS
}

/// Optional repository feed publication and external subscription policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedsProfile {
    /// Dedicated read-only feed capability token, distinct from all role tokens.
    pub token_file: PathBuf,
    pub max_subscriptions: usize,
    pub max_entries_per_feed: usize,
    pub max_feed_bytes: usize,
    pub max_redirects: usize,
    pub timeout_seconds: u64,
    /// Background refresh cadence; `0` keeps refresh operator-only.
    #[serde(default = "default_feed_refresh_interval_ms")]
    pub refresh_interval_ms: u64,
    /// Explicit test/private-network admission. Production profiles keep this false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_private_destinations: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceProfile {
    pub schema: String,
    pub service_id: String,
    pub listen_address: SocketAddr,
    pub origin: String,
    pub tls: TlsProfile,
    pub operator_token_file: PathBuf,
    pub worker_token_file: PathBuf,
    pub state_directory: PathBuf,
    pub projects: Vec<ProjectProfile>,
    pub bounds: ServiceBounds,
    /// Optional repository feeds; absent keeps both publication and subscriptions disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feeds: Option<FeedsProfile>,
    /// When true, `/api/sources` and `/api/implementation/cairn` enforce
    /// restricted projection authority and fail closed without an active
    /// `SourceAuthority` / `AudienceView` observer session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restricted_projection: bool,
}

pub(crate) use kiln_review_service::support::{absolute, canonical_repository, identifier};

impl kiln_review_service::support::ReviewProjectView for ProjectProfile {
    fn project_id(&self) -> &str {
        &self.id
    }
    fn project_label(&self) -> &str {
        &self.label
    }
    fn repository_path(&self) -> &Path {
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
    fn admitted_scope(&self) -> Result<Option<AdmittedScope>, String> {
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
    socket_path: &Path,
    platform: &str,
) -> Result<kiln_core::types::ContentId, String> {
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
pub fn write_feed_token(path: &Path) -> Result<(), String> {
    use std::io::Write as _;
    if !path.is_absolute() {
        return Err("feed token path must be absolute".into());
    }
    let mut seed = [0_u8; 32];
    getrandom::fill(&mut seed).map_err(|_| "feed token randomness unavailable")?;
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
        let _ = std::fs::remove_file(path);
        return Err("feed token write failed".into());
    }
    if file.sync_all().is_err() {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err("feed token sync failed".into());
    }
    if let Some(parent) = path.parent()
        && let Ok(directory) = std::fs::File::open(parent)
    {
        let _ = directory.sync_all();
    }
    Ok(())
}

pub(crate) fn read_token(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = crate::worker::files::regular(path, 64, true)
        .map_err(|_| "credential must be a bounded owned private regular file")?;
    if bytes.len() != 64 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err("credential must contain exactly 64 ASCII hex bytes".into());
    }
    Ok(bytes)
}

/// Identify a reviewed workflow target before installing heartbeat authority.

impl ProjectProfile {
    /// BLAKE3 over the canonical repository path; equal for projects that share it.
    pub fn repository_key(&self) -> String {
        blake3::hash(canonical_repository(&self.repository_path).as_bytes())
            .to_hex()
            .to_string()
    }
    /// Admitted scope, `None` for an unscoped project. Errors name the
    /// project and the offending field.
    pub fn admitted_scope(&self) -> Result<Option<AdmittedScope>, String> {
        self.scope
            .as_ref()
            .map(|scope| admit_scope(&self.id, scope).map_err(|error| error.to_string()))
            .transpose()
    }
    /// API projection of the admitted scope with its project-bound identity.
    pub fn scope_view(&self) -> Result<serde_json::Value, String> {
        serde_json::to_value(self.admitted_scope()?)
            .map_err(|_| "project scope encoding failed".into())
    }
    pub fn reviewed_request(&self) -> Result<serde_json::Value, String> {
        self.reviewed_request_for_nodes(&[])
    }
    pub fn reviewed_request_for_nodes(
        &self,
        selected_nodes: &[String],
    ) -> Result<serde_json::Value, String> {
        let id = crate::engine::identity(&self.workflow)?;
        let plan = crate::engine::model::selected_plan(
            crate::engine::model::workflow_plan(self, &id, &id, None)?,
            selected_nodes,
        )?;
        self.request_projection(&plan, 1)
    }
    /// Capabilities of the reviewed Lattice execution profile.
    pub fn execution_capabilities(
        &self,
        maximum_runs: usize,
    ) -> Result<kiln_core::provider::CapabilityProfile, String> {
        Ok(self.lattice(maximum_runs)?.provider)
    }

    pub(crate) fn admit_execution_plan(
        &self,
        plan: &kiln_core::workflow::WorkflowEffectPlan,
        maximum_runs: usize,
    ) -> Result<(), String> {
        kiln_core::workflow::validate_workflow_plan(plan).map_err(|_| "workflow plan rejected")?;
        kiln_adapter_lattice::lower_request(&self.lattice(maximum_runs)?, plan)
            .map_err(|_| "workflow lowering rejected")?;
        Ok(())
    }

    pub(crate) fn request_projection(
        &self,
        plan: &kiln_core::workflow::WorkflowEffectPlan,
        maximum_runs: usize,
    ) -> Result<serde_json::Value, String> {
        let request = kiln_adapter_lattice::lower_request(&self.lattice(maximum_runs)?, plan)
            .map_err(|_| "workflow lowering rejected")?;
        serde_json::to_value(request).map_err(|_| "workflow request encoding failed".into())
    }

    pub fn lattice(&self, maximum_runs: usize) -> Result<LatticeProfile, String> {
        LatticeProfile::pinned(
            ProviderProfileId::new(self.workflow.provider_profile_id.clone())
                .map_err(|_| "invalid provider identity")?,
            LatticeAdapterLimits {
                workflow: self.workflow.bounds,
                max_request_bytes: self.workflow.adapter_limits.maximum_request_bytes,
                max_response_bytes: self.workflow.adapter_limits.maximum_response_bytes,
                max_in_flight: maximum_runs,
            },
        )
        .map_err(|_| "invalid Lattice profile".into())
    }
    pub fn transport(&self) -> Result<TransportProfile, String> {
        let profile = TransportProfile {
            schema: TRANSPORT_PROFILE_SCHEMA.into(),
            limits: self.workflow.transport_limits,
            peers: PeerPolicy {
                allowed_user_ids: self.workflow.allowed_user_ids.clone(),
            },
            non_claims: REQUIRED_NON_CLAIMS.map(str::to_string).to_vec(),
        };
        validate_transport_profile(&profile).map_err(|_| "invalid workflow transport profile")?;
        Ok(profile)
    }
}

impl ServiceProfile {
    // r[impl kiln.web.enrollment]
    pub fn load(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|_| "profile cannot be opened")?;
        let mut bytes = Vec::new();
        file.take((MAX_PROFILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "profile cannot be read")?;
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err("profile exceeds byte bound".into());
        }
        let mut ignored = false;
        let mut decoder = serde_json::Deserializer::from_slice(&bytes);
        let profile: Self = serde_ignored::deserialize(&mut decoder, |_| ignored = true)
            .map_err(|_| "profile is not a typed service profile")?;
        decoder.end().map_err(|_| "profile has trailing input")?;
        if ignored {
            return Err("profile contains unsupported nested fields".into());
        }
        profile.admit()?;
        Ok(profile)
    }
    pub fn admit(&self) -> Result<(), String> {
        let b = &self.bounds;
        if let Some(feeds) = &self.feeds
            && (!absolute(&feeds.token_file)
                || feeds.token_file == self.operator_token_file
                || feeds.token_file == self.worker_token_file
                || feeds.max_subscriptions == 0
                || feeds.max_subscriptions > crate::feeds::ABSOLUTE_MAX_SUBSCRIPTIONS
                || feeds.max_entries_per_feed == 0
                || feeds.max_entries_per_feed > crate::feeds::ABSOLUTE_MAX_ENTRIES_PER_FEED
                || feeds.max_feed_bytes < 4096
                || feeds.max_feed_bytes > crate::feeds::ABSOLUTE_MAX_FEED_BYTES
                || feeds.max_redirects > crate::feeds::ABSOLUTE_MAX_REDIRECTS
                || feeds.timeout_seconds == 0
                || feeds.timeout_seconds > crate::feeds::ABSOLUTE_MAX_TIMEOUT_SECONDS
                || (feeds.refresh_interval_ms != 0
                    && !(crate::feeds::MIN_REFRESH_INTERVAL_MS
                        ..=crate::feeds::MAX_REFRESH_INTERVAL_MS)
                        .contains(&feeds.refresh_interval_ms)))
        {
            return Err("invalid repository feed policy".into());
        }
        if self.schema != PROFILE_SCHEMA
            || !identifier(&self.service_id)
            || self.listen_address.port() == 0
            || !absolute(&self.state_directory)
            || !absolute(&self.operator_token_file)
            || !absolute(&self.worker_token_file)
            || self.operator_token_file == self.worker_token_file
            || self.tls.min_version != "TLS1.3"
            || !absolute(Path::new(&self.tls.certificate_path))
            || !absolute(Path::new(&self.tls.private_key_path))
        {
            return Err("invalid service schema, identity, TLS or authority paths".into());
        }
        let authority = self
            .origin
            .strip_prefix("https://")
            .ok_or("origin must use HTTPS")?;
        if authority.is_empty()
            || authority.contains(['/', '?', '#', '@'])
            || authority
                .bytes()
                .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
        {
            return Err("origin must be one registered HTTPS authority".into());
        }
        if [
            b.max_request_bytes,
            b.max_response_bytes,
            b.max_header_bytes,
            b.max_connections,
            b.max_projects,
            b.max_runs,
            b.max_artifact_bytes,
            b.max_artifacts,
            b.max_run_artifact_bytes,
            b.max_total_artifact_bytes,
            b.max_log_read_bytes,
            b.max_requests,
            b.max_events_per_run,
            b.max_state_bytes,
        ]
        .contains(&0)
            || b.timeout_seconds == 0
            || b.poll_interval_ms == 0
            || b.max_connections > 64
            || b.max_request_bytes > 67_108_864
            || b.max_response_bytes < 1024
            || b.max_header_bytes > 65_536
            || b.max_events_per_run < 4
            || b.max_requests < b.max_runs
            || b.max_state_bytes < MAX_PROFILE_BYTES
            || b.max_artifact_bytes > b.max_run_artifact_bytes
            || b.max_run_artifact_bytes > b.max_total_artifact_bytes
            || b.max_artifact_bytes
                .checked_mul(4)
                .and_then(|n| n.checked_div(3))
                .and_then(|n| n.checked_add(4096))
                .is_none_or(|n| n > b.max_request_bytes)
            || self.projects.is_empty()
            || self.projects.len() > b.max_projects
        {
            return Err("invalid named service bounds".into());
        }
        let mut ids = BTreeSet::new();
        for project in &self.projects {
            if !identifier(&project.id)
                || project.id.len() > 100
                || !ids.insert(&project.id)
                || project.label.is_empty()
                || project.label.len() > 256
                || !absolute(&project.repository_path)
                || project.reference.is_empty()
                || project.reference.len() > 1024
                || !absolute(&project.workflow.socket_path)
                || project.workflow.bounds.max_log_read_bytes > b.max_log_read_bytes
                || project.retry_failed > MAX_RETRY_FAILED
                || [
                    project.source_limits.max_entries,
                    project.source_limits.max_path_bytes,
                    project.source_limits.max_file_bytes,
                    project.source_limits.max_total_bytes,
                ]
                .contains(&0)
            {
                return Err("invalid or duplicate allowlisted project".into());
            }
            let mut references = BTreeSet::new();
            if project.admitted_references.len() > 64
                || project.admitted_references.iter().any(|r| {
                    r.is_empty()
                        || r.len() > 1024
                        || r.starts_with('-')
                        || r.bytes()
                            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
                        || !references.insert(r)
                })
            {
                return Err("invalid admitted source references".into());
            }
            if let Some(build) = &project.canonical_nix_build {
                if !identifier(&build.node_id)
                    || build.node_id.len() > 128
                    || build.source_revision.is_empty()
                    || build.source_revision.len() > 1024
                    || build
                        .source_revision
                        .bytes()
                        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
                {
                    return Err("invalid canonical Nix build node or source revision".into());
                }
                build
                    .profile
                    .clone()
                    .into_profile()
                    .map_err(|_| "invalid canonical Nix build profile")?;
                canonical_nix_build_operation_identity(&project.id, build)?;
            }
            let lattice = project.lattice(b.max_runs)?;
            kiln_adapter_lattice::admit_profile(&lattice)
                .map_err(|_| "unsupported Lattice profile")?;
            project.transport()?;
            let identity = crate::engine::identity(&project.workflow)?;
            let plan = crate::engine::model::workflow_plan(project, &identity, &identity, None)?;
            project.admit_execution_plan(&plan, b.max_runs)?;
        }
        self.admit_repositories()?;
        Ok(())
    }

    // r[impl kiln.monorepo.scope]
    // r[impl kiln.monorepo.scope.scenario.invalid]
    /// Scope admission plus the shared-repository rules: every scope is
    /// admitted (errors name project and field), at most
    /// `MAX_PROJECTS_PER_REPOSITORY` projects share one repository, and
    /// projects resolving to one directory spell one canonical path.
    fn admit_repositories(&self) -> Result<(), String> {
        let mut repositories: BTreeMap<String, (&Path, usize)> = BTreeMap::new();
        let mut resolved: BTreeMap<PathBuf, &Path> = BTreeMap::new();
        for project in &self.projects {
            project.admitted_scope()?;
            let key = canonical_repository(&project.repository_path);
            let entry = repositories
                .entry(key)
                .or_insert((project.repository_path.as_path(), 0));
            if entry.0 != project.repository_path.as_path() {
                return Err(format!(
                    "project {} repository_path must use the canonical spelling shared by its repository",
                    project.id
                ));
            }
            entry.1 += 1;
            if entry.1 > MAX_PROJECTS_PER_REPOSITORY {
                return Err(format!(
                    "project {} repository_path exceeds {MAX_PROJECTS_PER_REPOSITORY} projects per repository",
                    project.id
                ));
            }
            if let Ok(real) = std::fs::canonicalize(&project.repository_path) {
                let spelled = resolved
                    .entry(real)
                    .or_insert(project.repository_path.as_path());
                if *spelled != project.repository_path.as_path() {
                    return Err(format!(
                        "project {} repository_path must use the canonical spelling shared by its repository",
                        project.id
                    ));
                }
            }
        }
        Ok(())
    }
}
