//! Claim-fenced derivation sandboxes mounting `mantle-vcs` parent `tree_id`s
//! over $O(1)$ copy-on-write `branchfs` overlays.
//!
//! Enforces:
//! 1. **Parent `tree_id` binding**: validates the 64-char hex BLAKE3 parent
//!    `tree_id` and optionally verifies it against [`crate::storage::blake3_tree`]
//!    of `base_root` fail-closed before any branch state is created.
//! 2. **VFS write-scope & expiry fencing**: every mutation goes through
//!    [`BranchVfs`] fenced entrypoints enforcing [`crate::WriteScopePolicy`],
//!    `fence.expires_ms` (`now_ms < expires_ms`), and monotonic
//!    `min_active_fence`, recording every blocked attempt as a
//!    [`ScopeViolationRecord`].
//! 3. **$O(\Delta)$ residual delta export**: computes deterministic
//!    `derived_tree_id` and `pijul_residual_digest` strictly from
//!    `(parent_tree_id, BranchDeltaManifest)` without rescanning untouched base
//!    files.

use std::fmt;
use std::path::{Path, PathBuf};

use kiln_provider_api::PortFailure;
use kiln_provider_api::workspace_branch::{
    BranchDeltaManifest, ScopeViolationRecord, WorkspaceMountPort,
};
use serde::{Deserialize, Serialize};

use crate::branch::{
    BranchConfig, BranchManager, FencedSandboxCreateRequest, FencedSandboxSummary,
};
use crate::fence::{CLAIM_ID_HEX_LEN, FencePolicyError};
use crate::policy::OpenMode;
use crate::storage::blake3_tree;
use crate::vfs::{BranchVfs, FencedVfsError, OpenHandle, PosixError};

/// Versioned schema identifier for exported derivation sandbox deltas.
pub const DERIVATION_SANDBOX_SCHEMA: &str = "kiln.branchfs.derivation-sandbox.v1";

const DERIVED_TREE_DOMAIN: &[u8] = b"kiln.branchfs.derived-tree-id.v1\0";
const PIJUL_RESIDUAL_DOMAIN: &[u8] = b"kiln.branchfs.pijul-residual.v1\0";

/// Mount specification binding an immutable `mantle-vcs` parent `tree_id` to a
/// host base snapshot directory and disjoint overlay storage directory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleParentTreeMount {
    /// Canonical 64-character lowercase hexadecimal BLAKE3 `tree_id` from `mantle-vcs`.
    pub parent_tree_id: String,
    /// Repository slug (`<owner>/<repo>`) owning the tree.
    pub repository: String,
    /// Immutable host snapshot directory corresponding to `parent_tree_id`.
    pub base_root: PathBuf,
    /// Disjoint host directory holding $O(\Delta)$ branch overlays.
    pub storage_root: PathBuf,
    /// Optional default byte quota for the sandbox overlay.
    #[serde(default)]
    pub default_quota_bytes: Option<u64>,
    /// When `true`, computes `blake3_tree(&base_root)` and fails closed if it
    /// differs from `parent_tree_id`.
    #[serde(default)]
    pub verify_base_tree_digest: bool,
}

/// Deterministic $O(\Delta)$ export binding a `BranchDeltaManifest` to a new
/// `mantle-vcs` `derived_tree_id` and commutative `pijul_residual_digest`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationDeltaExport {
    pub schema: String,
    pub repository: String,
    pub parent_tree_id: String,
    pub derived_tree_id: String,
    pub pijul_residual_digest: String,
    pub claim_id: String,
    pub fence_epoch: u64,
    pub delta_file_count: usize,
    pub deleted_count: usize,
    pub delta_bytes: u64,
    pub scope_violations: Vec<ScopeViolationRecord>,
    pub manifest: BranchDeltaManifest,
}

/// Fail-closed error returned by [`DerivationSandbox`] operations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DerivationSandboxError {
    /// `parent_tree_id` is not a canonical 64-character lowercase hex BLAKE3 digest.
    InvalidParentTreeId { parent_tree_id: String },
    /// `repository` is empty, oversized, or contains control/whitespace characters.
    InvalidRepository { repository: String },
    /// Live `blake3_tree(&base_root)` did not match the declared `parent_tree_id`.
    BaseTreeDigestMismatch { expected: String, actual: String },
    /// Refused by claim-fence validation, expiry, or monotonic fence epoch.
    Fence(FencePolicyError),
    /// Refused by fenced VFS policy or host POSIX error.
    Vfs(FencedVfsError),
    /// Refused by underlying [`BranchManager`] / [`WorkspaceMountPort`].
    Port(PortFailure),
    /// Export refused because one or more scope violations occurred during execution.
    ScopeViolationsPresent { count: usize },
    /// Backing I/O or lock error.
    Io { message: String },
}

impl DerivationSandboxError {
    /// Stable machine-readable error code for audit records and control responses.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidParentTreeId { .. } => "derivation_sandbox_invalid_parent_tree_id",
            Self::InvalidRepository { .. } => "derivation_sandbox_invalid_repository",
            Self::BaseTreeDigestMismatch { .. } => "derivation_sandbox_base_tree_mismatch",
            Self::Fence(error) => error.code(),
            Self::Vfs(FencedVfsError::Fence(error)) => error.code(),
            Self::Vfs(FencedVfsError::Posix(_)) => "derivation_sandbox_posix",
            Self::Port(_) => "derivation_sandbox_port",
            Self::ScopeViolationsPresent { .. } => "derivation_sandbox_scope_violations",
            Self::Io { .. } => "derivation_sandbox_io",
        }
    }
}

impl fmt::Display for DerivationSandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParentTreeId { parent_tree_id } => write!(
                f,
                "parent_tree_id '{parent_tree_id}' must be exactly {CLAIM_ID_HEX_LEN} lowercase hex chars"
            ),
            Self::InvalidRepository { repository } => {
                write!(f, "invalid derivation sandbox repository '{repository}'")
            }
            Self::BaseTreeDigestMismatch { expected, actual } => write!(
                f,
                "base_root blake3_tree digest mismatch: expected '{expected}', observed '{actual}'"
            ),
            Self::Fence(error) => write!(f, "{error}"),
            Self::Vfs(error) => write!(f, "{error}"),
            Self::Port(error) => write!(f, "workspace mount port failure: {error:?}"),
            Self::ScopeViolationsPresent { count } => write!(
                f,
                "cannot seal clean derivation delta with {count} recorded scope violation(s)"
            ),
            Self::Io { message } => write!(f, "derivation sandbox I/O error: {message}"),
        }
    }
}

impl std::error::Error for DerivationSandboxError {}

impl From<FencePolicyError> for DerivationSandboxError {
    fn from(error: FencePolicyError) -> Self {
        Self::Fence(error)
    }
}

impl From<FencedVfsError> for DerivationSandboxError {
    fn from(error: FencedVfsError) -> Self {
        Self::Vfs(error)
    }
}

impl From<PortFailure> for DerivationSandboxError {
    fn from(error: PortFailure) -> Self {
        Self::Port(error)
    }
}

/// Active claim-fenced derivation sandbox mounted over a `mantle-vcs` parent
/// `tree_id`.
#[derive(Debug)]
pub struct DerivationSandbox {
    vfs: BranchVfs,
    repository: String,
    parent_tree_id: String,
    summary: FencedSandboxSummary,
}

impl DerivationSandbox {
    /// Mount `mount.parent_tree_id` and provision a claim-fenced branch
    /// sandbox via [`FencedSandboxCreateRequest`].
    ///
    /// Fails closed before creating any overlay files if `parent_tree_id` is
    /// malformed, `base_root` digest verification fails, or the claim fence is
    /// invalid, expired, or has an invalid write-scope policy.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError`] on any validation, fence, or I/O failure.
    pub fn mount(
        mount: MantleParentTreeMount,
        request: FencedSandboxCreateRequest,
    ) -> Result<Self, DerivationSandboxError> {
        validate_tree_id(&mount.parent_tree_id)?;
        validate_repository(&mount.repository)?;

        if mount.verify_base_tree_digest {
            let actual = blake3_tree(&mount.base_root).map_err(|err| DerivationSandboxError::Io {
                message: err.to_string(),
            })?;
            if actual != mount.parent_tree_id {
                return Err(DerivationSandboxError::BaseTreeDigestMismatch {
                    expected: mount.parent_tree_id,
                    actual,
                });
            }
        }

        // Pre-validate claim fence statically before creating manager storage.
        request.fence.check_liveness(request.now_ms, 0)?;

        let mut manager = BranchManager::new(BranchConfig {
            base_root: mount.base_root,
            storage_root: mount.storage_root,
            base_snapshot_blake3: Some(mount.parent_tree_id.clone()),
            default_quota_bytes: mount.default_quota_bytes,
        })?;
        let summary = manager.create_fenced_sandbox(request)?;
        let vfs = BranchVfs::new(manager);

        Ok(Self {
            vfs,
            repository: mount.repository,
            parent_tree_id: mount.parent_tree_id,
            summary,
        })
    }

    /// Return the mounted `mantle-vcs` parent `tree_id`.
    #[must_use]
    pub fn parent_tree_id(&self) -> &str {
        &self.parent_tree_id
    }

    /// Return the repository slug bound to this sandbox.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// Return the active branch identifier.
    #[must_use]
    pub fn branch_id(&self) -> &str {
        &self.summary.branch.branch_id
    }

    /// Return the provisioned sandbox summary.
    #[must_use]
    pub const fn summary(&self) -> &FencedSandboxSummary {
        &self.summary
    }

    /// Return a handle to the underlying fenced [`BranchVfs`].
    #[must_use]
    pub const fn vfs(&self) -> &BranchVfs {
        &self.vfs
    }

    /// Monotonically advance the manager's minimum active claim fence floor.
    ///
    /// Any subsequent write or export from a sandbox whose `fence_epoch < min_fence`
    /// fails closed with [`FencePolicyError::FenceSuperseded`].
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Io`] if the internal lock is poisoned.
    pub fn advance_min_active_fence(&self, min_fence: u64) -> Result<(), DerivationSandboxError> {
        let shared = self.vfs.shared_manager();
        let mut manager = shared.lock().map_err(|_| DerivationSandboxError::Io {
            message: "branch manager lock poisoned".to_string(),
        })?;
        manager.advance_min_active_fence(min_fence);
        Ok(())
    }

    /// Open a path in read-only or write mode with claim-fence enforcement.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] on fence or POSIX denial.
    pub fn open(
        &self,
        raw_path: &str,
        mode: OpenMode,
        now_ms: u64,
    ) -> Result<OpenHandle, DerivationSandboxError> {
        self.vfs
            .fenced_open(self.branch_id(), raw_path, mode, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Read a file through lazy base-tree fallback.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] on POSIX error.
    pub fn read(&self, raw_path: &str) -> Result<Vec<u8>, DerivationSandboxError> {
        self.vfs
            .read(self.branch_id(), raw_path)
            .map_err(|err| DerivationSandboxError::Vfs(FencedVfsError::Posix(err)))
    }

    /// Create an empty file under claim-fence enforcement.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] if out-of-scope, expired,
    /// superseded, or failing POSIX invariants.
    pub fn create(
        &self,
        raw_path: &str,
        mode: u32,
        now_ms: u64,
    ) -> Result<(), DerivationSandboxError> {
        self.vfs
            .fenced_create(self.branch_id(), raw_path, mode, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Replace full file contents under claim-fence and expiry enforcement.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] if blocked by scope, expiry,
    /// supersession, or storage quota.
    pub fn write_full(
        &self,
        raw_path: &str,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), DerivationSandboxError> {
        self.vfs
            .fenced_write_full(self.branch_id(), raw_path, data, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Write `data` at `offset` under claim-fence and expiry enforcement.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] if blocked by scope, expiry,
    /// supersession, or storage quota.
    pub fn write(
        &self,
        raw_path: &str,
        offset: u64,
        data: &[u8],
        now_ms: u64,
    ) -> Result<usize, DerivationSandboxError> {
        self.vfs
            .fenced_write(self.branch_id(), raw_path, offset, data, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Create a directory under claim-fence enforcement.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] on fence or POSIX denial.
    pub fn mkdir(&self, raw_path: &str, now_ms: u64) -> Result<(), DerivationSandboxError> {
        self.vfs
            .fenced_mkdir(self.branch_id(), raw_path, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Unlink a file under claim-fence enforcement (tombstoning base files).
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] on fence or POSIX denial.
    pub fn unlink(&self, raw_path: &str, now_ms: u64) -> Result<(), DerivationSandboxError> {
        self.vfs
            .fenced_unlink(self.branch_id(), raw_path, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Rename `raw_src` to `raw_dst` enforcing claim-fence scope on both paths.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] on fence or POSIX denial.
    pub fn rename(
        &self,
        raw_src: &str,
        raw_dst: &str,
        now_ms: u64,
    ) -> Result<(), DerivationSandboxError> {
        self.vfs
            .fenced_rename(self.branch_id(), raw_src, raw_dst, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Create a confined internal symlink under claim-fence enforcement.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Vfs`] on fence or confinement denial.
    pub fn symlink(
        &self,
        raw_link: &str,
        raw_target: &str,
        now_ms: u64,
    ) -> Result<(), DerivationSandboxError> {
        self.vfs
            .fenced_symlink(self.branch_id(), raw_link, raw_target, now_ms)
            .map_err(DerivationSandboxError::Vfs)
    }

    /// Return all recorded [`ScopeViolationRecord`] entries for this sandbox.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError::Io`] if the manager lock is poisoned.
    pub fn scope_violations(&self) -> Result<Vec<ScopeViolationRecord>, DerivationSandboxError> {
        let shared = self.vfs.shared_manager();
        let manager = shared.lock().map_err(|_| DerivationSandboxError::Io {
            message: "branch manager lock poisoned".to_string(),
        })?;
        Ok(manager
            .scope_violations(self.branch_id())
            .map(<[ScopeViolationRecord]>::to_vec)
            .unwrap_or_default())
    }

    /// Export an $O(\Delta)$ [`DerivationDeltaExport`] containing the
    /// [`BranchDeltaManifest`], deterministic `derived_tree_id`, and
    /// `pijul_residual_digest`.
    ///
    /// Enforces claim-fence liveness (`now_ms < expires_ms` and
    /// `fence_epoch >= min_active_fence`) before sealing the delta. When
    /// `require_clean_violations` is `true`, any prior recorded
    /// [`ScopeViolationRecord`] fails closed with
    /// [`DerivationSandboxError::ScopeViolationsPresent`].
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError`] on expired/superseded fence,
    /// violations present (when required clean), or export failure.
    pub fn export_derivation_delta(
        &self,
        now_ms: u64,
        require_clean_violations: bool,
    ) -> Result<DerivationDeltaExport, DerivationSandboxError> {
        let shared = self.vfs.shared_manager();
        let manager = shared.lock().map_err(|_| DerivationSandboxError::Io {
            message: "branch manager lock poisoned".to_string(),
        })?;
        let min_active_fence = manager.min_active_fence();
        if let Some(binding) = manager.fence_binding(self.branch_id()) {
            binding.check_liveness(now_ms, min_active_fence)?;
        }
        let manifest = manager.export_delta(self.branch_id())?;
        if require_clean_violations && !manifest.scope_violations.is_empty() {
            return Err(DerivationSandboxError::ScopeViolationsPresent {
                count: manifest.scope_violations.len(),
            });
        }

        let (derived_tree_id, pijul_residual_digest) =
            derive_tree_and_pijul_residual(&self.parent_tree_id, &manifest);
        let delta_bytes = manifest
            .added_or_modified
            .iter()
            .fold(0u64, |acc, entry| acc.saturating_add(entry.size_bytes));

        Ok(DerivationDeltaExport {
            schema: DERIVATION_SANDBOX_SCHEMA.to_string(),
            repository: self.repository.clone(),
            parent_tree_id: self.parent_tree_id.clone(),
            derived_tree_id,
            pijul_residual_digest,
            claim_id: self.summary.claim_id.clone(),
            fence_epoch: self.summary.fence_epoch,
            delta_file_count: manifest.added_or_modified.len(),
            deleted_count: manifest.deleted.len(),
            delta_bytes,
            scope_violations: manifest.scope_violations.clone(),
            manifest,
        })
    }

    /// Abort the sandbox branch and reclaim its $O(\Delta)$ overlay storage.
    ///
    /// # Errors
    /// Returns [`DerivationSandboxError`] if cleanup fails.
    pub fn abort(self) -> Result<(), DerivationSandboxError> {
        let shared = self.vfs.shared_manager();
        let mut manager = shared.lock().map_err(|_| DerivationSandboxError::Io {
            message: "branch manager lock poisoned".to_string(),
        })?;
        manager.abort_branch(self.branch_id())?;
        Ok(())
    }
}

/// Compute the deterministic $O(\Delta)$ `(derived_tree_id, pijul_residual_digest)`
/// pair from an immutable `parent_tree_id` and sorted [`BranchDeltaManifest`].
///
/// Touching zero base files makes this strictly $O(|\text{added\_or\_modified}| + |\text{deleted}|)$.
#[must_use]
pub fn derive_tree_and_pijul_residual(
    parent_tree_id: &str,
    manifest: &BranchDeltaManifest,
) -> (String, String) {
    let mut tree_hasher = blake3::Hasher::new();
    tree_hasher.update(DERIVED_TREE_DOMAIN);
    push_len_prefixed(&mut tree_hasher, parent_tree_id.as_bytes());
    hash_delta_entries(&mut tree_hasher, manifest);
    let derived_tree_id = tree_hasher.finalize().to_hex().to_string();

    let mut residual_hasher = blake3::Hasher::new();
    residual_hasher.update(PIJUL_RESIDUAL_DOMAIN);
    push_len_prefixed(&mut residual_hasher, parent_tree_id.as_bytes());
    push_len_prefixed(&mut residual_hasher, derived_tree_id.as_bytes());
    residual_hasher.update(&manifest.claim_fence.to_le_bytes());
    hash_delta_entries(&mut residual_hasher, manifest);
    let pijul_residual_digest = residual_hasher.finalize().to_hex().to_string();

    (derived_tree_id, pijul_residual_digest)
}

/// Compute the canonical `blake3_tree` digest for a host snapshot directory so
/// callers can obtain a `mantle-vcs` `parent_tree_id` directly.
///
/// # Errors
/// Returns [`DerivationSandboxError::Io`] on filesystem traversal failure.
pub fn compute_parent_tree_id(base_root: &Path) -> Result<String, DerivationSandboxError> {
    blake3_tree(base_root).map_err(|err| DerivationSandboxError::Io {
        message: err.to_string(),
    })
}

fn hash_delta_entries(hasher: &mut blake3::Hasher, manifest: &BranchDeltaManifest) {
    let mut entries: Vec<_> = manifest.added_or_modified.iter().collect();
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    hasher.update(&(entries.len() as u64).to_le_bytes());
    for entry in entries {
        push_len_prefixed(hasher, entry.path.as_bytes());
        hasher.update(&entry.mode.to_le_bytes());
        hasher.update(&entry.size_bytes.to_le_bytes());
        push_len_prefixed(hasher, entry.blake3.as_bytes());
        match &entry.symlink_target {
            Some(target) => {
                hasher.update(&[1]);
                push_len_prefixed(hasher, target.as_bytes());
            }
            None => {
                hasher.update(&[0]);
            }
        }
    }

    let mut deleted: Vec<&str> = manifest.deleted.iter().map(String::as_str).collect();
    deleted.sort_unstable();
    hasher.update(&(deleted.len() as u64).to_le_bytes());
    for path in deleted {
        push_len_prefixed(hasher, path.as_bytes());
    }
}

fn push_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn validate_tree_id(tree_id: &str) -> Result<(), DerivationSandboxError> {
    if tree_id.len() == CLAIM_ID_HEX_LEN
        && tree_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(DerivationSandboxError::InvalidParentTreeId {
            parent_tree_id: tree_id.to_string(),
        })
    }
}

fn validate_repository(repository: &str) -> Result<(), DerivationSandboxError> {
    if repository.is_empty()
        || repository.len() > 256
        || repository
            .bytes()
            .any(|b| b == 0 || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(DerivationSandboxError::InvalidRepository {
            repository: repository.to_string(),
        });
    }
    let Some((owner, name)) = repository.split_once('/') else {
        return Err(DerivationSandboxError::InvalidRepository {
            repository: repository.to_string(),
        });
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return Err(DerivationSandboxError::InvalidRepository {
            repository: repository.to_string(),
        });
    }
    Ok(())
}

#[allow(dead_code)]
fn _assert_posix_error_reachable(_: PosixError) {}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::fence::ClaimFenceBinding;

    fn sample_claim_id() -> String {
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string()
    }

    fn setup_base_snapshot() -> Result<(tempfile::TempDir, PathBuf, PathBuf, String), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let base = dir.path().join("base");
        let storage = dir.path().join("storage");
        fs::create_dir_all(base.join("crates/alpha/src")).map_err(|e| e.to_string())?;
        fs::create_dir_all(base.join("crates/beta/src")).map_err(|e| e.to_string())?;
        fs::write(base.join("crates/alpha/src/lib.rs"), b"pub fn alpha() -> u32 { 1 }\n")
            .map_err(|e| e.to_string())?;
        fs::write(base.join("crates/beta/src/lib.rs"), b"pub fn beta() -> u32 { 2 }\n")
            .map_err(|e| e.to_string())?;
        let parent_tree_id = compute_parent_tree_id(&base).map_err(|e| e.to_string())?;
        Ok((dir, base, storage, parent_tree_id))
    }

    fn sample_request(now_ms: u64, expires_ms: u64, fence_epoch: u64) -> FencedSandboxCreateRequest {
        let fence = ClaimFenceBinding::new(
            sample_claim_id(),
            fence_epoch,
            expires_ms,
            vec!["crates/alpha".to_string()],
            None,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
        FencedSandboxCreateRequest {
            branch_id: Some("drv-sandbox-1".to_string()),
            fence,
            now_ms,
            denied_prefixes: Vec::new(),
            allow_internal_symlinks: true,
            quota_bytes: Some(1024 * 1024),
        }
    }

    #[test]
    fn mount_verifies_parent_tree_id_and_rejects_mismatch() -> Result<(), String> {
        let (_dir, base, storage, parent_tree_id) = setup_base_snapshot()?;
        let bad_tree_id = "f".repeat(64);

        let err = DerivationSandbox::mount(
            MantleParentTreeMount {
                parent_tree_id: bad_tree_id.clone(),
                repository: "OnixResearch/kiln".to_string(),
                base_root: base.clone(),
                storage_root: storage.clone(),
                default_quota_bytes: None,
                verify_base_tree_digest: true,
            },
            sample_request(1_000, 10_000, 7),
        )
        .err()
        .ok_or_else(|| "expected mismatch error".to_string())?;

        assert_eq!(
            err,
            DerivationSandboxError::BaseTreeDigestMismatch {
                expected: bad_tree_id,
                actual: parent_tree_id.clone(),
            }
        );

        let sandbox = DerivationSandbox::mount(
            MantleParentTreeMount {
                parent_tree_id: parent_tree_id.clone(),
                repository: "OnixResearch/kiln".to_string(),
                base_root: base,
                storage_root: storage,
                default_quota_bytes: None,
                verify_base_tree_digest: true,
            },
            sample_request(1_000, 10_000, 7),
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(sandbox.parent_tree_id(), parent_tree_id);
        assert_eq!(sandbox.branch_id(), "drv-sandbox-1");
        Ok(())
    }

    #[test]
    fn enforces_write_scope_and_expiry_and_records_scope_violations() -> Result<(), String> {
        let (_dir, base, storage, parent_tree_id) = setup_base_snapshot()?;
        let sandbox = DerivationSandbox::mount(
            MantleParentTreeMount {
                parent_tree_id: parent_tree_id.clone(),
                repository: "OnixResearch/kiln".to_string(),
                base_root: base.clone(),
                storage_root: storage,
                default_quota_bytes: None,
                verify_base_tree_digest: true,
            },
            sample_request(1_000, 5_000, 9),
        )
        .map_err(|e| e.to_string())?;

        // In-scope write succeeds before expiry.
        sandbox
            .write_full(
                "crates/alpha/src/lib.rs",
                b"pub fn alpha() -> u32 { 42 }\n",
                2_000,
            )
            .map_err(|e| e.to_string())?;

        // Out-of-scope write to crates/beta is physically blocked and logged.
        let out_of_scope = sandbox.write_full("crates/beta/src/lib.rs", b"hacked", 2_100);
        assert!(matches!(
            out_of_scope,
            Err(DerivationSandboxError::Vfs(FencedVfsError::Fence(
                FencePolicyError::ScopeDenied { .. }
            )))
        ));

        // Write into .git metadata is physically blocked and logged.
        let git_write = sandbox.write_full(".git/HEAD", b"ref: refs/heads/pwn", 2_200);
        assert!(matches!(
            git_write,
            Err(DerivationSandboxError::Vfs(FencedVfsError::Fence(
                FencePolicyError::ScopeDenied { .. }
            )))
        ));

        // Write at or after fence.expires_ms (5_000) is physically blocked and logged.
        let expired_write = sandbox.write_full("crates/alpha/src/new.rs", b"late", 5_000);
        assert!(matches!(
            expired_write,
            Err(DerivationSandboxError::Vfs(FencedVfsError::Fence(
                FencePolicyError::FenceExpired {
                    now_ms: 5_000,
                    expires_ms: 5_000,
                    ..
                }
            )))
        ));

        let violations = sandbox.scope_violations().map_err(|e| e.to_string())?;
        assert_eq!(violations.len(), 3);
        assert_eq!(
            violations.first().map(|v| v.path.as_str()),
            Some("crates/beta/src/lib.rs")
        );
        assert_eq!(
            violations.get(1).map(|v| v.path.as_str()),
            Some(".git/HEAD")
        );
        assert_eq!(
            violations.get(2).map(|v| v.reason.as_str()),
            Some("branchfs_fence_expired")
        );

        // Clean export fails closed when require_clean_violations = true.
        let strict_export = sandbox.export_derivation_delta(4_000, true);
        assert_eq!(
            strict_export,
            Err(DerivationSandboxError::ScopeViolationsPresent { count: 3 })
        );

        // Audit export before expiry succeeds and emits O(delta) tree_id + pijul residual.
        let export = sandbox
            .export_derivation_delta(4_000, false)
            .map_err(|e| e.to_string())?;
        assert_eq!(export.schema, DERIVATION_SANDBOX_SCHEMA);
        assert_eq!(export.parent_tree_id, parent_tree_id);
        assert_ne!(export.derived_tree_id, export.parent_tree_id);
        assert_eq!(export.derived_tree_id.len(), 64);
        assert_eq!(export.pijul_residual_digest.len(), 64);
        assert_eq!(export.delta_file_count, 1);
        assert_eq!(export.deleted_count, 0);
        assert_eq!(export.scope_violations.len(), 3);

        // Exporting past fence expiry fails closed.
        let expired_export = sandbox.export_derivation_delta(5_000, false);
        assert!(matches!(
            expired_export,
            Err(DerivationSandboxError::Fence(
                FencePolicyError::FenceExpired { .. }
            ))
        ));

        // Base snapshot on disk remained completely untouched.
        let base_alpha =
            fs::read(base.join("crates/alpha/src/lib.rs")).map_err(|e| e.to_string())?;
        assert_eq!(base_alpha, b"pub fn alpha() -> u32 { 1 }\n");
        let base_beta =
            fs::read(base.join("crates/beta/src/lib.rs")).map_err(|e| e.to_string())?;
        assert_eq!(base_beta, b"pub fn beta() -> u32 { 2 }\n");
        Ok(())
    }

    #[test]
    fn o_delta_tree_id_and_pijul_residual_are_deterministic_and_fence_supersession_blocks()
    -> Result<(), String> {
        let (_dir, base, storage, parent_tree_id) = setup_base_snapshot()?;
        let sandbox = DerivationSandbox::mount(
            MantleParentTreeMount {
                parent_tree_id: parent_tree_id.clone(),
                repository: "OnixResearch/kiln".to_string(),
                base_root: base,
                storage_root: storage,
                default_quota_bytes: None,
                verify_base_tree_digest: true,
            },
            sample_request(1_000, 20_000, 12),
        )
        .map_err(|e| e.to_string())?;

        sandbox
            .write_full("crates/alpha/src/added.rs", b"pub const X: u8 = 7;\n", 1_500)
            .map_err(|e| e.to_string())?;
        sandbox
            .unlink("crates/alpha/src/lib.rs", 1_600)
            .map_err(|e| e.to_string())?;

        let export_a = sandbox
            .export_derivation_delta(2_000, true)
            .map_err(|e| e.to_string())?;
        let export_b = sandbox
            .export_derivation_delta(2_000, true)
            .map_err(|e| e.to_string())?;
        assert_eq!(export_a, export_b);
        assert_eq!(export_a.delta_file_count, 1);
        assert_eq!(export_a.deleted_count, 1);
        assert_eq!(export_a.manifest.deleted, vec!["crates/alpha/src/lib.rs"]);

        // Advancing min_active_fence above 12 immediately blocks further writes and export.
        sandbox
            .advance_min_active_fence(13)
            .map_err(|e| e.to_string())?;
        assert!(matches!(
            sandbox.write_full("crates/alpha/src/added.rs", b"stale", 2_500),
            Err(DerivationSandboxError::Vfs(FencedVfsError::Fence(
                FencePolicyError::FenceSuperseded {
                    fence_epoch: 12,
                    min_active_fence: 13,
                    ..
                }
            )))
        ));
        assert!(matches!(
            sandbox.export_derivation_delta(2_500, false),
            Err(DerivationSandboxError::Fence(
                FencePolicyError::FenceSuperseded { .. }
            ))
        ));

        sandbox.abort().map_err(|e| e.to_string())?;
        Ok(())
    }
}
