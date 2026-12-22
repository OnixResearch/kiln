//! Live agent workspace provisioning and dirty-overlay flush dispatch backed by
//! [`super::aspen_vcs::AspenVcsWorkspaceBackend`].
//!
//! Automatically routes agent workspace creation and flush through Aspen CAS CoW
//! workspaces whenever an explicit [`AspenVcsConfig`], `KILN_ASPEN_VCS_STORE_DIR`
//! environment variable, or `.aspen-vcs` repository/workspace marker is present —
//! recording the shared Jujutsu `op_head` and verifiable BLAKE3 tree root with
//! zero SSH `git-upload-pack` invocations.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::aspen_vcs::{
    ASPEN_VCS_METADATA_DIR, AspenFlushReceipt, AspenVcsError, AspenVcsWorkspaceBackend,
    AspenWorkspaceHandle, MAX_ASPEN_PATH_BYTES, is_aspen_backed_workspace, validate_identifier,
};

/// Environment variable configuring the backing Aspen CAS store directory for
/// live CoW agent workspace dispatch.
pub const ENV_KILN_ASPEN_VCS_STORE_DIR: &str = "KILN_ASPEN_VCS_STORE_DIR";

/// Marker filename inside `<dir>/.aspen-vcs/` pointing to the backing Aspen CAS store root.
pub const ASPEN_VCS_STORE_DIR_MARKER: &str = "store_dir";

/// Maximum raw marker/pointer file length including a single trailing `\r\n`.
const MAX_ASPEN_MARKER_FILE_BYTES: usize = MAX_ASPEN_PATH_BYTES + 2;

/// Active workspace provisioning backend selected by the dispatch entrypoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceBackendKind {
    AspenCowCas,
}

/// Explicit configuration for Aspen VCS CoW CAS agent workspace dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspenVcsConfig {
    /// Root directory of the backing Aspen CAS store.
    pub store_dir: PathBuf,
}

impl AspenVcsConfig {
    /// Validate and construct an explicit [`AspenVcsConfig`] (fail-closed against
    /// empty/overlong paths, control characters, `..` traversal, and ancestor/leaf symlinks).
    pub fn new(store_dir: impl Into<PathBuf>) -> Result<Self, AspenVcsError> {
        let store_dir = store_dir.into();
        validate_host_path(&store_dir, "store_dir")?;
        Ok(Self { store_dir })
    }

    /// Resolve an [`AspenVcsConfig`] from `KILN_ASPEN_VCS_STORE_DIR` via the
    /// crate's injected process environment snapshot (`crate::runtime::env_var_os`).
    pub fn from_runtime_env() -> Result<Option<Self>, AspenVcsError> {
        Self::from_env_lookup(crate::runtime::env_var_os)
    }

    /// Pure/testable environment lookup for `KILN_ASPEN_VCS_STORE_DIR`.
    ///
    /// Never strips leading/trailing newlines or control characters — any control
    /// character fails closed with [`AspenVcsError::InvalidPath`].
    pub fn from_env_lookup(
        env_lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Option<Self>, AspenVcsError> {
        let Some(raw) = env_lookup(ENV_KILN_ASPEN_VCS_STORE_DIR) else {
            return Ok(None);
        };
        let Some(text) = raw.to_str() else {
            return Err(AspenVcsError::InvalidPath {
                path: raw.to_string_lossy().into_owned(),
                reason: format!("{ENV_KILN_ASPEN_VCS_STORE_DIR} must be valid UTF-8"),
            });
        };
        if text.is_empty() {
            return Ok(None);
        }
        if text.chars().any(|ch| ch.is_control() || ch == '\0') {
            return Err(AspenVcsError::InvalidPath {
                path: text.to_owned(),
                reason: format!(
                    "{ENV_KILN_ASPEN_VCS_STORE_DIR} must not contain control characters or newlines"
                ),
            });
        }
        Self::new(PathBuf::from(text)).map(Some)
    }

    /// Discover an [`AspenVcsConfig`] from a `.aspen-vcs/store_dir` marker or
    /// Aspen-backed `.jj/repo` pointer inside `dir`.
    ///
    /// Fails closed if `.aspen-vcs` exists as a symlink or non-directory, or if
    /// `.aspen-vcs/store_dir` exists as a symlink or non-regular file.
    pub fn from_marker_dir(dir: &Path) -> Result<Option<Self>, AspenVcsError> {
        validate_host_path(dir, "marker_dir")?;
        let meta_dir = dir.join(ASPEN_VCS_METADATA_DIR);
        if let Some(meta) = stat_optional(&meta_dir)? {
            if meta.file_type().is_symlink() {
                return Err(AspenVcsError::SymlinkRejected {
                    path: meta_dir.display().to_string(),
                });
            }
            if !meta.is_dir() {
                return Err(AspenVcsError::WorkspaceManifestInvalid {
                    reason: format!("`{}` exists and is not a directory", meta_dir.display()),
                });
            }
            let marker_file = meta_dir.join(ASPEN_VCS_STORE_DIR_MARKER);
            if let Some(marker_meta) = stat_optional(&marker_file)? {
                if marker_meta.file_type().is_symlink() {
                    return Err(AspenVcsError::SymlinkRejected {
                        path: marker_file.display().to_string(),
                    });
                }
                if !marker_meta.is_file() {
                    return Err(AspenVcsError::WorkspaceManifestInvalid {
                        reason: format!(
                            "marker `{}` exists and is not a regular file",
                            marker_file.display()
                        ),
                    });
                }
                let raw_text = read_bounded_utf8(&marker_file, MAX_ASPEN_MARKER_FILE_BYTES)?;
                let parsed = parse_single_line_path(&raw_text, "store_dir_marker")?;
                let raw_path = PathBuf::from(parsed);
                validate_path_syntax(&raw_path, "store_dir_marker")?;
                let resolved = if raw_path.is_absolute() {
                    raw_path
                } else {
                    dir.join(raw_path)
                };
                return Self::new(resolved).map(Some);
            }
        }

        // Fall back to resolving `<cas_root>` from `<workspace>/.jj/repo` -> `<cas_root>/repos/<repo_id>`.
        if is_aspen_backed_workspace(dir)
            && let Some(cas_root) = resolve_cas_root_from_jj_pointer(dir)?
        {
            return Self::new(cas_root).map(Some);
        }
        Ok(None)
    }
}

/// Source tree/operation selector for [`provision_agent_workspace`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum AgentWorkspaceSource {
    /// Provision from the sole active shared Jujutsu `op_head` in Aspen CAS.
    #[default]
    ActiveOpHead,
    /// Provision from a specific shared Jujutsu `op_head` ID in Aspen CAS.
    OpHead(String),
    /// Provision directly from a verifiable BLAKE3 `tree_root` and its `base_op_head`.
    TreeRoot {
        tree_root: String,
        base_op_head: String,
    },
    /// Seed a local directory tree directly into Aspen CAS (zero SSH / `git-upload-pack`),
    /// then materialize an isolated CoW agent workspace from that snapshot.
    SeedFromDirectory(PathBuf),
}

/// Request bundle for [`provision_agent_workspace`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProvisionAgentWorkspaceRequest {
    pub repo_id: String,
    pub workspace_id: String,
    pub agent_id: String,
    pub workspace_dir: PathBuf,
    pub source: AgentWorkspaceSource,
    /// Optional source repository or workspace path inspected for a `.aspen-vcs`
    /// marker when neither `aspen_config` nor `KILN_ASPEN_VCS_STORE_DIR` is set.
    pub source_repo_dir: Option<PathBuf>,
    /// Explicit Aspen VCS CAS configuration (highest precedence).
    pub aspen_config: Option<AspenVcsConfig>,
    /// Unix timestamp in milliseconds used when seeding a new snapshot/op_head.
    pub now_ms: u64,
}

/// Provisioned isolated agent workspace receipt returned by [`provision_agent_workspace`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProvisionedAgentWorkspace {
    pub backend: WorkspaceBackendKind,
    pub aspen_store_dir: PathBuf,
    pub handle: AspenWorkspaceHandle,
    pub active_op_heads: Vec<String>,
    pub zero_ssh_git_upload_pack: bool,
}

/// Request bundle for [`flush_agent_workspace`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlushAgentWorkspaceRequest {
    pub workspace_dir: PathBuf,
    /// Explicit Aspen VCS CAS configuration (optional: auto-discovered from
    /// `KILN_ASPEN_VCS_STORE_DIR`, `.aspen-vcs/store_dir`, or `.jj/repo`).
    pub aspen_config: Option<AspenVcsConfig>,
    /// Unix timestamp in milliseconds recorded on the flushed shared Jujutsu `op_head`.
    pub now_ms: u64,
}

/// Verifiable receipt returned by [`flush_agent_workspace`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FlushedAgentWorkspace {
    pub backend: WorkspaceBackendKind,
    pub aspen_store_dir: PathBuf,
    pub receipt: AspenFlushReceipt,
    pub zero_ssh_git_upload_pack: bool,
}

/// Fail-closed error taxonomy for live agent workspace dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceDispatchError {
    BackendNotConfigured { reason: String },
    Aspen(AspenVcsError),
}

impl From<AspenVcsError> for WorkspaceDispatchError {
    fn from(error: AspenVcsError) -> Self {
        Self::Aspen(error)
    }
}

impl fmt::Display for WorkspaceDispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackendNotConfigured { reason } => {
                write!(f, "Aspen VCS workspace backend not configured: {reason}")
            }
            Self::Aspen(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for WorkspaceDispatchError {}

/// Resolve an [`AspenVcsConfig`] in strict precedence order:
/// 1. Explicit `aspen_config`
/// 2. `KILN_ASPEN_VCS_STORE_DIR` from `crate::runtime::env_var_os`
/// 3. `.aspen-vcs/store_dir` marker or Aspen-backed `.jj/repo` pointer under `hint_dir`
pub fn resolve_aspen_vcs_config(
    explicit: Option<&AspenVcsConfig>,
    hint_dir: Option<&Path>,
) -> Result<Option<AspenVcsConfig>, WorkspaceDispatchError> {
    resolve_aspen_vcs_config_with_env(explicit, hint_dir, crate::runtime::env_var_os)
}

/// Pure/testable [`resolve_aspen_vcs_config`] with an injected environment lookup.
pub fn resolve_aspen_vcs_config_with_env(
    explicit: Option<&AspenVcsConfig>,
    hint_dir: Option<&Path>,
    env_lookup: impl Fn(&str) -> Option<OsString>,
) -> Result<Option<AspenVcsConfig>, WorkspaceDispatchError> {
    if let Some(cfg) = explicit {
        return AspenVcsConfig::new(cfg.store_dir.clone())
            .map(Some)
            .map_err(WorkspaceDispatchError::from);
    }
    if let Some(from_env) = AspenVcsConfig::from_env_lookup(env_lookup)? {
        return Ok(Some(from_env));
    }
    if let Some(dir) = hint_dir {
        return AspenVcsConfig::from_marker_dir(dir).map_err(WorkspaceDispatchError::from);
    }
    Ok(None)
}

/// Provision an isolated CoW CAS agent workspace via [`AspenVcsWorkspaceBackend`]
/// whenever `AspenVcsConfig`, `KILN_ASPEN_VCS_STORE_DIR`, or a `.aspen-vcs` marker
/// is configured. Fails closed when no Aspen backend configuration is present.
pub fn provision_agent_workspace(
    request: &ProvisionAgentWorkspaceRequest,
) -> Result<ProvisionedAgentWorkspace, WorkspaceDispatchError> {
    provision_agent_workspace_with_env(request, crate::runtime::env_var_os)
}

/// Testable [`provision_agent_workspace`] using an injected environment lookup.
pub fn provision_agent_workspace_with_env(
    request: &ProvisionAgentWorkspaceRequest,
    env_lookup: impl Fn(&str) -> Option<OsString>,
) -> Result<ProvisionedAgentWorkspace, WorkspaceDispatchError> {
    // Validate all identifiers and host paths UP FRONT before opening or mutating CAS.
    validate_identifier("repo_id", &request.repo_id)?;
    validate_identifier("workspace_id", &request.workspace_id)?;
    validate_identifier("agent_id", &request.agent_id)?;
    validate_host_path(&request.workspace_dir, "workspace_dir")?;
    if let Some(source_repo_dir) = request.source_repo_dir.as_deref() {
        validate_host_path(source_repo_dir, "source_repo_dir")?;
    }
    if let AgentWorkspaceSource::SeedFromDirectory(seed_dir) = &request.source {
        validate_host_path(seed_dir, "seed_dir")?;
    }

    let seed_hint = match &request.source {
        AgentWorkspaceSource::SeedFromDirectory(dir) => Some(dir.as_path()),
        AgentWorkspaceSource::ActiveOpHead
        | AgentWorkspaceSource::OpHead(_)
        | AgentWorkspaceSource::TreeRoot { .. } => None,
    };
    let hint_dir = request.source_repo_dir.as_deref().or(seed_hint);
    let config =
        resolve_aspen_vcs_config_with_env(request.aspen_config.as_ref(), hint_dir, env_lookup)?
            .ok_or_else(|| WorkspaceDispatchError::BackendNotConfigured {
                reason: format!(
                    "set explicit AspenVcsConfig, {ENV_KILN_ASPEN_VCS_STORE_DIR}, or a {ASPEN_VCS_METADATA_DIR}/{ASPEN_VCS_STORE_DIR_MARKER} marker"
                ),
            })?;

    let backend = AspenVcsWorkspaceBackend::open(&config.store_dir)?;
    let normalized_store_dir = normalize_store_dir(backend.cas_root())?;
    let handle = match &request.source {
        AgentWorkspaceSource::ActiveOpHead => backend.spawn_cow_workspace(
            &request.repo_id,
            &request.workspace_id,
            &request.agent_id,
            None,
            &request.workspace_dir,
        )?,
        AgentWorkspaceSource::OpHead(op_id) => backend.spawn_cow_workspace(
            &request.repo_id,
            &request.workspace_id,
            &request.agent_id,
            Some(op_id),
            &request.workspace_dir,
        )?,
        AgentWorkspaceSource::TreeRoot {
            tree_root,
            base_op_head,
        } => backend.spawn_cow_workspace_from_tree(
            &request.repo_id,
            &request.workspace_id,
            &request.agent_id,
            tree_root,
            base_op_head,
            &request.workspace_dir,
        )?,
        AgentWorkspaceSource::SeedFromDirectory(seed_dir) => {
            let (snapshot, op_head) = backend.import_tree_from_directory(
                &request.repo_id,
                &request.agent_id,
                seed_dir,
                request.now_ms,
            )?;
            backend.spawn_cow_workspace_from_tree(
                &request.repo_id,
                &request.workspace_id,
                &request.agent_id,
                &snapshot.tree_root,
                &op_head.op_id,
                &request.workspace_dir,
            )?
        }
    };

    write_store_dir_marker(&request.workspace_dir, &normalized_store_dir)?;
    let active_op_heads = backend.list_active_op_heads(&request.repo_id)?;

    Ok(ProvisionedAgentWorkspace {
        backend: WorkspaceBackendKind::AspenCowCas,
        aspen_store_dir: normalized_store_dir,
        handle,
        active_op_heads,
        zero_ssh_git_upload_pack: true,
    })
}

/// Flush dirty agent workspace overlays directly back into Aspen CAS as a
/// verifiable BLAKE3 tree root and updated shared Jujutsu `op_head` with zero
/// SSH `git-upload-pack` invocations.
pub fn flush_agent_workspace(
    request: &FlushAgentWorkspaceRequest,
) -> Result<FlushedAgentWorkspace, WorkspaceDispatchError> {
    flush_agent_workspace_with_env(request, crate::runtime::env_var_os)
}

/// Testable [`flush_agent_workspace`] using an injected environment lookup.
pub fn flush_agent_workspace_with_env(
    request: &FlushAgentWorkspaceRequest,
    env_lookup: impl Fn(&str) -> Option<OsString>,
) -> Result<FlushedAgentWorkspace, WorkspaceDispatchError> {
    validate_host_path(&request.workspace_dir, "workspace_dir")?;
    reject_symlink_ancestors(&request.workspace_dir.join(ASPEN_VCS_METADATA_DIR))?;
    reject_symlink_ancestors(&request.workspace_dir.join(".jj"))?;
    if !is_aspen_backed_workspace(&request.workspace_dir) {
        return Err(WorkspaceDispatchError::BackendNotConfigured {
            reason: format!(
                "workspace `{}` is not an Aspen CAS-backed workspace",
                request.workspace_dir.display()
            ),
        });
    }

    let config = resolve_aspen_vcs_config_with_env(
        request.aspen_config.as_ref(),
        Some(&request.workspace_dir),
        env_lookup,
    )?
    .ok_or_else(|| WorkspaceDispatchError::BackendNotConfigured {
        reason: format!(
            "cannot resolve Aspen CAS store dir for `{}`",
            request.workspace_dir.display()
        ),
    })?;

    let backend = AspenVcsWorkspaceBackend::open(&config.store_dir)?;
    let normalized_store_dir = normalize_store_dir(backend.cas_root())?;
    let receipt = backend.flush_overlay(&request.workspace_dir, request.now_ms)?;

    Ok(FlushedAgentWorkspace {
        backend: WorkspaceBackendKind::AspenCowCas,
        aspen_store_dir: normalized_store_dir,
        receipt,
        zero_ssh_git_upload_pack: true,
    })
}

fn validate_path_syntax(path: &Path, label: &'static str) -> Result<(), AspenVcsError> {
    let Some(raw) = path.to_str() else {
        return Err(AspenVcsError::InvalidPath {
            path: path.to_string_lossy().into_owned(),
            reason: format!("{label} must be valid UTF-8"),
        });
    };
    if raw.is_empty() || raw.len() > MAX_ASPEN_PATH_BYTES {
        return Err(AspenVcsError::InvalidPath {
            path: raw.to_owned(),
            reason: format!("{label} length must be in 1..={MAX_ASPEN_PATH_BYTES}"),
        });
    }
    if raw.chars().any(|ch| ch.is_control() || ch == '\0') {
        return Err(AspenVcsError::InvalidPath {
            path: raw.to_owned(),
            reason: format!("{label} must not contain control characters or NUL bytes"),
        });
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err(AspenVcsError::InvalidPath {
                path: raw.to_owned(),
                reason: format!("{label} must not contain '..' traversal segments"),
            });
        }
    }
    Ok(())
}

fn validate_host_path(path: &Path, label: &'static str) -> Result<(), AspenVcsError> {
    validate_path_syntax(path, label)?;
    reject_symlink_ancestors(path)?;
    Ok(())
}

/// Walk every existing ancestor component of `path` with `symlink_metadata`,
/// rejecting any intermediate or leaf symlink fail-closed.
fn reject_symlink_ancestors(path: &Path) -> Result<(), AspenVcsError> {
    let mut cursor = PathBuf::new();
    for component in path.components() {
        cursor.push(component.as_os_str());
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(AspenVcsError::SymlinkRejected {
                    path: cursor.display().to_string(),
                });
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(AspenVcsError::Io {
                    operation: "symlink_metadata",
                    detail: err.to_string(),
                });
            }
        }
    }
    Ok(())
}

fn stat_optional(path: &Path) -> Result<Option<fs::Metadata>, AspenVcsError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AspenVcsError::Io {
            operation: "stat_marker",
            detail: err.to_string(),
        }),
    }
}

fn verify_plain_dir_no_symlink(path: &Path) -> Result<bool, AspenVcsError> {
    match stat_optional(path)? {
        Some(meta) if meta.file_type().is_symlink() => Err(AspenVcsError::SymlinkRejected {
            path: path.display().to_string(),
        }),
        Some(meta) => Ok(meta.is_dir()),
        None => Ok(false),
    }
}

fn strip_single_trailing_newline(raw: &str) -> &str {
    raw.strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw)
}

fn parse_single_line_path<'a>(raw: &'a str, label: &'static str) -> Result<&'a str, AspenVcsError> {
    let stripped = strip_single_trailing_newline(raw);
    if stripped.is_empty() {
        return Err(AspenVcsError::WorkspaceManifestInvalid {
            reason: format!("{label} must contain a non-empty path"),
        });
    }
    if stripped.len() > MAX_ASPEN_PATH_BYTES {
        return Err(AspenVcsError::BoundExceeded {
            kind: "marker_path_bytes",
            count: stripped.len(),
            max: MAX_ASPEN_PATH_BYTES,
        });
    }
    if stripped.chars().any(|ch| ch.is_control() || ch == '\0') {
        return Err(AspenVcsError::InvalidPath {
            path: stripped.to_owned(),
            reason: format!("{label} must not contain control characters or embedded newlines"),
        });
    }
    Ok(stripped)
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Result<String, AspenVcsError> {
    reject_symlink_ancestors(path)?;
    let file = fs::File::open(path).map_err(|err| AspenVcsError::Io {
        operation: "open_marker_file",
        detail: err.to_string(),
    })?;
    let meta = file.metadata().map_err(|err| AspenVcsError::Io {
        operation: "stat_marker_file",
        detail: err.to_string(),
    })?;
    if !meta.file_type().is_file() {
        return Err(AspenVcsError::WorkspaceManifestInvalid {
            reason: format!("marker `{}` is not a regular file", path.display()),
        });
    }
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| AspenVcsError::Io {
            operation: "read_marker_file",
            detail: err.to_string(),
        })?;
    if bytes.len() > max_bytes {
        return Err(AspenVcsError::BoundExceeded {
            kind: "marker_bytes",
            count: bytes.len(),
            max: max_bytes,
        });
    }
    String::from_utf8(bytes).map_err(|err| AspenVcsError::Codec {
        detail: err.to_string(),
    })
}

fn resolve_cas_root_from_jj_pointer(
    workspace_dir: &Path,
) -> Result<Option<PathBuf>, AspenVcsError> {
    let dot_jj = workspace_dir.join(".jj");
    reject_symlink_ancestors(&dot_jj)?;
    let repo_ptr = dot_jj.join("repo");
    let Some(meta) = stat_optional(&repo_ptr)? else {
        return Ok(None);
    };
    if meta.file_type().is_symlink() {
        return Err(AspenVcsError::SymlinkRejected {
            path: repo_ptr.display().to_string(),
        });
    }
    if !meta.is_file() {
        return Ok(None);
    }
    let raw_text = read_bounded_utf8(&repo_ptr, MAX_ASPEN_MARKER_FILE_BYTES)?;
    let parsed = parse_single_line_path(&raw_text, "jj_repo_pointer")?;
    let raw_target = PathBuf::from(parsed);
    validate_path_syntax(&raw_target, "jj_repo_pointer")?;
    let repo_dir = if raw_target.is_absolute() {
        raw_target
    } else {
        dot_jj.join(raw_target)
    };
    let Some(repos_dir) = repo_dir.parent() else {
        return Ok(None);
    };
    if repos_dir.file_name().and_then(|name| name.to_str()) != Some("repos") {
        return Ok(None);
    }
    let Some(cas_root) = repos_dir.parent() else {
        return Ok(None);
    };
    validate_host_path(cas_root, "cas_root")?;
    if verify_plain_dir_no_symlink(&cas_root.join("blobs"))?
        && verify_plain_dir_no_symlink(&cas_root.join("trees"))?
        && verify_plain_dir_no_symlink(&cas_root.join("repos"))?
    {
        return Ok(Some(cas_root.to_path_buf()));
    }
    Ok(None)
}

fn normalize_store_dir(cas_root: &Path) -> Result<PathBuf, AspenVcsError> {
    validate_host_path(cas_root, "store_dir")?;
    let canonical = fs::canonicalize(cas_root).map_err(|err| AspenVcsError::Io {
        operation: "canonicalize_store_dir",
        detail: err.to_string(),
    })?;
    validate_host_path(&canonical, "store_dir")?;
    Ok(canonical)
}

fn write_store_dir_marker(workspace_dir: &Path, cas_root: &Path) -> Result<(), AspenVcsError> {
    let normalized = normalize_store_dir(cas_root)?;
    let Some(normalized_str) = normalized.to_str() else {
        return Err(AspenVcsError::InvalidPath {
            path: normalized.to_string_lossy().into_owned(),
            reason: "normalized store_dir must be valid UTF-8".to_owned(),
        });
    };
    let meta_dir = workspace_dir.join(ASPEN_VCS_METADATA_DIR);
    reject_symlink_ancestors(&meta_dir)?;
    let marker_path = meta_dir.join(ASPEN_VCS_STORE_DIR_MARKER);
    reject_symlink_ancestors(&marker_path)?;
    let encoded = format!("{normalized_str}\n");
    let tag: String = blake3::hash(encoded.as_bytes())
        .to_hex()
        .chars()
        .take(12)
        .collect();
    let tmp_path = meta_dir.join(format!(
        ".{ASPEN_VCS_STORE_DIR_MARKER}.{}.{tag}.tmp",
        std::process::id()
    ));
    reject_symlink_ancestors(&tmp_path)?;
    let mut file = fs::File::create(&tmp_path).map_err(|err| AspenVcsError::Io {
        operation: "create_store_marker_tmp",
        detail: err.to_string(),
    })?;
    file.write_all(encoded.as_bytes())
        .map_err(|err| AspenVcsError::Io {
            operation: "write_store_marker_tmp",
            detail: err.to_string(),
        })?;
    file.sync_all().map_err(|err| AspenVcsError::Io {
        operation: "sync_store_marker_tmp",
        detail: err.to_string(),
    })?;
    drop(file);
    fs::rename(&tmp_path, &marker_path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        AspenVcsError::Io {
            operation: "rename_store_marker",
            detail: err.to_string(),
        }
    })
}
