//! Provider-neutral workspace branch and Pijul delta bridge contracts.
//!
//! This module contains only pure data transfer records and port traits under
//! the workspace MIT/Apache-2.0 license. Concrete filesystem isolation
//! (`kiln-workspace-branchfs`) and Pijul/Git materialization
//! (`kiln-adapter-pijul`) live behind these traits.

/// Always-denied VCS/control metadata directories inside any scoped workspace.
pub const DEFAULT_DENIED_PREFIXES: &[&str] = &[".git", ".pijul", ".kiln"];

/// Claim-derived write-fencing policy enforced by a scoped workspace branch.
///
/// An empty `allowed_prefixes` vector permits writes anywhere inside the
/// repository root except `denied_prefixes`. Non-empty `allowed_prefixes`
/// restricts all mutating operations (`write`, `create`, `mkdir`, `unlink`,
/// `rmdir`, `rename`, `symlink`, `link`) strictly to descendants of those
/// normalized root-relative prefixes while keeping the full repository readable.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteScopePolicySpec {
    pub allowed_prefixes: Vec<String>,
    pub denied_prefixes: Vec<String>,
    pub allow_internal_symlinks: bool,
}

impl WriteScopePolicySpec {
    /// Construct a policy for the given allowed prefixes with default metadata
    /// denials (`.git`, `.pijul`, `.kiln`) and internal symlinks allowed.
    #[must_use]
    pub fn for_prefixes(allowed_prefixes: Vec<String>) -> Self {
        Self {
            allowed_prefixes,
            denied_prefixes: DEFAULT_DENIED_PREFIXES
                .iter()
                .map(|prefix| (*prefix).to_string())
                .collect(),
            allow_internal_symlinks: true,
        }
    }

    /// Construct a whole-repository write policy that still forbids writes into
    /// `.git`, `.pijul`, and `.kiln`.
    #[must_use]
    pub fn whole_repository() -> Self {
        Self::for_prefixes(Vec::new())
    }
}

/// Request to create an isolated $O(1)$ copy-on-write workspace branch over an
/// immutable base snapshot.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchCreateRequest {
    pub branch_id: Option<String>,
    pub claim_fence: u64,
    pub policy: WriteScopePolicySpec,
    pub quota_bytes: Option<u64>,
}

/// One added or modified file (or internal symlink) exported from a workspace
/// branch delta layer.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeltaFileEntry {
    pub path: String,
    pub mode: u32,
    pub size_bytes: u64,
    pub blake3: String,
    pub symlink_target: Option<String>,
    pub delta_backing_path: std::path::PathBuf,
}

/// Audit record emitted whenever a worker attempts a forbidden write, escape,
/// symlink escape, or writable passthrough outside its claim scope.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeViolationRecord {
    pub operation: String,
    pub path: String,
    pub reason: String,
}

/// Deterministic, self-contained delta exported from a speculative workspace
/// branch for recording as a commutative Pijul change.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchDeltaManifest {
    pub branch_id: String,
    pub base_snapshot_blake3: String,
    pub claim_fence: u64,
    pub added_or_modified: Vec<DeltaFileEntry>,
    pub deleted: Vec<String>,
    pub scope_violations: Vec<ScopeViolationRecord>,
}

/// Summary of an active speculative workspace branch.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchSummary {
    pub branch_id: String,
    pub claim_fence: u64,
    pub delta_files: usize,
    pub tombstones: usize,
    pub used_bytes: u64,
    pub scope_violations: usize,
}

/// Port implemented by a speculative copy-on-write workspace manager.
pub trait WorkspaceMountPort {
    /// Create a new branch bound to a Kiln claim fence and write-scope policy.
    fn create_branch(&mut self, request: BranchCreateRequest) -> crate::PortResult<BranchSummary>;

    /// Export a deterministic delta manifest of all files modified, added, or
    /// tombstoned in `branch_id` without mutating the immutable base tree.
    fn export_delta(&self, branch_id: &str) -> crate::PortResult<BranchDeltaManifest>;

    /// Discard a speculative branch and reclaim its delta backing storage.
    fn abort_branch(&mut self, branch_id: &str) -> crate::PortResult<()>;

    /// List all currently active speculative branches.
    fn list_branches(&self) -> crate::PortResult<Vec<BranchSummary>>;
}

/// Native Pijul change recorded from an exported workspace delta manifest.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PijulRecordedChange {
    pub change_hash: kiln_core::types::ExternalRef,
    pub channel: kiln_core::types::ExternalRef,
    pub state_before: kiln_core::types::ExternalRef,
    pub state_after: kiln_core::types::ExternalRef,
    pub touched_paths: Vec<String>,
    pub claim_fence: u64,
    pub branch_id: String,
}

/// Request to compose multiple Pijul changes commutatively on an ephemeral
/// staging channel forked from `base_channel`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PijulComposeRequest {
    pub base_channel: String,
    pub staging_channel: String,
    pub change_hashes: Vec<String>,
}

/// Observation of a conflict-free staging channel composition.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PijulComposeObservation {
    pub staging_channel: kiln_core::types::ExternalRef,
    pub state_hash: kiln_core::types::ExternalRef,
    pub applied_changes: Vec<kiln_core::types::ExternalRef>,
    pub entries: Vec<kiln_core::source::PijulSnapshotEntry>,
}

/// Declarative split-repository view filter used to project a public subset of
/// a canonical Pijul monorepo channel into a deterministic 1-way Git mirror.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitViewPolicy {
    pub name: String,
    pub allowed_prefixes: Vec<String>,
    pub denied_prefixes: Vec<String>,
    pub strip_prefix: Option<String>,
}

/// Receipt of a deterministic 1-way Git commit projected from a Pijul channel.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitViewProjection {
    pub view_name: String,
    pub source_channel: kiln_core::types::ExternalRef,
    pub source_state_hash: kiln_core::types::ExternalRef,
    pub git_commit_oid: String,
    pub projected_files: Vec<String>,
    pub included_changes: Vec<kiln_core::types::ExternalRef>,
}

/// Port bridging exported copy-on-write workspace deltas into Pijul changes,
/// commutative staging channels, and dependency-cone-verified 1-way Git views.
pub trait PijulDeltaPort {
    /// Record an exported workspace delta manifest as a native Pijul change on
    /// `target_channel` (creating `target_channel` forked from `base_channel`
    /// when needed).
    fn record_branch_delta(
        &self,
        base_channel: &str,
        target_channel: &str,
        manifest: &BranchDeltaManifest,
        message: &str,
    ) -> crate::PortResult<PijulRecordedChange>;

    /// Fork `staging_channel` from `base_channel`, apply all named changes
    /// commutatively, verify zero conflicts, and return the composed snapshot.
    fn compose_staging_channel(
        &self,
        request: &PijulComposeRequest,
    ) -> crate::PortResult<PijulComposeObservation>;

    /// Project a Pijul channel into a deterministic 1-way Git commit in
    /// `target_git_repo` after verifying that no change touching an allowed
    /// split-view prefix transitively depends on any change touching a private
    /// or outside path.
    fn project_git_view(
        &self,
        source_channel: &str,
        policy: &SplitViewPolicy,
        target_git_repo: &std::path::Path,
        target_ref: &str,
    ) -> crate::PortResult<GitViewProjection>;
}
