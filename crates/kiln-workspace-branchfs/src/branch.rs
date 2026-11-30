//! True $O(1)$ lazy-base copy-on-write branch manager implementing
//! [`kiln_provider_api::workspace_branch::WorkspaceMountPort`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use cap_root_core::RootRelativePath;
use kiln_core::types::Diagnostic;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, BranchDeltaManifest, BranchSummary, DeltaFileEntry, ScopeViolationRecord,
    WorkspaceMountPort,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};

use crate::policy::{WriteScopePolicy, join_confined};
use crate::storage::{StorageQuota, blake3_entry, blake3_tree, entry_mode};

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
        if !config.base_root.is_dir() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "branchfs_base_missing",
                "branchfs.base_root",
                "base workspace snapshot directory does not exist",
            )));
        }
        let base_root = config.base_root.canonicalize().map_err(io_failure)?;
        let branches_dir = config.storage_root.join("branches");
        fs::create_dir_all(&branches_dir).map_err(io_failure)?;
        let storage_root = config.storage_root.canonicalize().map_err(io_failure)?;
        let base_snapshot_blake3 = match config.base_snapshot_blake3 {
            Some(digest) if !digest.is_empty() => digest,
            _ => blake3_tree(&base_root).map_err(io_failure)?,
        };
        Ok(Self {
            base_root,
            storage_root,
            base_snapshot_blake3,
            default_quota_bytes: config.default_quota_bytes,
            branches: BTreeMap::new(),
            next_branch_seq: 0,
        })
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
            let blake3 = blake3_entry(&backing).map_err(io_failure)?;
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

fn io_failure(error: std::io::Error) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: "branchfs_io".to_string(),
        message: error.to_string(),
    })
}
