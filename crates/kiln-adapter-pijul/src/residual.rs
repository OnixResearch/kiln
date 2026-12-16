//! Compact canonical `pijul_residual` commit-derivation emission for hand-edited
//! working-copy patch sets.
//!
//! Instead of storing raw full-file copies for irreducible manual edits, this
//! module lowers a Pijul patch set into a canonically sorted, content-addressed
//! [`PijulResidualDerivation`] compatible with `mantle.vcs.drv.v1`.

use std::collections::BTreeSet;
use std::fmt;

use kiln_provider_api::workspace_branch::PijulRecordedChange;
use kiln_types::{is_valid_lowercase_blake3_hex, push_framed_bytes};
use serde::{Deserialize, Serialize};

use crate::profile::{
    PINNED_FORMAT_COHORT, PINNED_LIBPIJUL_SOURCE_REVISION, PINNED_LIBPIJUL_VERSION,
};

/// Canonical schema identifier for a Pijul residual commit derivation.
pub const PIJUL_RESIDUAL_SCHEMA: &str = "mantle.vcs.pijul-residual.v1";
/// Domain tag for the canonical Pijul residual `recipe_digest`.
pub const PIJUL_RESIDUAL_RECIPE_DOMAIN: &str = "mantle.vcs.pijul-residual.recipe.v1";
/// Domain tag for the pinned `libpijul` tool closure digest.
pub const PIJUL_TOOL_CLOSURE_DOMAIN: &str = "mantle.vcs.pijul-tool-closure.v1";
/// Shared `mantle-vcs` commit derivation domain tag.
pub const COMMIT_DERIVATION_DRV_DOMAIN: &str = "mantle.vcs.drv.v1";
/// Mode tag hashed into `drv_id` for Pijul residual derivations.
pub const PIJUL_RESIDUAL_MODE: &str = "pijul_residual";
/// Maximum number of Pijul patches admitted in a single residual derivation.
pub const MAX_RESIDUAL_PATCHES: usize = 256;
/// Maximum number of touched relative paths admitted in a single residual derivation.
pub const MAX_RESIDUAL_TOUCHED_PATHS: usize = 1024;
/// Maximum byte length of one Pijul patch hash identifier.
pub const MAX_PATCH_HASH_BYTES: usize = 128;
/// Maximum byte length of one relative touched path.
pub const MAX_TOUCHED_PATH_BYTES: usize = 1024;

/// Single compact Pijul patch reference from a hand-edited working copy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PijulResidualPatch {
    pub patch_hash: String,
    pub touched_paths: Vec<String>,
    pub patch_bytes_len: u64,
}

/// Canonical `pijul_residual` commit derivation carrying sorted patch hashes,
/// parent `tree_id`, recipe digest, pinned tool closure digest, and BLAKE3 `drv_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PijulResidualDerivation {
    pub schema_version: String,
    pub mode: String,
    pub parent_tree_id: String,
    pub patch_hashes: Vec<String>,
    pub touched_paths: Vec<String>,
    pub total_patch_bytes: u64,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    pub drv_id: String,
}

/// Fail-closed validation and emission errors for [`PijulResidualDerivation`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PijulResidualError {
    InvalidSchemaVersion { actual: String },
    InvalidMode { actual: String },
    InvalidParentTreeId,
    InvalidToolClosureDigest,
    InvalidDigest { field: String },
    EmptyPatchSet,
    TooManyPatches { count: usize, max: usize },
    TooManyTouchedPaths { count: usize, max: usize },
    InvalidPatchHash { hash: String },
    InvalidTouchedPath { path: String },
    UnsortedOrDuplicatePatches,
    UnsortedOrDuplicateTouchedPaths,
    DigestMismatch { field: &'static str },
    ArithmeticOverflow,
    EncodingFailed,
}

impl fmt::Display for PijulResidualError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { actual } => {
                write!(
                    f,
                    "invalid pijul residual schema_version '{actual}'; expected '{PIJUL_RESIDUAL_SCHEMA}'"
                )
            }
            Self::InvalidMode { actual } => {
                write!(
                    f,
                    "invalid pijul residual mode '{actual}'; expected '{PIJUL_RESIDUAL_MODE}'"
                )
            }
            Self::InvalidParentTreeId => {
                write!(
                    f,
                    "parent_tree_id must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidToolClosureDigest => {
                write!(
                    f,
                    "tool_closure_digest must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::EmptyPatchSet => {
                write!(
                    f,
                    "pijul_residual derivation requires at least one recorded patch hash"
                )
            }
            Self::TooManyPatches { count, max } => {
                write!(f, "pijul_residual patch count {count} exceeds bound {max}")
            }
            Self::TooManyTouchedPaths { count, max } => {
                write!(
                    f,
                    "pijul_residual touched path count {count} exceeds bound {max}"
                )
            }
            Self::InvalidPatchHash { hash } => {
                write!(f, "invalid Pijul patch hash '{hash}'")
            }
            Self::InvalidTouchedPath { path } => {
                write!(f, "invalid relative touched path '{path}'")
            }
            Self::UnsortedOrDuplicatePatches => {
                write!(f, "patch_hashes must be strictly ascending and unique")
            }
            Self::UnsortedOrDuplicateTouchedPaths => {
                write!(f, "touched_paths must be strictly ascending and unique")
            }
            Self::DigestMismatch { field } => {
                write!(f, "recomputed digest does not match '{field}'")
            }
            Self::ArithmeticOverflow => {
                write!(f, "total_patch_bytes overflowed u64")
            }
            Self::EncodingFailed => {
                write!(f, "failed to encode canonical pijul_residual framing")
            }
        }
    }
}

impl std::error::Error for PijulResidualError {}

/// Compute the deterministic BLAKE3 tool-closure digest for the pinned `libpijul` profile.
#[must_use]
pub fn default_pijul_tool_closure_digest() -> String {
    let mut framed = Vec::new();
    let _ = push_framed_bytes(
        &mut framed,
        PIJUL_TOOL_CLOSURE_DOMAIN.as_bytes(),
        "domain",
    );
    let _ = push_framed_bytes(&mut framed, PINNED_LIBPIJUL_VERSION.as_bytes(), "version");
    let _ = push_framed_bytes(
        &mut framed,
        PINNED_LIBPIJUL_SOURCE_REVISION.as_bytes(),
        "revision",
    );
    let _ = push_framed_bytes(&mut framed, PINNED_FORMAT_COHORT.as_bytes(), "cohort");
    blake3::hash(&framed).to_hex().to_string()
}

/// Emit a compact canonical [`PijulResidualDerivation`] from a hand-edited working-copy
/// patch set and its parent BLAKE3 `tree_id`.
///
/// Patch hashes and touched paths are canonically sorted and deduplicated so
/// commutative patch sets produce identical `recipe_digest` and `drv_id` regardless
/// of input ordering.
// r[impl derive.vcs.pijul_residual]
// r[impl derive.vcs.schema]
pub fn emit_pijul_residual_derivation(
    parent_tree_id: &str,
    patches: &[PijulResidualPatch],
    tool_closure_digest: Option<&str>,
) -> Result<PijulResidualDerivation, PijulResidualError> {
    if !is_valid_lowercase_blake3_hex(parent_tree_id) {
        return Err(PijulResidualError::InvalidParentTreeId);
    }
    let resolved_tool_closure = match tool_closure_digest {
        Some(custom) => {
            if !is_valid_lowercase_blake3_hex(custom) {
                return Err(PijulResidualError::InvalidToolClosureDigest);
            }
            custom.to_owned()
        }
        None => default_pijul_tool_closure_digest(),
    };
    if patches.is_empty() {
        return Err(PijulResidualError::EmptyPatchSet);
    }
    if patches.len() > MAX_RESIDUAL_PATCHES {
        return Err(PijulResidualError::TooManyPatches {
            count: patches.len(),
            max: MAX_RESIDUAL_PATCHES,
        });
    }

    let mut patch_hashes_set = BTreeSet::new();
    let mut touched_paths_set = BTreeSet::new();
    let mut total_patch_bytes: u64 = 0;

    for patch in patches {
        validate_patch_hash(&patch.patch_hash)?;
        let inserted = patch_hashes_set.insert(patch.patch_hash.clone());
        if inserted {
            total_patch_bytes = total_patch_bytes
                .checked_add(patch.patch_bytes_len)
                .ok_or(PijulResidualError::ArithmeticOverflow)?;
        }
        for path in &patch.touched_paths {
            validate_touched_path(path)?;
            touched_paths_set.insert(path.clone());
            if touched_paths_set.len() > MAX_RESIDUAL_TOUCHED_PATHS {
                return Err(PijulResidualError::TooManyTouchedPaths {
                    count: touched_paths_set.len(),
                    max: MAX_RESIDUAL_TOUCHED_PATHS,
                });
            }
        }
    }

    let patch_hashes: Vec<String> = patch_hashes_set.into_iter().collect();
    let touched_paths: Vec<String> = touched_paths_set.into_iter().collect();
    let recipe_digest = compute_residual_recipe_digest(&patch_hashes, &touched_paths)?;
    let drv_id = compute_residual_drv_id(parent_tree_id, &recipe_digest, &resolved_tool_closure)?;

    let derivation = PijulResidualDerivation {
        schema_version: PIJUL_RESIDUAL_SCHEMA.to_owned(),
        mode: PIJUL_RESIDUAL_MODE.to_owned(),
        parent_tree_id: parent_tree_id.to_owned(),
        patch_hashes,
        touched_paths,
        total_patch_bytes,
        recipe_digest,
        tool_closure_digest: resolved_tool_closure,
        drv_id,
    };
    derivation.validate()?;
    Ok(derivation)
}

/// Emit a [`PijulResidualDerivation`] directly from recorded [`PijulRecordedChange`] entries.
// r[impl derive.vcs.pijul_residual]
pub fn emit_pijul_residual_from_recorded_changes(
    parent_tree_id: &str,
    changes: &[PijulRecordedChange],
    tool_closure_digest: Option<&str>,
) -> Result<PijulResidualDerivation, PijulResidualError> {
    let mut patches = Vec::with_capacity(changes.len());
    for change in changes {
        let patch_hash = change.change_hash.native_id.as_str().to_owned();
        patches.push(PijulResidualPatch {
            patch_bytes_len: u64::try_from(patch_hash.len())
                .map_err(|_| PijulResidualError::EncodingFailed)?,
            patch_hash,
            touched_paths: change.touched_paths.clone(),
        });
    }
    emit_pijul_residual_derivation(parent_tree_id, &patches, tool_closure_digest)
}

impl PijulResidualDerivation {
    /// Fail-closed validation verifying canonical ordering, bounds, and BLAKE3 digests.
    // r[impl derive.vcs.pijul_residual]
    pub fn validate(&self) -> Result<(), PijulResidualError> {
        if self.schema_version != PIJUL_RESIDUAL_SCHEMA {
            return Err(PijulResidualError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        if self.mode != PIJUL_RESIDUAL_MODE {
            return Err(PijulResidualError::InvalidMode {
                actual: self.mode.clone(),
            });
        }
        if !is_valid_lowercase_blake3_hex(&self.parent_tree_id) {
            return Err(PijulResidualError::InvalidParentTreeId);
        }
        if !is_valid_lowercase_blake3_hex(&self.tool_closure_digest) {
            return Err(PijulResidualError::InvalidToolClosureDigest);
        }
        if !is_valid_lowercase_blake3_hex(&self.recipe_digest) {
            return Err(PijulResidualError::InvalidDigest {
                field: "recipe_digest".to_owned(),
            });
        }
        if !is_valid_lowercase_blake3_hex(&self.drv_id) {
            return Err(PijulResidualError::InvalidDigest {
                field: "drv_id".to_owned(),
            });
        }
        if self.patch_hashes.is_empty() {
            return Err(PijulResidualError::EmptyPatchSet);
        }
        if self.patch_hashes.len() > MAX_RESIDUAL_PATCHES {
            return Err(PijulResidualError::TooManyPatches {
                count: self.patch_hashes.len(),
                max: MAX_RESIDUAL_PATCHES,
            });
        }
        if self.touched_paths.len() > MAX_RESIDUAL_TOUCHED_PATHS {
            return Err(PijulResidualError::TooManyTouchedPaths {
                count: self.touched_paths.len(),
                max: MAX_RESIDUAL_TOUCHED_PATHS,
            });
        }

        let mut prev_patch: Option<&str> = None;
        for hash in &self.patch_hashes {
            validate_patch_hash(hash)?;
            if let Some(last) = prev_patch
                && hash.as_str() <= last
            {
                return Err(PijulResidualError::UnsortedOrDuplicatePatches);
            }
            prev_patch = Some(hash.as_str());
        }

        let mut prev_path: Option<&str> = None;
        for path in &self.touched_paths {
            validate_touched_path(path)?;
            if let Some(last) = prev_path
                && path.as_str() <= last
            {
                return Err(PijulResidualError::UnsortedOrDuplicateTouchedPaths);
            }
            prev_path = Some(path.as_str());
        }

        let expected_recipe =
            compute_residual_recipe_digest(&self.patch_hashes, &self.touched_paths)?;
        if expected_recipe != self.recipe_digest {
            return Err(PijulResidualError::DigestMismatch {
                field: "recipe_digest",
            });
        }
        let expected_drv = compute_residual_drv_id(
            &self.parent_tree_id,
            &self.recipe_digest,
            &self.tool_closure_digest,
        )?;
        if expected_drv != self.drv_id {
            return Err(PijulResidualError::DigestMismatch { field: "drv_id" });
        }
        Ok(())
    }
}

fn validate_patch_hash(hash: &str) -> Result<(), PijulResidualError> {
    if hash.is_empty()
        || hash.len() > MAX_PATCH_HASH_BYTES
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(PijulResidualError::InvalidPatchHash {
            hash: hash.to_owned(),
        });
    }
    Ok(())
}

fn validate_touched_path(path: &str) -> Result<(), PijulResidualError> {
    if path.is_empty()
        || path.len() > MAX_TOUCHED_PATH_BYTES
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.as_bytes().contains(&0)
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(PijulResidualError::InvalidTouchedPath {
            path: path.to_owned(),
        });
    }
    Ok(())
}

fn compute_residual_recipe_digest(
    sorted_patch_hashes: &[String],
    sorted_touched_paths: &[String],
) -> Result<String, PijulResidualError> {
    let patch_count = u32::try_from(sorted_patch_hashes.len())
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    let path_count = u32::try_from(sorted_touched_paths.len())
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    let mut framed = Vec::new();
    push_framed_bytes(
        &mut framed,
        PIJUL_RESIDUAL_RECIPE_DOMAIN.as_bytes(),
        "domain",
    )
    .map_err(|_| PijulResidualError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &patch_count.to_be_bytes(), "patch_count")
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    for hash in sorted_patch_hashes {
        push_framed_bytes(&mut framed, hash.as_bytes(), "patch_hash")
            .map_err(|_| PijulResidualError::EncodingFailed)?;
    }
    push_framed_bytes(&mut framed, &path_count.to_be_bytes(), "path_count")
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    for path in sorted_touched_paths {
        push_framed_bytes(&mut framed, path.as_bytes(), "touched_path")
            .map_err(|_| PijulResidualError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn compute_residual_drv_id(
    parent_tree_id: &str,
    recipe_digest: &str,
    tool_closure_digest: &str,
) -> Result<String, PijulResidualError> {
    let parent_count: u32 = 1;
    let mut framed = Vec::new();
    push_framed_bytes(&mut framed, COMMIT_DERIVATION_DRV_DOMAIN.as_bytes(), "domain")
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    push_framed_bytes(&mut framed, &parent_count.to_be_bytes(), "parent_count")
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    push_framed_bytes(&mut framed, parent_tree_id.as_bytes(), "parent_tree_id")
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    push_framed_bytes(&mut framed, recipe_digest.as_bytes(), "recipe_digest")
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    push_framed_bytes(
        &mut framed,
        tool_closure_digest.as_bytes(),
        "tool_closure_digest",
    )
    .map_err(|_| PijulResidualError::EncodingFailed)?;
    push_framed_bytes(&mut framed, PIJUL_RESIDUAL_MODE.as_bytes(), "mode")
        .map_err(|_| PijulResidualError::EncodingFailed)?;
    Ok(blake3::hash(&framed).to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use kiln_types::ExternalRef;

    use super::*;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    // r[verify derive.vcs.pijul_residual]
    #[test]
    fn emits_canonical_order_independent_pijul_residual_derivation() {
        let patch_a = PijulResidualPatch {
            patch_hash: "AAAA2222333344445555".to_owned(),
            touched_paths: vec!["src/b.rs".to_owned(), "src/a.rs".to_owned()],
            patch_bytes_len: 142,
        };
        let patch_b = PijulResidualPatch {
            patch_hash: "ZZZZ9999888877776666".to_owned(),
            touched_paths: vec!["src/c.rs".to_owned()],
            patch_bytes_len: 88,
        };

        let first = emit_pijul_residual_derivation(
            &hex('1'),
            &[patch_a.clone(), patch_b.clone()],
            None,
        )
        .unwrap_or_else(|_| unreachable!());
        let reversed = emit_pijul_residual_derivation(
            &hex('1'),
            &[patch_b, patch_a],
            None,
        )
        .unwrap_or_else(|_| unreachable!());

        assert_eq!(first, reversed);
        assert_eq!(
            first.patch_hashes,
            vec![
                "AAAA2222333344445555".to_owned(),
                "ZZZZ9999888877776666".to_owned()
            ]
        );
        assert_eq!(
            first.touched_paths,
            vec![
                "src/a.rs".to_owned(),
                "src/b.rs".to_owned(),
                "src/c.rs".to_owned()
            ]
        );
        assert_eq!(first.total_patch_bytes, 230);
        assert!(is_valid_lowercase_blake3_hex(&first.drv_id));
        assert!(first.validate().is_ok());
    }

    // r[verify derive.vcs.pijul_residual]
    #[test]
    fn bridges_recorded_changes_and_changes_drv_id_when_parent_changes() {
        let ext = |kind: &str, id: &str| {
            ExternalRef::new("pijul", kind, id).unwrap_or_else(|_| unreachable!())
        };
        let changes = vec![PijulRecordedChange {
            change_hash: ext("change", "MNPQ234567"),
            channel: ext("channel", "main"),
            state_before: ext("state", "STATE0"),
            state_after: ext("state", "STATE1"),
            touched_paths: vec!["crates/app/src/lib.rs".to_owned()],
            claim_fence: 7,
            branch_id: "branch-1".to_owned(),
        }];

        let drv_parent_1 =
            emit_pijul_residual_from_recorded_changes(&hex('1'), &changes, None)
                .unwrap_or_else(|_| unreachable!());
        let drv_parent_2 =
            emit_pijul_residual_from_recorded_changes(&hex('2'), &changes, None)
                .unwrap_or_else(|_| unreachable!());

        assert_eq!(drv_parent_1.recipe_digest, drv_parent_2.recipe_digest);
        assert_ne!(drv_parent_1.drv_id, drv_parent_2.drv_id);
        assert!(drv_parent_1.validate().is_ok());
    }

    // r[verify derive.vcs.pijul_residual]
    #[test]
    fn rejects_empty_tampered_uppercase_and_unsafe_path_inputs() {
        assert_eq!(
            emit_pijul_residual_derivation(&hex('1'), &[], None),
            Err(PijulResidualError::EmptyPatchSet)
        );
        let patch = PijulResidualPatch {
            patch_hash: "PATCH1".to_owned(),
            touched_paths: vec!["src/lib.rs".to_owned()],
            patch_bytes_len: 32,
        };
        assert_eq!(
            emit_pijul_residual_derivation(&hex('A'), std::slice::from_ref(&patch), None),
            Err(PijulResidualError::InvalidParentTreeId)
        );
        let bad_path_patch = PijulResidualPatch {
            patch_hash: "PATCH1".to_owned(),
            touched_paths: vec!["../escape.rs".to_owned()],
            patch_bytes_len: 32,
        };
        assert!(matches!(
            emit_pijul_residual_derivation(&hex('1'), &[bad_path_patch], None),
            Err(PijulResidualError::InvalidTouchedPath { .. })
        ));

        let mut tampered = emit_pijul_residual_derivation(&hex('1'), &[patch], None)
            .unwrap_or_else(|_| unreachable!());
        tampered.drv_id = hex('f');
        assert_eq!(
            tampered.validate(),
            Err(PijulResidualError::DigestMismatch { field: "drv_id" })
        );
    }
}
