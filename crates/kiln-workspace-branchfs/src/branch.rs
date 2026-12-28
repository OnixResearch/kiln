//! True $O(1)$ lazy-base copy-on-write branch manager implementing
//! [`kiln_provider_api::workspace_branch::WorkspaceMountPort`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use cap_root_core::RootRelativePath;
use kiln_types::Diagnostic;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, BranchDeltaManifest, BranchSummary, DeltaFileEntry, ScopeViolationRecord,
    WorkspaceMountPort,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use serde::{Deserialize, Serialize};

use crate::fence::{ClaimFenceBinding, FencePolicyError};
use crate::policy::{WriteScopePolicy, join_confined};
use crate::storage::{StorageQuota, blake3_entry, blake3_tree, entry_mode};

const fn default_allow_internal_symlinks() -> bool {
    true
}

/// Request to create a claim-fenced speculative sandbox with optional
/// pre-warmed `mantle-rust-cache` Unix socket binding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FencedSandboxCreateRequest {
    /// Optional explicit branch identifier.
    pub branch_id: Option<String>,
    /// Claim fence binding enforced fail-closed on every mutation.
    pub fence: ClaimFenceBinding,
    /// Deterministic caller clock in milliseconds since epoch (`now_ms < fence.expires_ms`).
    pub now_ms: u64,
    /// Optional extra denied prefixes merged with `.git`, `.pijul`, `.kiln`.
    #[serde(default)]
    pub denied_prefixes: Vec<String>,
    /// Whether confined internal symlinks are permitted inside the sandbox.
    #[serde(default = "default_allow_internal_symlinks")]
    pub allow_internal_symlinks: bool,
    /// Optional per-branch byte quota override.
    pub quota_bytes: Option<u64>,
}

/// Summary returned when a claim-fenced sandbox is provisioned.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FencedSandboxSummary {
    /// Standard branch summary (100% compatible with existing branch APIs).
    pub branch: BranchSummary,
    /// Validated 64-hex Kiln claim identity bound to this sandbox.
    pub claim_id: String,
    /// Monotonic claim fence epoch bound to this sandbox.
    pub fence_epoch: u64,
    /// Exclusive lease expiry timestamp in milliseconds.
    pub expires_ms: u64,
    /// Optional validated absolute `mantle-rust-cache` Unix socket path.
    pub mantle_rust_cache_socket: Option<PathBuf>,
}

/// Configuration for initializing a [`BranchManager`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchConfig {
    /// Immutable base snapshot directory (never modified by branches).
    pub base_root: PathBuf,
    /// Host storage directory for per-branch delta overlays (outside `base_root`).
    pub storage_root: PathBuf,
    /// Optional precomputed BLAKE3 digest of `base_root`. If `None`, computed
    /// once at startup.
    pub base_snapshot_blake3: Option<String>,
    /// Default per-branch byte quota when a [`BranchCreateRequest`] does not
    /// specify one.
    pub default_quota_bytes: Option<u64>,
}

/// Internal mutable state for a single speculative workspace branch.
#[derive(Debug)]
pub(crate) struct BranchState {
    pub(crate) branch_id: String,
    pub(crate) claim_fence: u64,
    pub(crate) fence_binding: Option<ClaimFenceBinding>,
    pub(crate) policy: WriteScopePolicy,
    pub(crate) files_dir: PathBuf,
    pub(crate) delta_files: BTreeSet<PathBuf>,
    pub(crate) delta_dirs: BTreeSet<PathBuf>,
    pub(crate) tombstones: BTreeSet<PathBuf>,
    pub(crate) quota: StorageQuota,
    pub(crate) scope_violations: Vec<ScopeViolationRecord>,
}

impl BranchState {
    pub(crate) fn summary(&self) -> BranchSummary {
        BranchSummary {
            branch_id: self.branch_id.clone(),
            claim_fence: self.claim_fence,
            delta_files: self.delta_files.len(),
            tombstones: self.tombstones.len(),
            used_bytes: self.quota.used_bytes(),
            scope_violations: self.scope_violations.len(),
        }
    }

    pub(crate) fn record_violation(&mut self, operation: &str, path: &str, reason: &str) {
        self.scope_violations.push(ScopeViolationRecord {
            operation: operation.to_string(),
            path: path.to_string(),
            reason: reason.to_string(),
        });
    }

    /// Return whether `relative` or any of its ancestor directories is tombstoned.
    pub(crate) fn is_tombstoned(&self, relative: &Path) -> bool {
        if self.tombstones.contains(relative) {
            return true;
        }
        let mut cursor = relative.parent();
        while let Some(parent) = cursor {
            if parent.as_os_str().is_empty() {
                break;
            }
            if self.tombstones.contains(parent) {
                return true;
            }
            cursor = parent.parent();
        }
        false
    }

    /// Remove tombstones covering `relative` (or any ancestor directory when
    /// recreating a path beneath a previously removed directory).
    pub(crate) fn clear_tombstone_for(&mut self, relative: &Path) {
        self.tombstones.remove(relative);
        let mut cursor = relative.parent();
        while let Some(parent) = cursor {
            if parent.as_os_str().is_empty() {
                break;
            }
            self.tombstones.remove(parent);
            cursor = parent.parent();
        }
    }

    /// Resolve a normalized path to its backing file in delta, if present.
    pub(crate) fn delta_path(&self, relative: &RootRelativePath) -> PathBuf {
        join_confined(&self.files_dir, relative)
    }
}

/// Manages $O(1)$ copy-on-write speculative branches over an immutable base
/// snapshot.
///
/// Unlike upstream `multikernel/branchfs` (which copies the base tree into
/// `inherited/` during branch creation and invalidates sibling branches via
/// parent epoch `ESTALE`), `BranchManager`:
/// - creates branches in $O(1)$ time with zero base-file copies,
/// - enforces `cap-root-core` write fencing per branch, and
/// - exports self-contained [`BranchDeltaManifest`] values for commutative
///   Pijul change composition.
#[derive(Debug)]
pub struct BranchManager {
    base_root: PathBuf,
    storage_root: PathBuf,
    base_snapshot_blake3: String,
    default_quota_bytes: Option<u64>,
    min_active_fence: u64,
    branches: BTreeMap<String, BranchState>,
    next_branch_seq: u64,
}

impl BranchManager {
    /// Initialize a new [`BranchManager`] over `config.base_root`.
    ///
    /// # Errors
    /// Fails if `base_root` is missing/not a directory or if `storage_root`
    /// cannot be created.
    pub fn new(config: BranchConfig) -> PortResult<Self> {
        validate_host_root_path(&config.base_root, "branchfs.base_root")?;
        validate_host_root_path(&config.storage_root, "branchfs.storage_root")?;
        let base_meta = fs::symlink_metadata(&config.base_root).map_err(|_| {
            PortFailure::Domain(Diagnostic::new(
                "branchfs_base_missing",
                "branchfs.base_root",
                "base workspace snapshot directory does not exist",
            ))
        })?;
        if !base_meta.file_type().is_dir() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "branchfs_base_missing",
                "branchfs.base_root",
                "base workspace snapshot root must be a real directory (not a file or symlink)",
            )));
        }
        let base_root = config.base_root.canonicalize().map_err(io_failure)?;
        let preflight_storage = resolve_storage_preflight(&config.storage_root)?;
        if paths_overlap(&base_root, &preflight_storage) {
            return Err(PortFailure::Domain(Diagnostic::new(
                "branchfs_storage_overlaps_base",
                "branchfs.storage_root",
                "storage_root must be strictly disjoint from immutable base_root",
            )));
        }
        let branches_dir = config.storage_root.join("branches");
        fs::create_dir_all(&branches_dir).map_err(io_failure)?;
        let storage_root = config.storage_root.canonicalize().map_err(io_failure)?;
        if paths_overlap(&base_root, &storage_root) {
            return Err(PortFailure::Domain(Diagnostic::new(
                "branchfs_storage_overlaps_base",
                "branchfs.storage_root",
                "canonical storage_root overlaps immutable base_root",
            )));
        }
        let base_snapshot_blake3 = match config.base_snapshot_blake3 {
            Some(digest) if !digest.is_empty() => {
                if digest.len() > 256
                    || digest
                        .bytes()
                        .any(|b| b == 0 || b.is_ascii_control() || b.is_ascii_whitespace())
                {
                    return Err(PortFailure::Domain(Diagnostic::new(
                        "branchfs_invalid_base_digest",
                        "branchfs.base_snapshot_blake3",
                        "base_snapshot_blake3 must be a bounded single-token digest",
                    )));
                }
                digest
            }
            _ => blake3_tree(&base_root).map_err(io_failure)?,
        };
        Ok(Self {
            base_root,
            storage_root,
            base_snapshot_blake3,
            default_quota_bytes: config.default_quota_bytes,
            min_active_fence: 0,
            branches: BTreeMap::new(),
            next_branch_seq: 0,
        })
    }

    /// Return the monotonic minimum active claim fence floor enforced by this manager.
    #[must_use]
    pub const fn min_active_fence(&self) -> u64 {
        self.min_active_fence
    }

    /// Monotonically advance the minimum active claim fence floor.
    ///
    /// Any fenced sandbox whose `fence_epoch < min_active_fence` is immediately
    /// denied before mutating state.
    pub fn advance_min_active_fence(&mut self, min_fence: u64) {
        self.min_active_fence = self.min_active_fence.max(min_fence);
    }

    /// Return the claim-fence binding attached to `branch_id`, if any.
    #[must_use]
    pub fn fence_binding(&self, branch_id: &str) -> Option<&ClaimFenceBinding> {
        self.branches
            .get(branch_id)
            .and_then(|state| state.fence_binding.as_ref())
    }

    /// Provision a claim-fenced speculative sandbox with fail-closed fence
    /// validation before any host directory or branch state is created.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] carrying the [`FencePolicyError::code`]
    /// if the claim identity, cache socket, expiry, monotonic fence epoch, or
    /// write-scope policy is rejected.
    pub fn create_fenced_sandbox(
        &mut self,
        request: FencedSandboxCreateRequest,
    ) -> PortResult<FencedSandboxSummary> {
        let policy = self
            .validate_fenced_sandbox_request(&request)
            .map_err(fence_error_to_port_failure)?;
        let branch_id = self.allocate_branch_id(request.branch_id, request.fence.fence_epoch)?;
        let branch_dir = self.storage_root.join("branches").join(&branch_id);
        let files_dir = branch_dir.join("files");
        fs::create_dir_all(&files_dir).map_err(io_failure)?;

        let quota = StorageQuota::new(request.quota_bytes.or(self.default_quota_bytes));
        let claim_id = request.fence.claim_id.clone();
        let fence_epoch = request.fence.fence_epoch;
        let expires_ms = request.fence.expires_ms;
        let mantle_rust_cache_socket = request.fence.mantle_rust_cache_socket.clone();
        let state = BranchState {
            branch_id: branch_id.clone(),
            claim_fence: fence_epoch,
            fence_binding: Some(request.fence),
            policy,
            files_dir,
            delta_files: BTreeSet::new(),
            delta_dirs: BTreeSet::new(),
            tombstones: BTreeSet::new(),
            quota,
            scope_violations: Vec::new(),
        };
        let branch = state.summary();
        self.branches.insert(branch_id, state);
        Ok(FencedSandboxSummary {
            branch,
            claim_id,
            fence_epoch,
            expires_ms,
            mantle_rust_cache_socket,
        })
    }

    /// Pure pre-flight validation for a [`FencedSandboxCreateRequest`], returning
    /// the typed [`FencePolicyError`] before any filesystem or state mutation.
    ///
    /// # Errors
    /// Returns [`FencePolicyError`] on invalid claim identity, bad cache socket
    /// path, expired fence, superseded fence epoch, or invalid write scope.
    pub fn validate_fenced_sandbox_request(
        &self,
        request: &FencedSandboxCreateRequest,
    ) -> Result<WriteScopePolicy, FencePolicyError> {
        request
            .fence
            .check_liveness(request.now_ms, self.min_active_fence)?;
        request.fence.compile_write_scope_policy(
            request.denied_prefixes.clone(),
            request.allow_internal_symlinks,
        )
    }

    /// Return the canonical immutable base snapshot path.
    #[must_use]
    pub fn base_root(&self) -> &Path {
        &self.base_root
    }

    /// Return the BLAKE3 digest of the immutable base snapshot.
    #[must_use]
    pub fn base_snapshot_blake3(&self) -> &str {
        &self.base_snapshot_blake3
    }

    /// Return the canonical storage root holding per-branch delta layers.
    #[must_use]
    pub fn storage_root(&self) -> &Path {
        &self.storage_root
    }

    /// Return the recorded scope violation audit trail for a branch.
    #[must_use]
    pub fn scope_violations(&self, branch_id: &str) -> Option<&[ScopeViolationRecord]> {
        self.branches
            .get(branch_id)
            .map(|state| state.scope_violations.as_slice())
    }

    pub(crate) fn branch(&self, branch_id: &str) -> Option<&BranchState> {
        self.branches.get(branch_id)
    }

    pub(crate) fn branch_mut(&mut self, branch_id: &str) -> Option<&mut BranchState> {
        self.branches.get_mut(branch_id)
    }

    pub(crate) fn base_path(&self, relative: &RootRelativePath) -> PathBuf {
        join_confined(&self.base_root, relative)
    }

    fn allocate_branch_id(
        &mut self,
        requested: Option<String>,
        claim_fence: u64,
    ) -> PortResult<String> {
        let candidate = match requested {
            Some(name) => {
                validate_branch_id(&name)?;
                name
            }
            None => {
                self.next_branch_seq = self.next_branch_seq.saturating_add(1);
                format!("branch-f{claim_fence}-{}", self.next_branch_seq)
            }
        };
        if self.branches.contains_key(&candidate) {
            return Err(PortFailure::Domain(Diagnostic::new(
                "branchfs_branch_exists",
                "branchfs.branch_id",
                "a speculative workspace branch with that id already exists",
            )));
        }
        Ok(candidate)
    }
}

impl WorkspaceMountPort for BranchManager {
    fn create_branch(&mut self, request: BranchCreateRequest) -> PortResult<BranchSummary> {
        let policy = WriteScopePolicy::compile(&request.policy).map_err(|error| {
            PortFailure::Domain(Diagnostic::new(
                error.code(),
                "branchfs.policy",
                &error.to_string(),
            ))
        })?;
        let branch_id = self.allocate_branch_id(request.branch_id, request.claim_fence)?;
        let branch_dir = self.storage_root.join("branches").join(&branch_id);
        let files_dir = branch_dir.join("files");
        // True O(1) fork: create ONLY the empty delta directory. Zero base
        // files are copied.
        fs::create_dir_all(&files_dir).map_err(io_failure)?;

        let quota = StorageQuota::new(request.quota_bytes.or(self.default_quota_bytes));
        let state = BranchState {
            branch_id: branch_id.clone(),
            claim_fence: request.claim_fence,
            fence_binding: None,
            policy,
            files_dir,
            delta_files: BTreeSet::new(),
            delta_dirs: BTreeSet::new(),
            tombstones: BTreeSet::new(),
            quota,
            scope_violations: Vec::new(),
        };
        let summary = state.summary();
        self.branches.insert(branch_id, state);
        Ok(summary)
    }

    fn export_delta(&self, branch_id: &str) -> PortResult<BranchDeltaManifest> {
        let state = self.branches.get(branch_id).ok_or_else(|| {
            PortFailure::Domain(Diagnostic::new(
                "branchfs_branch_missing",
                "branchfs.branch_id",
                "speculative workspace branch does not exist",
            ))
        })?;

        let mut added_or_modified = Vec::with_capacity(state.delta_files.len());
        for rel in &state.delta_files {
            let backing = state.files_dir.join(rel);
            let meta = fs::symlink_metadata(&backing).map_err(io_failure)?;
            let manifest_path = WriteScopePolicy::to_manifest_path(rel).map_err(|error| {
                PortFailure::Domain(Diagnostic::new(
                    error.code(),
                    "branchfs.delta_path",
                    &error.to_string(),
                ))
            })?;
            let symlink_target = if meta.file_type().is_symlink() {
                let target = fs::read_link(&backing).map_err(io_failure)?;
                let target_str = WriteScopePolicy::to_manifest_path(&target).map_err(|error| {
                    PortFailure::Domain(Diagnostic::new(
                        error.code(),
                        "branchfs.symlink_target",
                        &error.to_string(),
                    ))
                })?;
                Some(target_str)
            } else {
                None
            };
            let blake3 = kiln_types::Blake3Hex::new(blake3_entry(&backing).map_err(io_failure)?)
                .map_err(PortFailure::Domain)?;
            let mode = entry_mode(&backing).map_err(io_failure)?;
            added_or_modified.push(DeltaFileEntry {
                path: manifest_path,
                mode,
                size_bytes: meta.len(),
                blake3,
                symlink_target,
                delta_backing_path: backing,
            });
        }
        added_or_modified.sort_by(|left, right| left.path.cmp(&right.path));

        let mut deleted = Vec::with_capacity(state.tombstones.len());
        for rel in &state.tombstones {
            if state.delta_files.contains(rel) || state.delta_dirs.contains(rel) {
                continue;
            }
            let manifest_path = WriteScopePolicy::to_manifest_path(rel).map_err(|error| {
                PortFailure::Domain(Diagnostic::new(
                    error.code(),
                    "branchfs.tombstone_path",
                    &error.to_string(),
                ))
            })?;
            deleted.push(manifest_path);
        }
        deleted.sort();

        Ok(BranchDeltaManifest {
            branch_id: state.branch_id.clone(),
            base_snapshot_blake3: self.base_snapshot_blake3.clone(),
            claim_fence: state.claim_fence,
            added_or_modified,
            deleted,
            scope_violations: state.scope_violations.clone(),
        })
    }

    fn abort_branch(&mut self, branch_id: &str) -> PortResult<()> {
        let Some(state) = self.branches.remove(branch_id) else {
            return Err(PortFailure::Domain(Diagnostic::new(
                "branchfs_branch_missing",
                "branchfs.branch_id",
                "speculative workspace branch does not exist",
            )));
        };
        if let Some(branch_dir) = state.files_dir.parent()
            && branch_dir.exists()
        {
            fs::remove_dir_all(branch_dir).map_err(io_failure)?;
        }
        Ok(())
    }

    fn list_branches(&self) -> PortResult<Vec<BranchSummary>> {
        Ok(self.branches.values().map(BranchState::summary).collect())
    }
}

fn validate_branch_id(id: &str) -> PortResult<()> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        || id == "."
        || id == ".."
    {
        return Err(PortFailure::Domain(Diagnostic::new(
            "branchfs_invalid_branch_id",
            "branchfs.branch_id",
            "branch_id must be 1..=128 ASCII alphanumeric, '-', '_', or '.' characters",
        )));
    }
    Ok(())
}

fn fence_error_to_port_failure(error: FencePolicyError) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(
        error.code(),
        "branchfs.fence",
        &error.to_string(),
    ))
}

fn validate_host_root_path(path: &Path, field: &str) -> PortResult<()> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty()
        || bytes.contains(&0)
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(PortFailure::Domain(Diagnostic::new(
            "branchfs_invalid_root_path",
            field,
            "workspace root path must be non-empty without NUL bytes or '..' traversal",
        )));
    }
    Ok(())
}

pub(crate) fn resolve_nearest_existing_ancestor(path: &Path) -> std::io::Result<PathBuf> {
    if path.exists() {
        return path.canonicalize();
    }
    let mut suffix = Vec::new();
    let mut cursor = Some(path);
    while let Some(current) = cursor {
        if current.exists() {
            let mut resolved = current.canonicalize()?;
            for part in suffix.into_iter().rev() {
                resolved.push(part);
            }
            return Ok(resolved);
        }
        if let Some(name) = current.file_name() {
            suffix.push(name.to_os_string());
        }
        cursor = current.parent();
    }
    Ok(path.to_path_buf())
}

fn resolve_storage_preflight(path: &Path) -> PortResult<PathBuf> {
    resolve_nearest_existing_ancestor(path).map_err(io_failure)
}

pub(crate) fn paths_overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

fn io_failure(error: std::io::Error) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: "branchfs_io".to_string(),
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_manager_rejects_overlapping_storage_root_and_symlink_base_root() {
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let base = root.path().join("base");
        fs::create_dir_all(&base).unwrap_or_else(|_| unreachable!());

        // Storage inside base_root must fail closed before mutating base_root.
        let nested_storage = base.join("overlay");
        let err = BranchManager::new(BranchConfig {
            base_root: base.clone(),
            storage_root: nested_storage.clone(),
            base_snapshot_blake3: None,
            default_quota_bytes: None,
        })
        .err()
        .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            err,
            PortFailure::Domain(ref diag) if diag.code == "branchfs_storage_overlaps_base"
        ));
        assert!(
            !nested_storage.exists(),
            "failed preflight must not create directories inside base_root"
        );

        // Storage equal to base_root or parent of base_root must fail closed.
        for bad_storage in [base.clone(), root.path().to_path_buf()] {
            let err = BranchManager::new(BranchConfig {
                base_root: base.clone(),
                storage_root: bad_storage,
                base_snapshot_blake3: None,
                default_quota_bytes: None,
            })
            .err()
            .unwrap_or_else(|| unreachable!());
            assert!(matches!(
                err,
                PortFailure::Domain(ref diag) if diag.code == "branchfs_storage_overlaps_base"
            ));
        }

        // Parent traversal in storage_root fails closed.
        let err = BranchManager::new(BranchConfig {
            base_root: base.clone(),
            storage_root: base.join("../storage"),
            base_snapshot_blake3: None,
            default_quota_bytes: None,
        })
        .err()
        .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            err,
            PortFailure::Domain(ref diag) if diag.code == "branchfs_invalid_root_path"
        ));

        // Symlink base_root fails closed.
        #[cfg(unix)]
        {
            let link_base = root.path().join("base-link");
            std::os::unix::fs::symlink(&base, &link_base).unwrap_or_else(|_| unreachable!());
            let storage = root.path().join("storage");
            let err = BranchManager::new(BranchConfig {
                base_root: link_base,
                storage_root: storage,
                base_snapshot_blake3: None,
                default_quota_bytes: None,
            })
            .err()
            .unwrap_or_else(|| unreachable!());
            assert!(matches!(
                err,
                PortFailure::Domain(ref diag) if diag.code == "branchfs_base_missing"
            ));
        }
    }
}
