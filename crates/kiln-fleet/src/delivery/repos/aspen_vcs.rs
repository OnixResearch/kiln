//! Aspen VCS CoW CAS agent workspace backend and shared Jujutsu `op_heads` lineage tracker.
//!
//! Eliminates SSH `git-upload-pack` capture on Aspen-backed repositories by materializing
//! isolated Copy-on-Write agent workspaces directly from content-addressed BLAKE3 tree
//! snapshots, tracking shared `.jj/repo/op_heads/heads` lineage across concurrent agents,
//! and flushing dirty agent overlays back into Aspen CAS as verifiable BLAKE3 tree roots.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Canonical schema tag for persisted Aspen CAS tree snapshots.
pub const ASPEN_VCS_TREE_SCHEMA: &str = "aspen.vcs.tree.v1";
/// Canonical schema tag for per-workspace CoW overlay manifests.
pub const ASPEN_VCS_WORKSPACE_SCHEMA: &str = "aspen.vcs.workspace.v1";
/// Canonical schema tag for shared Jujutsu operation-head lineage records.
pub const ASPEN_VCS_OP_HEAD_SCHEMA: &str = "aspen.vcs.jj-op-head.v1";
/// Store backend identifier written to `.jj/repo/store/type` for Aspen CAS repos.
pub const ASPEN_VCS_STORE_TYPE: &str = "aspen-cas";
/// Metadata directory placed inside each spawned CoW agent workspace.
pub const ASPEN_VCS_METADATA_DIR: &str = ".aspen-vcs";

/// Hard upper bound on entries in one Aspen CAS tree snapshot.
pub const MAX_ASPEN_TREE_ENTRIES: usize = 4_096;
/// Hard upper bound on a single blob stored in or materialized from Aspen CAS (16 MiB).
pub const MAX_ASPEN_BLOB_BYTES: usize = 16 * 1_024 * 1_024;
/// Hard upper bound on serialized tree/workspace/op-head JSON documents (2 MiB).
pub const MAX_ASPEN_JSON_BYTES: u64 = 2 * 1_024 * 1_024;
/// Hard upper bound on relative path length in bytes.
pub const MAX_ASPEN_PATH_BYTES: usize = 1_024;
/// Hard upper bound on active concurrent Jujutsu operation heads tracked per repository.
pub const MAX_ASPEN_OP_HEADS: usize = super::types::MAX_OPERATION_HEADS_SCAN;
/// Hard upper bound on workspace/repo/agent identifier bytes.
pub const MAX_ASPEN_IDENTIFIER_BYTES: usize = 128;

const ASPEN_TREE_ROOT_DOMAIN: &str = "aspen.vcs.tree-root.v1";
const ASPEN_OP_HEAD_DOMAIN: &str = "aspen.vcs.jj-op-head-id.v1";
const BLAKE3_HEX_LEN: usize = 64;
const JJ_OP_HEAD_HEX_LEN: usize = super::types::OPERATION_ID_HEX;

/// Content-addressed metadata for one regular file inside an [`AspenTreeSnapshot`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspenTreeEntry {
    pub blake3_digest: String,
    pub byte_len: u64,
    pub is_executable: bool,
}

/// Verifiable, content-addressed Aspen VCS tree snapshot stored in Aspen CAS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspenTreeSnapshot {
    pub schema: String,
    pub repo_id: String,
    pub tree_root: String,
    pub entries: BTreeMap<String, AspenTreeEntry>,
}

impl AspenTreeSnapshot {
    /// Construct a new snapshot with its canonical BLAKE3 `tree_root`.
    pub fn new(
        repo_id: impl Into<String>,
        entries: BTreeMap<String, AspenTreeEntry>,
    ) -> Result<Self, AspenVcsError> {
        let repo_id = repo_id.into();
        validate_identifier("repo_id", &repo_id)?;
        if entries.len() > MAX_ASPEN_TREE_ENTRIES {
            return Err(AspenVcsError::BoundExceeded {
                kind: "tree_entries",
                count: entries.len(),
                max: MAX_ASPEN_TREE_ENTRIES,
            });
        }
        for (path, entry) in &entries {
            validate_relative_path(path)?;
            validate_blake3_hex("blake3_digest", &entry.blake3_digest)?;
            let max_blob_u64 = u64::try_from(MAX_ASPEN_BLOB_BYTES).unwrap_or(u64::MAX);
            if entry.byte_len > max_blob_u64 {
                return Err(AspenVcsError::BoundExceeded {
                    kind: "blob_bytes",
                    count: usize::try_from(entry.byte_len).unwrap_or(usize::MAX),
                    max: MAX_ASPEN_BLOB_BYTES,
                });
            }
        }
        let prefix_conflicts = detect_path_prefix_conflicts(&entries);
        if let Some(first_conflict) = prefix_conflicts.first() {
            return Err(AspenVcsError::InvalidPath {
                path: first_conflict.clone(),
                reason: "file path collides with directory prefix of another entry".to_owned(),
            });
        }
        let tree_root = Self::compute_tree_root(&repo_id, &entries);
        Ok(Self {
            schema: ASPEN_VCS_TREE_SCHEMA.to_owned(),
            repo_id,
            tree_root,
            entries,
        })
    }

    /// Deterministically compute the domain-separated BLAKE3 tree root for `(repo_id, entries)`.
    #[must_use]
    pub fn compute_tree_root(repo_id: &str, entries: &BTreeMap<String, AspenTreeEntry>) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(ASPEN_TREE_ROOT_DOMAIN.as_bytes());
        hasher.update(&[0]);
        hasher.update(ASPEN_VCS_TREE_SCHEMA.as_bytes());
        hasher.update(&[0]);
        hasher.update(repo_id.as_bytes());
        hasher.update(&[0]);
        let count_u64 = u64::try_from(entries.len()).unwrap_or(u64::MAX);
        hasher.update(&count_u64.to_le_bytes());
        for (path, entry) in entries {
            let path_len = u64::try_from(path.len()).unwrap_or(u64::MAX);
            hasher.update(&path_len.to_le_bytes());
            hasher.update(path.as_bytes());
            hasher.update(&[0]);
            hasher.update(entry.blake3_digest.as_bytes());
            hasher.update(&entry.byte_len.to_le_bytes());
            hasher.update(&[u8::from(entry.is_executable)]);
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Fail-closed validation of schema, identifiers, paths, digests, and tree root integrity.
    pub fn validate(&self) -> Result<(), AspenVcsError> {
        if self.schema != ASPEN_VCS_TREE_SCHEMA {
            return Err(AspenVcsError::WorkspaceManifestInvalid {
                reason: format!(
                    "expected tree schema `{ASPEN_VCS_TREE_SCHEMA}`, got `{}`",
                    self.schema
                ),
            });
        }
        validate_identifier("repo_id", &self.repo_id)?;
        validate_blake3_hex("tree_root", &self.tree_root)?;
        if self.entries.len() > MAX_ASPEN_TREE_ENTRIES {
            return Err(AspenVcsError::BoundExceeded {
                kind: "tree_entries",
                count: self.entries.len(),
                max: MAX_ASPEN_TREE_ENTRIES,
            });
        }
        let max_blob_u64 = u64::try_from(MAX_ASPEN_BLOB_BYTES).unwrap_or(u64::MAX);
        for (path, entry) in &self.entries {
            validate_relative_path(path)?;
            validate_blake3_hex("blake3_digest", &entry.blake3_digest)?;
            if entry.byte_len > max_blob_u64 {
                return Err(AspenVcsError::BoundExceeded {
                    kind: "blob_bytes",
                    count: usize::try_from(entry.byte_len).unwrap_or(usize::MAX),
                    max: MAX_ASPEN_BLOB_BYTES,
                });
            }
        }
        let prefix_conflicts = detect_path_prefix_conflicts(&self.entries);
        if let Some(first_conflict) = prefix_conflicts.first() {
            return Err(AspenVcsError::InvalidPath {
                path: first_conflict.clone(),
                reason: "file path collides with directory prefix of another entry".to_owned(),
            });
        }
        let expected = Self::compute_tree_root(&self.repo_id, &self.entries);
        if self.tree_root != expected {
            return Err(AspenVcsError::TreeRootMismatch {
                expected,
                actual: self.tree_root.clone(),
            });
        }
        Ok(())
    }
}

/// Shared Jujutsu operation-head lineage record persisted in Aspen CAS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedJjOpHead {
    pub schema: String,
    pub op_id: String,
    pub parent_op_ids: Vec<String>,
    pub repo_id: String,
    pub tree_root: String,
    pub agent_id: String,
    pub workspace_id: String,
    pub created_at_ms: u64,
}

impl SharedJjOpHead {
    /// Fail-closed validation of one Jujutsu operation-head record.
    pub fn validate(&self) -> Result<(), AspenVcsError> {
        if self.schema != ASPEN_VCS_OP_HEAD_SCHEMA {
            return Err(AspenVcsError::WorkspaceManifestInvalid {
                reason: format!(
                    "expected op-head schema `{ASPEN_VCS_OP_HEAD_SCHEMA}`, got `{}`",
                    self.schema
                ),
            });
        }
        validate_op_head_id(&self.op_id)?;
        validate_identifier("repo_id", &self.repo_id)?;
        validate_blake3_hex("tree_root", &self.tree_root)?;
        validate_identifier("agent_id", &self.agent_id)?;
        validate_identifier("workspace_id", &self.workspace_id)?;
        if self.parent_op_ids.len() > MAX_ASPEN_OP_HEADS {
            return Err(AspenVcsError::BoundExceeded {
                kind: "parent_op_ids",
                count: self.parent_op_ids.len(),
                max: MAX_ASPEN_OP_HEADS,
            });
        }
        for parent in &self.parent_op_ids {
            validate_op_head_id(parent)?;
        }
        let expected_id = compute_jj_op_head_id(
            &self.repo_id,
            &self.tree_root,
            &self.parent_op_ids,
            &self.agent_id,
            &self.workspace_id,
            self.created_at_ms,
        );
        if self.op_id != expected_id {
            return Err(AspenVcsError::InvalidOpHeadId {
                value: self.op_id.clone(),
            });
        }
        Ok(())
    }
}

/// Per-workspace CoW overlay manifest persisted at `<workspace>/.aspen-vcs/workspace.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspenWorkspaceManifest {
    pub schema: String,
    pub workspace_id: String,
    pub repo_id: String,
    pub agent_id: String,
    pub base_tree_root: String,
    pub base_op_head: String,
    pub base_entries: BTreeMap<String, AspenTreeEntry>,
}

impl AspenWorkspaceManifest {
    /// Fail-closed validation of a workspace overlay manifest.
    pub fn validate(&self) -> Result<(), AspenVcsError> {
        if self.schema != ASPEN_VCS_WORKSPACE_SCHEMA {
            return Err(AspenVcsError::WorkspaceManifestInvalid {
                reason: format!(
                    "expected workspace schema `{ASPEN_VCS_WORKSPACE_SCHEMA}`, got `{}`",
                    self.schema
                ),
            });
        }
        validate_identifier("workspace_id", &self.workspace_id)?;
        validate_identifier("repo_id", &self.repo_id)?;
        validate_identifier("agent_id", &self.agent_id)?;
        validate_blake3_hex("base_tree_root", &self.base_tree_root)?;
        validate_op_head_id(&self.base_op_head)?;
        if self.base_entries.len() > MAX_ASPEN_TREE_ENTRIES {
            return Err(AspenVcsError::BoundExceeded {
                kind: "base_entries",
                count: self.base_entries.len(),
                max: MAX_ASPEN_TREE_ENTRIES,
            });
        }
        for (path, entry) in &self.base_entries {
            validate_relative_path(path)?;
            validate_blake3_hex("blake3_digest", &entry.blake3_digest)?;
        }
        let expected_root = AspenTreeSnapshot::compute_tree_root(&self.repo_id, &self.base_entries);
        if self.base_tree_root != expected_root {
            return Err(AspenVcsError::TreeRootMismatch {
                expected: expected_root,
                actual: self.base_tree_root.clone(),
            });
        }
        Ok(())
    }
}

/// Handle describing one freshly materialized CoW CAS agent workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AspenWorkspaceHandle {
    pub workspace_id: String,
    pub repo_id: String,
    pub agent_id: String,
    pub workspace_dir: PathBuf,
    pub base_tree_root: String,
    pub base_op_head: String,
    pub materialized_file_count: usize,
}

/// Summary of dirty file overlay changes flushed into Aspen CAS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DirtyOverlaySummary {
    pub added_paths: Vec<String>,
    pub modified_paths: Vec<String>,
    pub deleted_paths: Vec<String>,
    pub blobs_written_to_cas: usize,
    pub total_bytes_written: u64,
}

/// Verifiable receipt returned when flushing an agent workspace overlay into Aspen CAS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenFlushReceipt {
    pub workspace_id: String,
    pub repo_id: String,
    pub agent_id: String,
    pub base_tree_root: String,
    pub new_tree_root: String,
    pub base_op_head: String,
    pub new_op_head: String,
    pub active_op_heads: Vec<String>,
    pub overlay: DirtyOverlaySummary,
}

/// Receipt returned after conflict-free 3-way merging of concurrent shared `jj` `op_heads`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenMergeReceipt {
    pub repo_id: String,
    pub merged_parent_op_heads: Vec<String>,
    pub common_ancestor_op_head: String,
    pub merged_op_head: String,
    pub merged_tree_root: String,
    pub file_count: usize,
}

/// Read-only inspection summary for an Aspen-backed CoW workspace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenWorkspaceSummary {
    pub workspace_id: String,
    pub repo_id: String,
    pub agent_id: String,
    pub base_tree_root: String,
    pub base_op_head: String,
    pub active_op_heads: Vec<String>,
}

/// Fail-closed error taxonomy for Aspen VCS CoW CAS workspaces and `jj` `op_heads`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AspenVcsError {
    InvalidIdentifier {
        field: &'static str,
        reason: String,
    },
    InvalidPath {
        path: String,
        reason: String,
    },
    InvalidDigest {
        field: &'static str,
        value: String,
    },
    InvalidOpHeadId {
        value: String,
    },
    SymlinkRejected {
        path: String,
    },
    BoundExceeded {
        kind: &'static str,
        count: usize,
        max: usize,
    },
    BlobMissing {
        digest: String,
    },
    BlobDigestMismatch {
        expected: String,
        actual: String,
    },
    TreeMissing {
        tree_root: String,
    },
    TreeRootMismatch {
        expected: String,
        actual: String,
    },
    OpHeadMissing {
        op_id: String,
    },
    AmbiguousOpHeads {
        repo_id: String,
        active_heads: Vec<String>,
    },
    WorkspaceManifestInvalid {
        reason: String,
    },
    MergeConflict {
        conflicting_paths: Vec<String>,
    },
    NoCommonAncestor {
        op_heads: Vec<String>,
    },
    Io {
        operation: &'static str,
        detail: String,
    },
    Codec {
        detail: String,
    },
}

impl fmt::Display for AspenVcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier { field, reason } => {
                write!(f, "invalid Aspen VCS `{field}`: {reason}")
            }
            Self::InvalidPath { path, reason } => {
                write!(f, "invalid Aspen VCS relative path `{path}`: {reason}")
            }
            Self::InvalidDigest { field, value } => {
                write!(f, "invalid BLAKE3 hex digest for `{field}`: `{value}`")
            }
            Self::InvalidOpHeadId { value } => {
                write!(f, "invalid Jujutsu op_head id `{value}`")
            }
            Self::SymlinkRejected { path } => {
                write!(
                    f,
                    "symlink rejected by fail-closed Aspen VCS guard: `{path}`"
                )
            }
            Self::BoundExceeded { kind, count, max } => {
                write!(f, "Aspen VCS bound exceeded for `{kind}`: {count} > {max}")
            }
            Self::BlobMissing { digest } => {
                write!(f, "Aspen CAS blob missing for digest `{digest}`")
            }
            Self::BlobDigestMismatch { expected, actual } => {
                write!(
                    f,
                    "Aspen CAS blob digest mismatch: expected `{expected}`, got `{actual}`"
                )
            }
            Self::TreeMissing { tree_root } => {
                write!(f, "Aspen CAS tree snapshot missing for root `{tree_root}`")
            }
            Self::TreeRootMismatch { expected, actual } => {
                write!(
                    f,
                    "Aspen CAS tree root mismatch: expected `{expected}`, got `{actual}`"
                )
            }
            Self::OpHeadMissing { op_id } => {
                write!(f, "shared jj op_head `{op_id}` not found in Aspen CAS")
            }
            Self::AmbiguousOpHeads {
                repo_id,
                active_heads,
            } => write!(
                f,
                "repository `{repo_id}` has {} active jj op_heads; select or merge before spawning",
                active_heads.len()
            ),
            Self::WorkspaceManifestInvalid { reason } => {
                write!(f, "invalid Aspen VCS workspace manifest: {reason}")
            }
            Self::MergeConflict { conflicting_paths } => write!(
                f,
                "concurrent jj op_head merge conflict on paths: {}",
                conflicting_paths.join(", ")
            ),
            Self::NoCommonAncestor { op_heads } => write!(
                f,
                "no common ancestor found for concurrent jj op_heads: {}",
                op_heads.join(", ")
            ),
            Self::Io { operation, detail } => {
                write!(f, "Aspen VCS I/O error during `{operation}`: {detail}")
            }
            Self::Codec { detail } => write!(f, "Aspen VCS serialization error: {detail}"),
        }
    }
}

impl std::error::Error for AspenVcsError {}

/// Content-addressed Aspen VCS workspace backend with shared `jj` `op_heads` tracking.
///
/// Operates completely locally/over CAS with zero SSH or `git-upload-pack` invocations.
#[derive(Clone, Debug)]
pub struct AspenVcsWorkspaceBackend {
    cas_root: PathBuf,
}

impl AspenVcsWorkspaceBackend {
    /// Open or initialize an Aspen VCS CAS root directory (fail-closed against symlinks).
    pub fn open(cas_root: impl Into<PathBuf>) -> Result<Self, AspenVcsError> {
        let cas_root = cas_root.into();
        reject_if_symlink(&cas_root)?;
        ensure_plain_dir(&cas_root.join("blobs"))?;
        ensure_plain_dir(&cas_root.join("trees"))?;
        ensure_plain_dir(&cas_root.join("repos"))?;
        Ok(Self { cas_root })
    }

    /// Root directory of the backing Aspen CAS.
    #[must_use]
    pub fn cas_root(&self) -> &Path {
        &self.cas_root
    }

    /// Shared Jujutsu repository metadata directory for `repo_id` inside Aspen CAS.
    pub fn shared_jj_repo_dir(&self, repo_id: &str) -> Result<PathBuf, AspenVcsError> {
        validate_identifier("repo_id", repo_id)?;
        Ok(self.cas_root.join("repos").join(repo_id))
    }

    /// Seed a repository tree snapshot and initial shared `jj` `op_head` directly from in-memory
    /// files (zero Git/SSH dependency).
    pub fn import_tree_from_files(
        &self,
        repo_id: &str,
        agent_id: &str,
        files: &BTreeMap<String, Vec<u8>>,
        created_at_ms: u64,
    ) -> Result<(AspenTreeSnapshot, SharedJjOpHead), AspenVcsError> {
        validate_identifier("repo_id", repo_id)?;
        validate_identifier("agent_id", agent_id)?;
        if files.len() > MAX_ASPEN_TREE_ENTRIES {
            return Err(AspenVcsError::BoundExceeded {
                kind: "tree_entries",
                count: files.len(),
                max: MAX_ASPEN_TREE_ENTRIES,
            });
        }

        let mut entries = BTreeMap::new();
        for (rel_path, content) in files {
            validate_relative_path(rel_path)?;
            if content.len() > MAX_ASPEN_BLOB_BYTES {
                return Err(AspenVcsError::BoundExceeded {
                    kind: "blob_bytes",
                    count: content.len(),
                    max: MAX_ASPEN_BLOB_BYTES,
                });
            }
            let digest = self.store_blob(content)?;
            let byte_len =
                u64::try_from(content.len()).map_err(|_| AspenVcsError::BoundExceeded {
                    kind: "blob_bytes",
                    count: content.len(),
                    max: MAX_ASPEN_BLOB_BYTES,
                })?;
            entries.insert(
                rel_path.clone(),
                AspenTreeEntry {
                    blake3_digest: digest,
                    byte_len,
                    is_executable: false,
                },
            );
        }

        let snapshot = AspenTreeSnapshot::new(repo_id, entries)?;
        self.store_tree(&snapshot)?;
        let op_head = self.record_op_head(
            repo_id,
            &snapshot.tree_root,
            Vec::new(),
            agent_id,
            "seed",
            created_at_ms,
        )?;
        Ok((snapshot, op_head))
    }

    /// Import a plain directory tree into Aspen CAS without invoking Git or SSH.
    pub fn import_tree_from_directory(
        &self,
        repo_id: &str,
        agent_id: &str,
        source_dir: &Path,
        created_at_ms: u64,
    ) -> Result<(AspenTreeSnapshot, SharedJjOpHead), AspenVcsError> {
        validate_identifier("repo_id", repo_id)?;
        validate_identifier("agent_id", agent_id)?;
        reject_if_symlink(source_dir)?;
        let mut files = BTreeMap::new();
        collect_workspace_files(source_dir, source_dir, &mut files)?;
        self.import_tree_from_files(repo_id, agent_id, &files, created_at_ms)
    }

    /// Read and integrity-verify a blob from Aspen CAS.
    pub fn read_blob(&self, digest: &str) -> Result<Vec<u8>, AspenVcsError> {
        validate_blake3_hex("blake3_digest", digest)?;
        let blob_path = self.blob_path(digest)?;
        reject_if_symlink(&blob_path)?;
        let meta = fs::symlink_metadata(&blob_path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                AspenVcsError::BlobMissing {
                    digest: digest.to_owned(),
                }
            } else {
                AspenVcsError::Io {
                    operation: "stat_blob",
                    detail: err.to_string(),
                }
            }
        })?;
        let max_u64 = u64::try_from(MAX_ASPEN_BLOB_BYTES).unwrap_or(u64::MAX);
        if meta.len() > max_u64 {
            return Err(AspenVcsError::BoundExceeded {
                kind: "blob_bytes",
                count: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                max: MAX_ASPEN_BLOB_BYTES,
            });
        }
        let bytes = fs::read(&blob_path).map_err(|err| AspenVcsError::Io {
            operation: "read_blob",
            detail: err.to_string(),
        })?;
        let actual = blake3::hash(&bytes).to_hex().to_string();
        if actual != digest {
            return Err(AspenVcsError::BlobDigestMismatch {
                expected: digest.to_owned(),
                actual,
            });
        }
        Ok(bytes)
    }

    /// Read and integrity-verify an [`AspenTreeSnapshot`] from Aspen CAS.
    pub fn read_tree(&self, tree_root: &str) -> Result<AspenTreeSnapshot, AspenVcsError> {
        validate_blake3_hex("tree_root", tree_root)?;
        let tree_path = self.tree_path(tree_root)?;
        reject_if_symlink(&tree_path)?;
        let bytes = match read_bounded_file(&tree_path, MAX_ASPEN_JSON_BYTES) {
            Ok(bytes) => bytes,
            Err(AspenVcsError::Io { detail, .. }) if detail.contains("NotFound") => {
                return Err(AspenVcsError::TreeMissing {
                    tree_root: tree_root.to_owned(),
                });
            }
            Err(err) => return Err(err),
        };
        let snapshot: AspenTreeSnapshot =
            serde_json::from_slice(&bytes).map_err(|err| AspenVcsError::Codec {
                detail: err.to_string(),
            })?;
        snapshot.validate()?;
        if snapshot.tree_root != tree_root {
            return Err(AspenVcsError::TreeRootMismatch {
                expected: tree_root.to_owned(),
                actual: snapshot.tree_root,
            });
        }
        Ok(snapshot)
    }

    /// List all currently active shared Jujutsu `op_heads` for `repo_id` (sorted).
    pub fn list_active_op_heads(&self, repo_id: &str) -> Result<Vec<String>, AspenVcsError> {
        let heads_dir = self
            .shared_jj_repo_dir(repo_id)?
            .join("op_heads")
            .join("heads");
        if !heads_dir.exists() {
            return Ok(Vec::new());
        }
        reject_if_symlink(&heads_dir)?;
        let entries = fs::read_dir(&heads_dir).map_err(|err| AspenVcsError::Io {
            operation: "read_op_heads",
            detail: err.to_string(),
        })?;
        let mut heads = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| AspenVcsError::Io {
                operation: "read_op_head_entry",
                detail: err.to_string(),
            })?;
            if heads.len() >= MAX_ASPEN_OP_HEADS {
                return Err(AspenVcsError::BoundExceeded {
                    kind: "active_op_heads",
                    count: heads.len().saturating_add(1),
                    max: MAX_ASPEN_OP_HEADS,
                });
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            validate_op_head_id(&name)?;
            heads.push(name);
        }
        heads.sort();
        Ok(heads)
    }

    /// Read and validate one [`SharedJjOpHead`] lineage record from Aspen CAS.
    pub fn read_op_head(
        &self,
        repo_id: &str,
        op_id: &str,
    ) -> Result<SharedJjOpHead, AspenVcsError> {
        validate_identifier("repo_id", repo_id)?;
        validate_op_head_id(op_id)?;
        let record_path = self
            .shared_jj_repo_dir(repo_id)?
            .join("op_heads")
            .join("records")
            .join(format!("{op_id}.json"));
        reject_if_symlink(&record_path)?;
        let bytes = match read_bounded_file(&record_path, MAX_ASPEN_JSON_BYTES) {
            Ok(bytes) => bytes,
            Err(AspenVcsError::Io { detail, .. }) if detail.contains("NotFound") => {
                return Err(AspenVcsError::OpHeadMissing {
                    op_id: op_id.to_owned(),
                });
            }
            Err(err) => return Err(err),
        };
        let record: SharedJjOpHead =
            serde_json::from_slice(&bytes).map_err(|err| AspenVcsError::Codec {
                detail: err.to_string(),
            })?;
        record.validate()?;
        if record.op_id != op_id || record.repo_id != repo_id {
            return Err(AspenVcsError::InvalidOpHeadId {
                value: op_id.to_owned(),
            });
        }
        Ok(record)
    }

    /// Spawn an isolated Copy-on-Write agent workspace from the selected (or sole active)
    /// shared `jj` `op_head` in Aspen CAS.
    pub fn spawn_cow_workspace(
        &self,
        repo_id: &str,
        workspace_id: &str,
        agent_id: &str,
        target_op_head: Option<&str>,
        workspace_dir: &Path,
    ) -> Result<AspenWorkspaceHandle, AspenVcsError> {
        validate_identifier("repo_id", repo_id)?;
        let op_id = match target_op_head {
            Some(explicit) => {
                validate_op_head_id(explicit)?;
                explicit.to_owned()
            }
            None => {
                let heads = self.list_active_op_heads(repo_id)?;
                match heads.as_slice() {
                    [sole] => sole.clone(),
                    _ => {
                        return Err(AspenVcsError::AmbiguousOpHeads {
                            repo_id: repo_id.to_owned(),
                            active_heads: heads,
                        });
                    }
                }
            }
        };
        let op_record = self.read_op_head(repo_id, &op_id)?;
        self.spawn_cow_workspace_from_tree(
            repo_id,
            workspace_id,
            agent_id,
            &op_record.tree_root,
            &op_record.op_id,
            workspace_dir,
        )
    }

    /// Spawn an isolated Copy-on-Write agent workspace directly from a verifiable BLAKE3
    /// `tree_root` and its associated `base_op_head`.
    pub fn spawn_cow_workspace_from_tree(
        &self,
        repo_id: &str,
        workspace_id: &str,
        agent_id: &str,
        tree_root: &str,
        base_op_head: &str,
        workspace_dir: &Path,
    ) -> Result<AspenWorkspaceHandle, AspenVcsError> {
        validate_identifier("repo_id", repo_id)?;
        validate_identifier("workspace_id", workspace_id)?;
        validate_identifier("agent_id", agent_id)?;
        validate_blake3_hex("tree_root", tree_root)?;
        validate_op_head_id(base_op_head)?;
        reject_if_symlink(workspace_dir)?;

        let snapshot = self.read_tree(tree_root)?;
        if snapshot.repo_id != repo_id {
            return Err(AspenVcsError::WorkspaceManifestInvalid {
                reason: format!(
                    "tree `{tree_root}` belongs to repo `{}`, expected `{repo_id}`",
                    snapshot.repo_id
                ),
            });
        }

        ensure_plain_dir(workspace_dir)?;

        // Materialize every file from verified Aspen CAS blobs using kernel CoW copy (`fs::copy`),
        // validating and creating every intermediate directory component one step at a time.
        let mut materialized_file_count: usize = 0;
        for (rel_path, entry) in &snapshot.entries {
            validate_relative_path(rel_path)?;
            let blob_bytes = self.read_blob(&entry.blake3_digest)?;
            let actual_len = u64::try_from(blob_bytes.len()).unwrap_or(u64::MAX);
            if actual_len != entry.byte_len {
                return Err(AspenVcsError::BlobDigestMismatch {
                    expected: format!("{} ({} bytes)", entry.blake3_digest, entry.byte_len),
                    actual: format!("{} ({actual_len} bytes)", entry.blake3_digest),
                });
            }
            let blob_path = self.blob_path(&entry.blake3_digest)?;
            let rel = Path::new(rel_path);
            if let Some(rel_parent) = rel.parent()
                && !rel_parent.as_os_str().is_empty()
            {
                ensure_plain_dir_under(workspace_dir, rel_parent)?;
            }
            let target_path = workspace_dir.join(rel);
            reject_if_symlink(&target_path)?;
            fs::copy(&blob_path, &target_path).map_err(|err| AspenVcsError::Io {
                operation: "cow_materialize_file",
                detail: err.to_string(),
            })?;
            materialized_file_count = materialized_file_count.saturating_add(1);
        }

        // Link `.jj/repo` to the shared Aspen repo dir so existing `jj` `op_heads` probes
        // (`probe/jujutsu.rs::single_jj_operation_head`) observe the shared lineage seamlessly.
        let shared_repo = self.shared_jj_repo_dir(repo_id)?;
        self.ensure_shared_jj_repo_layout(repo_id)?;
        ensure_plain_dir_under(workspace_dir, Path::new(".jj"))?;
        let jj_dir = workspace_dir.join(".jj");
        let repo_pointer = shared_repo.to_string_lossy().into_owned();
        write_atomic_file(&jj_dir.join("repo"), repo_pointer.as_bytes())?;

        // Persist the CoW overlay manifest inside `<workspace>/.aspen-vcs/workspace.json`.
        let manifest = AspenWorkspaceManifest {
            schema: ASPEN_VCS_WORKSPACE_SCHEMA.to_owned(),
            workspace_id: workspace_id.to_owned(),
            repo_id: repo_id.to_owned(),
            agent_id: agent_id.to_owned(),
            base_tree_root: snapshot.tree_root.clone(),
            base_op_head: base_op_head.to_owned(),
            base_entries: snapshot.entries,
        };
        ensure_plain_dir_under(workspace_dir, Path::new(ASPEN_VCS_METADATA_DIR))?;
        let meta_dir = workspace_dir.join(ASPEN_VCS_METADATA_DIR);
        let manifest_bytes =
            serde_json::to_vec_pretty(&manifest).map_err(|err| AspenVcsError::Codec {
                detail: err.to_string(),
            })?;
        write_atomic_file(&meta_dir.join("workspace.json"), &manifest_bytes)?;

        Ok(AspenWorkspaceHandle {
            workspace_id: workspace_id.to_owned(),
            repo_id: repo_id.to_owned(),
            agent_id: agent_id.to_owned(),
            workspace_dir: workspace_dir.to_path_buf(),
            base_tree_root: manifest.base_tree_root,
            base_op_head: manifest.base_op_head,
            materialized_file_count,
        })
    }

    /// Flush dirty agent workspace overlays directly back into Aspen CAS as a new verifiable
    /// BLAKE3 tree root and advance the shared `jj` `op_heads` lineage (zero SSH/Git).
    pub fn flush_overlay(
        &self,
        workspace_dir: &Path,
        created_at_ms: u64,
    ) -> Result<AspenFlushReceipt, AspenVcsError> {
        reject_if_symlink(workspace_dir)?;
        let meta_dir = workspace_dir.join(ASPEN_VCS_METADATA_DIR);
        reject_if_symlink(&meta_dir)?;
        let jj_dir = workspace_dir.join(".jj");
        reject_if_symlink(&jj_dir)?;
        let manifest_path = meta_dir.join("workspace.json");
        reject_if_symlink(&manifest_path)?;
        let manifest_bytes = read_bounded_file(&manifest_path, MAX_ASPEN_JSON_BYTES)?;
        let manifest: AspenWorkspaceManifest =
            serde_json::from_slice(&manifest_bytes).map_err(|err| AspenVcsError::Codec {
                detail: err.to_string(),
            })?;
        manifest.validate()?;

        let mut current_files = BTreeMap::new();
        collect_workspace_files(workspace_dir, workspace_dir, &mut current_files)?;

        let mut added_paths = Vec::new();
        let mut modified_paths = Vec::new();
        let mut deleted_paths = Vec::new();
        let mut blobs_written_to_cas: usize = 0;
        let mut total_bytes_written: u64 = 0;
        let mut new_entries = BTreeMap::new();

        for (rel_path, content) in &current_files {
            let digest = blake3::hash(content).to_hex().to_string();
            let byte_len =
                u64::try_from(content.len()).map_err(|_| AspenVcsError::BoundExceeded {
                    kind: "blob_bytes",
                    count: content.len(),
                    max: MAX_ASPEN_BLOB_BYTES,
                })?;
            let is_executable = manifest
                .base_entries
                .get(rel_path)
                .is_some_and(|base| base.is_executable);

            match manifest.base_entries.get(rel_path) {
                None => {
                    added_paths.push(rel_path.clone());
                    let stored_digest = self.store_blob(content)?;
                    if stored_digest != digest {
                        return Err(AspenVcsError::BlobDigestMismatch {
                            expected: digest,
                            actual: stored_digest,
                        });
                    }
                    blobs_written_to_cas = blobs_written_to_cas.saturating_add(1);
                    total_bytes_written = total_bytes_written.saturating_add(byte_len);
                }
                Some(base_entry) if base_entry.blake3_digest != digest => {
                    modified_paths.push(rel_path.clone());
                    let stored_digest = self.store_blob(content)?;
                    if stored_digest != digest {
                        return Err(AspenVcsError::BlobDigestMismatch {
                            expected: digest,
                            actual: stored_digest,
                        });
                    }
                    blobs_written_to_cas = blobs_written_to_cas.saturating_add(1);
                    total_bytes_written = total_bytes_written.saturating_add(byte_len);
                }
                Some(_) => {}
            }

            new_entries.insert(
                rel_path.clone(),
                AspenTreeEntry {
                    blake3_digest: digest,
                    byte_len,
                    is_executable,
                },
            );
        }

        for base_path in manifest.base_entries.keys() {
            if !current_files.contains_key(base_path) {
                deleted_paths.push(base_path.clone());
            }
        }

        let new_snapshot = AspenTreeSnapshot::new(&manifest.repo_id, new_entries)?;
        self.store_tree(&new_snapshot)?;

        let new_op = self.record_op_head(
            &manifest.repo_id,
            &new_snapshot.tree_root,
            vec![manifest.base_op_head.clone()],
            &manifest.agent_id,
            &manifest.workspace_id,
            created_at_ms,
        )?;
        let active_op_heads = self.list_active_op_heads(&manifest.repo_id)?;

        // Update the workspace manifest to reflect the newly flushed tree and op_head.
        let updated_manifest = AspenWorkspaceManifest {
            schema: ASPEN_VCS_WORKSPACE_SCHEMA.to_owned(),
            workspace_id: manifest.workspace_id.clone(),
            repo_id: manifest.repo_id.clone(),
            agent_id: manifest.agent_id.clone(),
            base_tree_root: new_snapshot.tree_root.clone(),
            base_op_head: new_op.op_id.clone(),
            base_entries: new_snapshot.entries,
        };
        let updated_bytes =
            serde_json::to_vec_pretty(&updated_manifest).map_err(|err| AspenVcsError::Codec {
                detail: err.to_string(),
            })?;
        reject_if_symlink(&meta_dir)?;
        reject_if_symlink(&manifest_path)?;
        write_atomic_file(&manifest_path, &updated_bytes)?;

        Ok(AspenFlushReceipt {
            workspace_id: manifest.workspace_id,
            repo_id: manifest.repo_id,
            agent_id: manifest.agent_id,
            base_tree_root: manifest.base_tree_root,
            new_tree_root: new_snapshot.tree_root,
            base_op_head: manifest.base_op_head,
            new_op_head: new_op.op_id,
            active_op_heads,
            overlay: DirtyOverlaySummary {
                added_paths,
                modified_paths,
                deleted_paths,
                blobs_written_to_cas,
                total_bytes_written,
            },
        })
    }

    /// Perform a conflict-free 3-way merge of concurrent shared `jj` `op_heads` in `repo_id`.
    ///
    /// Succeeds when concurrent agents touched disjoint paths (or made identical edits) relative
    /// to their common ancestor operation head, replacing the concurrent heads with one merged
    /// operation head. Fails closed with [`AspenVcsError::MergeConflict`] on divergent edits to
    /// the same path.
    pub fn merge_concurrent_op_heads(
        &self,
        repo_id: &str,
        agent_id: &str,
        workspace_id: &str,
        created_at_ms: u64,
    ) -> Result<AspenMergeReceipt, AspenVcsError> {
        validate_identifier("repo_id", repo_id)?;
        validate_identifier("agent_id", agent_id)?;
        validate_identifier("workspace_id", workspace_id)?;

        let active_heads = self.list_active_op_heads(repo_id)?;
        if active_heads.is_empty() {
            return Err(AspenVcsError::AmbiguousOpHeads {
                repo_id: repo_id.to_owned(),
                active_heads,
            });
        }
        if active_heads.len() == 1 {
            let sole = active_heads
                .first()
                .ok_or_else(|| AspenVcsError::AmbiguousOpHeads {
                    repo_id: repo_id.to_owned(),
                    active_heads: Vec::new(),
                })?;
            let record = self.read_op_head(repo_id, sole)?;
            let tree = self.read_tree(&record.tree_root)?;
            return Ok(AspenMergeReceipt {
                repo_id: repo_id.to_owned(),
                merged_parent_op_heads: vec![sole.clone()],
                common_ancestor_op_head: sole.clone(),
                merged_op_head: sole.clone(),
                merged_tree_root: record.tree_root,
                file_count: tree.entries.len(),
            });
        }

        let mut head_records = Vec::with_capacity(active_heads.len());
        let mut head_trees = Vec::with_capacity(active_heads.len());
        for head_id in &active_heads {
            let record = self.read_op_head(repo_id, head_id)?;
            let tree = self.read_tree(&record.tree_root)?;
            head_records.push(record);
            head_trees.push(tree);
        }

        // Find a shared direct parent common ancestor across all active concurrent heads.
        let mut shared_parents: Option<BTreeSet<String>> = None;
        for record in &head_records {
            let parents: BTreeSet<String> = record.parent_op_ids.iter().cloned().collect();
            shared_parents = Some(match shared_parents {
                None => parents,
                Some(acc) => acc.intersection(&parents).cloned().collect(),
            });
        }
        let common_ancestor_id = shared_parents
            .and_then(|set| set.into_iter().next())
            .ok_or_else(|| AspenVcsError::NoCommonAncestor {
                op_heads: active_heads.clone(),
            })?;
        let ancestor_record = self.read_op_head(repo_id, &common_ancestor_id)?;
        let ancestor_tree = self.read_tree(&ancestor_record.tree_root)?;

        // Collect the union of all paths across ancestor and all active concurrent heads.
        let mut all_paths: BTreeSet<String> = ancestor_tree.entries.keys().cloned().collect();
        for tree in &head_trees {
            all_paths.extend(tree.entries.keys().cloned());
        }

        let mut merged_entries = BTreeMap::new();
        let mut conflicting_paths = Vec::new();
        for path in all_paths {
            let base = ancestor_tree.entries.get(&path);
            let mut changed_outcome: Option<Option<&AspenTreeEntry>> = None;
            let mut is_conflict = false;

            for tree in &head_trees {
                let side = tree.entries.get(&path);
                if side == base {
                    continue;
                }
                match changed_outcome {
                    None => changed_outcome = Some(side),
                    Some(prev) if prev == side => {}
                    Some(_) => {
                        is_conflict = true;
                        break;
                    }
                }
            }

            if is_conflict {
                conflicting_paths.push(path);
                continue;
            }

            let chosen = match changed_outcome {
                Some(outcome) => outcome,
                None => base,
            };
            if let Some(entry) = chosen {
                merged_entries.insert(path, entry.clone());
            }
        }

        let prefix_conflicts = detect_path_prefix_conflicts(&merged_entries);
        conflicting_paths.extend(prefix_conflicts);
        conflicting_paths.sort();
        conflicting_paths.dedup();

        if !conflicting_paths.is_empty() {
            return Err(AspenVcsError::MergeConflict { conflicting_paths });
        }

        let merged_snapshot = AspenTreeSnapshot::new(repo_id, merged_entries)?;
        self.store_tree(&merged_snapshot)?;
        let merged_op = self.record_op_head(
            repo_id,
            &merged_snapshot.tree_root,
            active_heads.clone(),
            agent_id,
            workspace_id,
            created_at_ms,
        )?;

        Ok(AspenMergeReceipt {
            repo_id: repo_id.to_owned(),
            merged_parent_op_heads: active_heads,
            common_ancestor_op_head: common_ancestor_id,
            merged_op_head: merged_op.op_id,
            merged_tree_root: merged_snapshot.tree_root,
            file_count: merged_snapshot.entries.len(),
        })
    }

    fn ensure_shared_jj_repo_layout(&self, repo_id: &str) -> Result<(), AspenVcsError> {
        let repo_dir = self.shared_jj_repo_dir(repo_id)?;
        ensure_plain_dir_under(
            &self.cas_root,
            &Path::new("repos")
                .join(repo_id)
                .join("op_heads")
                .join("heads"),
        )?;
        ensure_plain_dir_under(
            &self.cas_root,
            &Path::new("repos")
                .join(repo_id)
                .join("op_heads")
                .join("records"),
        )?;
        ensure_plain_dir_under(
            &self.cas_root,
            &Path::new("repos").join(repo_id).join("store"),
        )?;
        let store_dir = repo_dir.join("store");
        let store_type_path = store_dir.join("type");
        if !store_type_path.exists() {
            write_atomic_file(
                &store_type_path,
                format!("{ASPEN_VCS_STORE_TYPE}\n").as_bytes(),
            )?;
        }
        Ok(())
    }

    fn store_blob(&self, bytes: &[u8]) -> Result<String, AspenVcsError> {
        if bytes.len() > MAX_ASPEN_BLOB_BYTES {
            return Err(AspenVcsError::BoundExceeded {
                kind: "blob_bytes",
                count: bytes.len(),
                max: MAX_ASPEN_BLOB_BYTES,
            });
        }
        let digest = blake3::hash(bytes).to_hex().to_string();
        let path = self.blob_path(&digest)?;
        if path.exists() {
            reject_if_symlink(&path)?;
            return Ok(digest);
        }
        if let Some(parent) = path.parent() {
            ensure_plain_dir(parent)?;
        }
        write_atomic_file(&path, bytes)?;
        Ok(digest)
    }

    fn store_tree(&self, snapshot: &AspenTreeSnapshot) -> Result<(), AspenVcsError> {
        snapshot.validate()?;
        let path = self.tree_path(&snapshot.tree_root)?;
        if path.exists() {
            reject_if_symlink(&path)?;
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            ensure_plain_dir(parent)?;
        }
        let encoded = serde_json::to_vec_pretty(snapshot).map_err(|err| AspenVcsError::Codec {
            detail: err.to_string(),
        })?;
        write_atomic_file(&path, &encoded)?;
        Ok(())
    }

    fn record_op_head(
        &self,
        repo_id: &str,
        tree_root: &str,
        mut parent_op_ids: Vec<String>,
        agent_id: &str,
        workspace_id: &str,
        created_at_ms: u64,
    ) -> Result<SharedJjOpHead, AspenVcsError> {
        self.ensure_shared_jj_repo_layout(repo_id)?;
        parent_op_ids.sort();
        parent_op_ids.dedup();
        for parent in &parent_op_ids {
            validate_op_head_id(parent)?;
        }
        let op_id = compute_jj_op_head_id(
            repo_id,
            tree_root,
            &parent_op_ids,
            agent_id,
            workspace_id,
            created_at_ms,
        );
        let record = SharedJjOpHead {
            schema: ASPEN_VCS_OP_HEAD_SCHEMA.to_owned(),
            op_id: op_id.clone(),
            parent_op_ids: parent_op_ids.clone(),
            repo_id: repo_id.to_owned(),
            tree_root: tree_root.to_owned(),
            agent_id: agent_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            created_at_ms,
        };
        record.validate()?;

        let repo_dir = self.shared_jj_repo_dir(repo_id)?;
        let record_path = repo_dir
            .join("op_heads")
            .join("records")
            .join(format!("{op_id}.json"));
        let record_bytes =
            serde_json::to_vec_pretty(&record).map_err(|err| AspenVcsError::Codec {
                detail: err.to_string(),
            })?;
        write_atomic_file(&record_path, &record_bytes)?;

        // Advance active heads directory: add new op_id, then remove superseded direct parents.
        let heads_dir = repo_dir.join("op_heads").join("heads");
        let new_head_marker = heads_dir.join(&op_id);
        write_atomic_file(&new_head_marker, b"")?;
        for parent in &parent_op_ids {
            if parent != &op_id {
                let parent_marker = heads_dir.join(parent);
                if parent_marker.exists() {
                    let _ = fs::remove_file(&parent_marker);
                }
            }
        }
        Ok(record)
    }

    fn blob_path(&self, digest: &str) -> Result<PathBuf, AspenVcsError> {
        let prefix = digest
            .get(..2)
            .ok_or_else(|| AspenVcsError::InvalidDigest {
                field: "blake3_digest",
                value: digest.to_owned(),
            })?;
        Ok(self.cas_root.join("blobs").join(prefix).join(digest))
    }

    fn tree_path(&self, tree_root: &str) -> Result<PathBuf, AspenVcsError> {
        let prefix = tree_root
            .get(..2)
            .ok_or_else(|| AspenVcsError::InvalidDigest {
                field: "tree_root",
                value: tree_root.to_owned(),
            })?;
        Ok(self
            .cas_root
            .join("trees")
            .join(prefix)
            .join(format!("{tree_root}.json")))
    }
}

/// Returns `true` when `workspace_dir` is an Aspen CAS-backed CoW workspace (allowing Kiln
/// dispatchers to bypass SSH `git-upload-pack` capture completely).
#[must_use]
pub fn is_aspen_backed_workspace(workspace_dir: &Path) -> bool {
    if reject_if_symlink(workspace_dir).is_err() {
        return false;
    }
    let meta_dir = workspace_dir.join(ASPEN_VCS_METADATA_DIR);
    if !fs::symlink_metadata(&meta_dir)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
    {
        return false;
    }
    if reject_if_symlink(&workspace_dir.join(".jj")).is_err() {
        return false;
    }
    let manifest_path = meta_dir.join("workspace.json");
    fs::symlink_metadata(&manifest_path)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_file())
}

/// Read-only inspection of an Aspen CAS-backed workspace and its shared `jj` `op_heads`.
#[must_use]
pub fn inspect_aspen_workspace(workspace_dir: &Path) -> Option<AspenWorkspaceSummary> {
    if reject_if_symlink(workspace_dir).is_err() {
        return None;
    }
    let meta_dir = workspace_dir.join(ASPEN_VCS_METADATA_DIR);
    if !fs::symlink_metadata(&meta_dir)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
    {
        return None;
    }
    if reject_if_symlink(&workspace_dir.join(".jj")).is_err() {
        return None;
    }
    let manifest_path = meta_dir.join("workspace.json");
    if reject_if_symlink(&manifest_path).is_err() {
        return None;
    }
    let bytes = read_bounded_file(&manifest_path, MAX_ASPEN_JSON_BYTES).ok()?;
    let manifest: AspenWorkspaceManifest = serde_json::from_slice(&bytes).ok()?;
    manifest.validate().ok()?;

    let active_op_heads = read_workspace_jj_op_heads(workspace_dir).unwrap_or_default();
    Some(AspenWorkspaceSummary {
        workspace_id: manifest.workspace_id,
        repo_id: manifest.repo_id,
        agent_id: manifest.agent_id,
        base_tree_root: manifest.base_tree_root,
        base_op_head: manifest.base_op_head,
        active_op_heads,
    })
}

fn read_workspace_jj_op_heads(workspace_dir: &Path) -> Option<Vec<String>> {
    if reject_if_symlink(workspace_dir).is_err() {
        return None;
    }
    let dot_jj = workspace_dir.join(".jj");
    if !fs::symlink_metadata(&dot_jj)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
    {
        return None;
    }
    let repo_ptr = dot_jj.join("repo");
    let meta = fs::symlink_metadata(&repo_ptr).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let repo_dir = if meta.is_dir() {
        repo_ptr
    } else if meta.is_file() {
        let bytes = read_bounded_file(&repo_ptr, super::types::MAX_GIT_CONFIG_BYTES).ok()?;
        let text = std::str::from_utf8(&bytes)
            .ok()?
            .trim_end_matches(['\r', '\n']);
        let target = PathBuf::from(text);
        if target.is_absolute() {
            target
        } else {
            dot_jj.join(target)
        }
    } else {
        return None;
    };
    if reject_if_symlink(&repo_dir).is_err() {
        return None;
    }
    let op_heads_dir = repo_dir.join("op_heads");
    if reject_if_symlink(&op_heads_dir).is_err() {
        return None;
    }
    let heads_dir = op_heads_dir.join("heads");
    if reject_if_symlink(&heads_dir).is_err() {
        return None;
    }
    let entries = fs::read_dir(&heads_dir).ok()?;
    let mut heads = Vec::new();
    for entry in entries.take(MAX_ASPEN_OP_HEADS) {
        let entry = entry.ok()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_canonical_op_head_id(&name) {
            heads.push(name);
        }
    }
    heads.sort();
    Some(heads)
}

/// Deterministic 128-char lowercase hex Jujutsu operation ID computed via BLAKE3 XOF.
#[must_use]
pub fn compute_jj_op_head_id(
    repo_id: &str,
    tree_root: &str,
    parent_op_ids: &[String],
    agent_id: &str,
    workspace_id: &str,
    created_at_ms: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(ASPEN_OP_HEAD_DOMAIN.as_bytes());
    hasher.update(&[0]);
    hasher.update(repo_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(tree_root.as_bytes());
    hasher.update(&[0]);
    hasher.update(agent_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(workspace_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(&created_at_ms.to_le_bytes());
    let parent_count = u64::try_from(parent_op_ids.len()).unwrap_or(u64::MAX);
    hasher.update(&parent_count.to_le_bytes());
    for parent in parent_op_ids {
        hasher.update(parent.as_bytes());
        hasher.update(&[0]);
    }
    let mut xof = [0_u8; 64];
    hasher.finalize_xof().fill(&mut xof);
    encode_lower_hex(&xof)
}

fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &byte in bytes {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let Some(&ch) = HEX.get(hi) {
            out.push(char::from(ch));
        }
        if let Some(&ch) = HEX.get(lo) {
            out.push(char::from(ch));
        }
    }
    out
}

/// Validate a bounded safe identifier (`repo_id`, `workspace_id`, `agent_id`).
pub fn validate_identifier(field: &'static str, value: &str) -> Result<(), AspenVcsError> {
    if value.is_empty() || value.len() > MAX_ASPEN_IDENTIFIER_BYTES {
        return Err(AspenVcsError::InvalidIdentifier {
            field,
            reason: format!("length must be in 1..={MAX_ASPEN_IDENTIFIER_BYTES}"),
        });
    }
    let valid_chars = value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if !valid_chars || value == "." || value == ".." || value.contains("..") {
        return Err(AspenVcsError::InvalidIdentifier {
            field,
            reason: "must contain only ASCII alphanumeric, '-', '_', or '.' without '..'"
                .to_owned(),
        });
    }
    Ok(())
}

/// Validate a canonical relative file path inside an Aspen VCS tree (fail-closed against
/// absolute paths, empty segments / `a//b`, `.` / `..` traversal, Windows drive prefixes `C:...`,
/// backslashes, control characters / NUL, and reserved VCS metadata dirs).
pub fn validate_relative_path(path: &str) -> Result<(), AspenVcsError> {
    if path.is_empty() || path.len() > MAX_ASPEN_PATH_BYTES {
        return Err(AspenVcsError::InvalidPath {
            path: path.to_owned(),
            reason: format!("length must be in 1..={MAX_ASPEN_PATH_BYTES}"),
        });
    }
    if path.contains('\\') {
        return Err(AspenVcsError::InvalidPath {
            path: path.to_owned(),
            reason: "backslashes are forbidden in canonical Aspen VCS paths".to_owned(),
        });
    }
    if path.chars().any(|ch| ch.is_control() || ch == '\0') {
        return Err(AspenVcsError::InvalidPath {
            path: path.to_owned(),
            reason: "must not contain control characters or NUL bytes".to_owned(),
        });
    }
    let mut segment_count: usize = 0;
    for (index, segment) in path.split('/').enumerate() {
        if segment.is_empty() {
            return Err(AspenVcsError::InvalidPath {
                path: path.to_owned(),
                reason: "empty path segment (leading/trailing '/' or '//') is forbidden".to_owned(),
            });
        }
        if segment == "." || segment == ".." {
            return Err(AspenVcsError::InvalidPath {
                path: path.to_owned(),
                reason: "'.' and '..' traversal segments are forbidden".to_owned(),
            });
        }
        if segment.contains(':') {
            return Err(AspenVcsError::InvalidPath {
                path: path.to_owned(),
                reason: "':' (drive prefixes / alternate streams) is forbidden in path segments"
                    .to_owned(),
            });
        }
        if index == 0 && matches!(segment, ".git" | ".jj" | ASPEN_VCS_METADATA_DIR) {
            return Err(AspenVcsError::InvalidPath {
                path: path.to_owned(),
                reason: "reserved VCS metadata directory is not allowed in tree entries".to_owned(),
            });
        }
        segment_count = segment_count.saturating_add(1);
    }
    if segment_count == 0 {
        return Err(AspenVcsError::InvalidPath {
            path: path.to_owned(),
            reason: "path must contain at least one normal segment".to_owned(),
        });
    }
    Ok(())
}

/// Detect file-vs-directory prefix collisions (e.g. `"foo"` alongside `"foo/bar.txt"`).
fn detect_path_prefix_conflicts(entries: &BTreeMap<String, AspenTreeEntry>) -> Vec<String> {
    let mut conflicts = BTreeSet::new();
    for path in entries.keys() {
        for (slash_idx, ch) in path.char_indices() {
            if ch == '/'
                && let Some(prefix) = path.get(..slash_idx)
                && entries.contains_key(prefix)
            {
                conflicts.insert(prefix.to_owned());
                conflicts.insert(path.clone());
            }
        }
    }
    conflicts.into_iter().collect()
}

/// Validate a canonical 64-char lowercase BLAKE3 hex digest.
pub fn validate_blake3_hex(field: &'static str, value: &str) -> Result<(), AspenVcsError> {
    if value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(AspenVcsError::InvalidDigest {
            field,
            value: value.to_owned(),
        })
    }
}

/// Validate a canonical 128-char lowercase hex Jujutsu operation head ID.
pub fn validate_op_head_id(value: &str) -> Result<(), AspenVcsError> {
    if is_canonical_op_head_id(value) {
        Ok(())
    } else {
        Err(AspenVcsError::InvalidOpHeadId {
            value: value.to_owned(),
        })
    }
}

#[must_use]
fn is_canonical_op_head_id(value: &str) -> bool {
    value.len() == JJ_OP_HEAD_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn reject_if_symlink(path: &Path) -> Result<(), AspenVcsError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(AspenVcsError::SymlinkRejected {
            path: path.display().to_string(),
        }),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AspenVcsError::Io {
            operation: "symlink_metadata",
            detail: err.to_string(),
        }),
    }
}

fn ensure_plain_dir(dir: &Path) -> Result<(), AspenVcsError> {
    reject_if_symlink(dir)?;
    fs::create_dir_all(dir).map_err(|err| AspenVcsError::Io {
        operation: "create_dir_all",
        detail: err.to_string(),
    })?;
    let meta = fs::symlink_metadata(dir).map_err(|err| AspenVcsError::Io {
        operation: "stat_dir",
        detail: err.to_string(),
    })?;
    if meta.file_type().is_symlink() {
        return Err(AspenVcsError::SymlinkRejected {
            path: dir.display().to_string(),
        });
    }
    if !meta.is_dir() {
        return Err(AspenVcsError::Io {
            operation: "verify_plain_dir",
            detail: format!("`{}` exists and is not a directory", dir.display()),
        });
    }
    Ok(())
}

/// Walk `rel_dir` beneath `base` one path component at a time, rejecting any existing
/// symlink or non-directory component before creating the next segment (never blind `create_dir_all`).
fn ensure_plain_dir_under(base: &Path, rel_dir: &Path) -> Result<(), AspenVcsError> {
    reject_if_symlink(base)?;
    let mut cursor = base.to_path_buf();
    for component in rel_dir.components() {
        let Component::Normal(segment) = component else {
            return Err(AspenVcsError::InvalidPath {
                path: rel_dir.display().to_string(),
                reason: "only normal relative path segments are permitted beneath workspace root"
                    .to_owned(),
            });
        };
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(AspenVcsError::SymlinkRejected {
                        path: cursor.display().to_string(),
                    });
                }
                if !meta.is_dir() {
                    return Err(AspenVcsError::Io {
                        operation: "verify_intermediate_dir",
                        detail: format!("`{}` exists and is not a directory", cursor.display()),
                    });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&cursor).map_err(|create_err| AspenVcsError::Io {
                    operation: "create_intermediate_dir",
                    detail: create_err.to_string(),
                })?;
                reject_if_symlink(&cursor)?;
            }
            Err(err) => {
                return Err(AspenVcsError::Io {
                    operation: "stat_intermediate_dir",
                    detail: err.to_string(),
                });
            }
        }
    }
    Ok(())
}

fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, AspenVcsError> {
    reject_if_symlink(path)?;
    let meta = fs::symlink_metadata(path).map_err(|err| AspenVcsError::Io {
        operation: "stat_file",
        detail: format!("{:?}: {err}", err.kind()),
    })?;
    if meta.len() > max_bytes {
        return Err(AspenVcsError::BoundExceeded {
            kind: "file_bytes",
            count: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }
    fs::read(path).map_err(|err| AspenVcsError::Io {
        operation: "read_file",
        detail: format!("{:?}: {err}", err.kind()),
    })
}

fn write_atomic_file(target: &Path, bytes: &[u8]) -> Result<(), AspenVcsError> {
    reject_if_symlink(target)?;
    let parent = target.parent().ok_or_else(|| AspenVcsError::Io {
        operation: "atomic_parent",
        detail: format!("target `{}` has no parent directory", target.display()),
    })?;
    ensure_plain_dir(parent)?;
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tmp".to_owned());
    let content_tag: String = blake3::hash(bytes).to_hex().chars().take(12).collect();
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{file_name}.{pid}.{content_tag}.tmp"));
    reject_if_symlink(&tmp_path)?;
    let mut file = fs::File::create(&tmp_path).map_err(|err| AspenVcsError::Io {
        operation: "create_tmp",
        detail: err.to_string(),
    })?;
    file.write_all(bytes).map_err(|err| AspenVcsError::Io {
        operation: "write_tmp",
        detail: err.to_string(),
    })?;
    file.sync_all().map_err(|err| AspenVcsError::Io {
        operation: "sync_tmp",
        detail: err.to_string(),
    })?;
    drop(file);
    fs::rename(&tmp_path, target).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        AspenVcsError::Io {
            operation: "rename_atomic",
            detail: err.to_string(),
        }
    })
}

fn collect_workspace_files(
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), AspenVcsError> {
    reject_if_symlink(current)?;
    let read_dir = fs::read_dir(current).map_err(|err| AspenVcsError::Io {
        operation: "read_workspace_dir",
        detail: err.to_string(),
    })?;
    let mut child_paths = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|err| AspenVcsError::Io {
            operation: "read_workspace_entry",
            detail: err.to_string(),
        })?;
        child_paths.push(entry.path());
    }
    child_paths.sort();

    for path in child_paths {
        let rel = path
            .strip_prefix(root)
            .map_err(|err| AspenVcsError::InvalidPath {
                path: path.display().to_string(),
                reason: err.to_string(),
            })?;
        if let Some(Component::Normal(first)) = rel.components().next() {
            let first_str = first.to_string_lossy();
            if matches!(first_str.as_ref(), ".git" | ".jj" | ASPEN_VCS_METADATA_DIR) {
                continue;
            }
        }
        let meta = fs::symlink_metadata(&path).map_err(|err| AspenVcsError::Io {
            operation: "stat_workspace_entry",
            detail: err.to_string(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(AspenVcsError::SymlinkRejected {
                path: path.display().to_string(),
            });
        }
        if meta.is_dir() {
            collect_workspace_files(root, &path, out)?;
        } else if meta.is_file() {
            if out.len() >= MAX_ASPEN_TREE_ENTRIES {
                return Err(AspenVcsError::BoundExceeded {
                    kind: "tree_entries",
                    count: out.len().saturating_add(1),
                    max: MAX_ASPEN_TREE_ENTRIES,
                });
            }
            let rel_str = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            validate_relative_path(&rel_str)?;
            let max_u64 = u64::try_from(MAX_ASPEN_BLOB_BYTES).unwrap_or(u64::MAX);
            let bytes = read_bounded_file(&path, max_u64)?;
            out.insert(rel_str, bytes);
        }
    }
    Ok(())
}
