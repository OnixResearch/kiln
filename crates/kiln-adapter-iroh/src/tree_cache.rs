//! Derivation-graph replication and lazy BLAKE3 `tree_id` binary-cache
//! fetch/serve descriptors for Iroh peers ("Forge as Binary Cache").
//!
//! Peers replicate compact commit-derivation graphs first
//! ([`DerivationGraphAnnouncement`]) and lazily fetch or serve materialized
//! source trees by canonical lowercase 64-hex BLAKE3 `tree_id`
//! ([`TreeCacheRequest`], [`TreeCacheResponse`]), validating every digest
//! fail-closed on receipt.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Canonical schema version for Iroh derivation-graph and tree-cache envelopes.
pub const DERIVATION_GRAPH_SCHEMA: &str = "kiln.iroh.derivation-graph.v1";
/// Dedicated ALPN for lazy BLAKE3 `tree_id` binary-cache replication over Iroh.
pub const TREE_CACHE_ALPN: &[u8] = b"kiln.mantle-vcs.tree-cache.v1";
/// Canonical lowercase hex length of a BLAKE3 digest.
pub const BLAKE3_HEX_LEN: usize = 64;
/// Maximum number of derivation nodes carried in one graph announcement.
pub const MAX_ANNOUNCED_DERIVATIONS: usize = 512;
/// Maximum number of parent `tree_id`s per announced derivation node.
pub const MAX_ANNOUNCED_PARENTS: usize = 16;
/// Maximum byte length of a single lazy tree-cache chunk response (4 MiB).
pub const MAX_TREE_CACHE_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Maximum byte length of a publisher peer identifier.
pub const MAX_PEER_ID_BYTES: usize = 128;

const ADMITTED_MODES: &[&str] = &["hermetic_recipe", "pijul_residual", "fod_inference"];

/// Returns `true` iff `value` is a canonical lowercase 64-character hex BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Fail-closed validation errors for Iroh derivation-graph replication and
/// lazy BLAKE3 `tree_id` binary-cache exchanges.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreeCacheError {
    InvalidSchemaVersion {
        actual: String,
    },
    InvalidDigest {
        field: &'static str,
    },
    InvalidPeerId,
    EmptyAnnouncement,
    TooManyDerivations {
        count: usize,
        max: usize,
    },
    TooManyParents {
        count: usize,
        max: usize,
    },
    UnsortedOrDuplicateParents,
    DuplicateDerivationId {
        drv_id: String,
    },
    MissingHeadDerivation {
        head_drv_id: String,
    },
    HeadTreeIdMismatch {
        announced: String,
        node_tree_id: String,
    },
    InvalidMode {
        mode: String,
    },
    UnpinnedFodOutput {
        drv_id: String,
    },
    MismatchedExpectedTreeId {
        drv_id: String,
    },
    InvalidRequestBounds {
        max_bytes: usize,
    },
    InvalidChunkRange {
        offset: u64,
        length: u64,
        total_bytes: u64,
    },
    ChunkTooLarge {
        length: usize,
        max: usize,
    },
    TreeIdMismatch {
        requested: String,
        responded: String,
    },
    OffsetMismatch {
        requested: u64,
        responded: u64,
    },
    NotFoundWithPayload,
    MissingPayloadDigest,
}

impl fmt::Display for TreeCacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { actual } => {
                write!(
                    f,
                    "invalid schema_version '{actual}'; expected '{DERIVATION_GRAPH_SCHEMA}'"
                )
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidPeerId => write!(f, "publisher_peer_id is empty, oversized, or non-ASCII"),
            Self::EmptyAnnouncement => {
                write!(f, "derivation graph announcement must contain at least one node")
            }
            Self::TooManyDerivations { count, max } => {
                write!(f, "announced derivation count {count} exceeds bound {max}")
            }
            Self::TooManyParents { count, max } => {
                write!(f, "parent_tree_ids count {count} exceeds bound {max}")
            }
            Self::UnsortedOrDuplicateParents => {
                write!(f, "parent_tree_ids must be strictly ascending and unique")
            }
            Self::DuplicateDerivationId { drv_id } => {
                write!(f, "duplicate derivation node drv_id '{drv_id}'")
            }
            Self::MissingHeadDerivation { head_drv_id } => {
                write!(f, "head_drv_id '{head_drv_id}' is absent from announced nodes")
            }
            Self::HeadTreeIdMismatch {
                announced,
                node_tree_id,
            } => {
                write!(
                    f,
                    "announced head_tree_id '{announced}' does not match head node tree_id '{node_tree_id}'"
                )
            }
            Self::InvalidMode { mode } => write!(f, "unsupported derivation mode '{mode}'"),
            Self::UnpinnedFodOutput { drv_id } => {
                write!(
                    f,
                    "fod_inference node '{drv_id}' must declare a pinned expected_tree_id"
                )
            }
            Self::MismatchedExpectedTreeId { drv_id } => {
                write!(
                    f,
                    "node '{drv_id}' expected_tree_id does not match its tree_id"
                )
            }
            Self::InvalidRequestBounds { max_bytes } => {
                write!(
                    f,
                    "tree cache request max_bytes {max_bytes} must be in 1..={MAX_TREE_CACHE_CHUNK_BYTES}"
                )
            }
            Self::InvalidChunkRange {
                offset,
                length,
                total_bytes,
            } => {
                write!(
                    f,
                    "chunk range offset={offset} len={length} exceeds total_bytes={total_bytes}"
                )
            }
            Self::ChunkTooLarge { length, max } => {
                write!(f, "tree cache chunk length {length} exceeds bound {max}")
            }
            Self::TreeIdMismatch {
                requested,
                responded,
            } => {
                write!(
                    f,
                    "tree cache response tree_id '{responded}' does not match requested '{requested}'"
                )
            }
            Self::OffsetMismatch {
                requested,
                responded,
            } => {
                write!(
                    f,
                    "tree cache response offset {responded} does not match requested {requested}"
                )
            }
            Self::NotFoundWithPayload => {
                write!(f, "not_found tree cache response must not carry payload or digest")
            }
            Self::MissingPayloadDigest => {
                write!(f, "hit tree cache response must include a canonical payload_blake3")
            }
        }
    }
}

impl std::error::Error for TreeCacheError {}

/// Compact derivation node replicated in a [`DerivationGraphAnnouncement`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationNodeDescriptor {
    pub drv_id: String,
    pub parent_tree_ids: Vec<String>,
    pub tree_id: String,
    pub mode: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tree_id: Option<String>,
}

impl DerivationNodeDescriptor {
    /// Fail-closed digest and mode validation for a single replicated derivation node.
    pub fn validate(&self) -> Result<(), TreeCacheError> {
        validate_digest(&self.drv_id, "node.drv_id")?;
        validate_digest(&self.tree_id, "node.tree_id")?;
        validate_digest(&self.recipe_digest, "node.recipe_digest")?;
        validate_digest(&self.tool_closure_digest, "node.tool_closure_digest")?;

        if !ADMITTED_MODES.contains(&self.mode.as_str()) {
            return Err(TreeCacheError::InvalidMode {
                mode: self.mode.clone(),
            });
        }
        if self.parent_tree_ids.len() > MAX_ANNOUNCED_PARENTS {
            return Err(TreeCacheError::TooManyParents {
                count: self.parent_tree_ids.len(),
                max: MAX_ANNOUNCED_PARENTS,
            });
        }
        let mut prev: Option<&str> = None;
        for parent in &self.parent_tree_ids {
            validate_digest(parent, "node.parent_tree_ids")?;
            if let Some(last) = prev
                && parent.as_str() <= last
            {
                return Err(TreeCacheError::UnsortedOrDuplicateParents);
            }
            prev = Some(parent.as_str());
        }

        if self.mode == "fod_inference" {
            let Some(expected) = &self.expected_tree_id else {
                return Err(TreeCacheError::UnpinnedFodOutput {
                    drv_id: self.drv_id.clone(),
                });
            };
            validate_digest(expected, "node.expected_tree_id")?;
            if expected != &self.tree_id {
                return Err(TreeCacheError::MismatchedExpectedTreeId {
                    drv_id: self.drv_id.clone(),
                });
            }
        } else if let Some(expected) = &self.expected_tree_id {
            validate_digest(expected, "node.expected_tree_id")?;
            if expected != &self.tree_id {
                return Err(TreeCacheError::MismatchedExpectedTreeId {
                    drv_id: self.drv_id.clone(),
                });
            }
        }
        Ok(())
    }
}

/// Compact commit-derivation graph replicated between Iroh peers before any
/// materialized source tree bytes are fetched.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationGraphAnnouncement {
    pub schema_version: String,
    pub publisher_peer_id: String,
    pub head_drv_id: String,
    pub head_tree_id: String,
    pub nodes: Vec<DerivationNodeDescriptor>,
}

impl DerivationGraphAnnouncement {
    /// Fail-closed validation of an incoming derivation-graph announcement.
    // r[impl derive.vcs.iroh_cache]
    pub fn validate(&self) -> Result<(), TreeCacheError> {
        if self.schema_version != DERIVATION_GRAPH_SCHEMA {
            return Err(TreeCacheError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        if self.publisher_peer_id.is_empty()
            || self.publisher_peer_id.len() > MAX_PEER_ID_BYTES
            || !self
                .publisher_peer_id
                .bytes()
                .all(|b| b.is_ascii_graphic())
        {
            return Err(TreeCacheError::InvalidPeerId);
        }
        validate_digest(&self.head_drv_id, "head_drv_id")?;
        validate_digest(&self.head_tree_id, "head_tree_id")?;

        if self.nodes.is_empty() {
            return Err(TreeCacheError::EmptyAnnouncement);
        }
        if self.nodes.len() > MAX_ANNOUNCED_DERIVATIONS {
            return Err(TreeCacheError::TooManyDerivations {
                count: self.nodes.len(),
                max: MAX_ANNOUNCED_DERIVATIONS,
            });
        }

        let mut seen_drvs = BTreeSet::new();
        let mut matched_head_tree: Option<&str> = None;
        for node in &self.nodes {
            node.validate()?;
            if !seen_drvs.insert(node.drv_id.as_str()) {
                return Err(TreeCacheError::DuplicateDerivationId {
                    drv_id: node.drv_id.clone(),
                });
            }
            if node.drv_id == self.head_drv_id {
                matched_head_tree = Some(node.tree_id.as_str());
            }
        }

        let Some(head_node_tree) = matched_head_tree else {
            return Err(TreeCacheError::MissingHeadDerivation {
                head_drv_id: self.head_drv_id.clone(),
            });
        };
        if head_node_tree != self.head_tree_id {
            return Err(TreeCacheError::HeadTreeIdMismatch {
                announced: self.head_tree_id.clone(),
                node_tree_id: head_node_tree.to_owned(),
            });
        }
        Ok(())
    }

    /// Return the sorted, deduplicated list of BLAKE3 `tree_id`s referenced by
    /// this announcement that are absent from the local store and must be
    /// fetched lazily (or rebuilt via Mantle).
    // r[impl derive.vcs.iroh_cache]
    pub fn missing_tree_ids<F>(&self, has_local_tree: F) -> Result<Vec<String>, TreeCacheError>
    where
        F: Fn(&str) -> bool,
    {
        self.validate()?;
        let mut missing = BTreeSet::new();
        for node in &self.nodes {
            if !has_local_tree(&node.tree_id) {
                missing.insert(node.tree_id.clone());
            }
        }
        Ok(missing.into_iter().collect())
    }
}

/// Lazy binary-cache fetch descriptor for a materialized source tree addressed by BLAKE3 `tree_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeCacheRequest {
    pub schema_version: String,
    pub tree_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_drv_id: Option<String>,
    pub offset: u64,
    pub max_bytes: usize,
}

impl TreeCacheRequest {
    /// Construct a validated lazy fetch request for `tree_id`.
    pub fn new(
        tree_id: String,
        expected_drv_id: Option<String>,
        offset: u64,
        max_bytes: usize,
    ) -> Result<Self, TreeCacheError> {
        let request = Self {
            schema_version: DERIVATION_GRAPH_SCHEMA.to_owned(),
            tree_id,
            expected_drv_id,
            offset,
            max_bytes,
        };
        request.validate()?;
        Ok(request)
    }

    /// Fail-closed validation on receipt of a [`TreeCacheRequest`].
    // r[impl derive.vcs.iroh_cache]
    pub fn validate(&self) -> Result<(), TreeCacheError> {
        if self.schema_version != DERIVATION_GRAPH_SCHEMA {
            return Err(TreeCacheError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(&self.tree_id, "request.tree_id")?;
        if let Some(drv_id) = &self.expected_drv_id {
            validate_digest(drv_id, "request.expected_drv_id")?;
        }
        if self.max_bytes == 0 || self.max_bytes > MAX_TREE_CACHE_CHUNK_BYTES {
            return Err(TreeCacheError::InvalidRequestBounds {
                max_bytes: self.max_bytes,
            });
        }
        Ok(())
    }
}

/// Status of a peer binary-cache lookup for a requested BLAKE3 `tree_id`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TreeCacheResponseStatus {
    Hit,
    NotFound,
}

/// Peer binary-cache serve descriptor returning either a bounded chunk of the
/// materialized tree archive or a typed `NotFound` miss.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeCacheResponse {
    pub schema_version: String,
    pub tree_id: String,
    pub status: TreeCacheResponseStatus,
    pub total_bytes: u64,
    pub offset: u64,
    pub payload: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_blake3: Option<String>,
}

impl TreeCacheResponse {
    /// Fail-closed standalone validation on receipt of a [`TreeCacheResponse`].
    // r[impl derive.vcs.iroh_cache]
    pub fn validate(&self) -> Result<(), TreeCacheError> {
        if self.schema_version != DERIVATION_GRAPH_SCHEMA {
            return Err(TreeCacheError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(&self.tree_id, "response.tree_id")?;
        if self.payload.len() > MAX_TREE_CACHE_CHUNK_BYTES {
            return Err(TreeCacheError::ChunkTooLarge {
                length: self.payload.len(),
                max: MAX_TREE_CACHE_CHUNK_BYTES,
            });
        }
        match self.status {
            TreeCacheResponseStatus::Hit => {
                let Some(payload_digest) = &self.payload_blake3 else {
                    return Err(TreeCacheError::MissingPayloadDigest);
                };
                validate_digest(payload_digest, "response.payload_blake3")?;
                let payload_len = u64::try_from(self.payload.len()).map_err(|_| {
                    TreeCacheError::ChunkTooLarge {
                        length: self.payload.len(),
                        max: MAX_TREE_CACHE_CHUNK_BYTES,
                    }
                })?;
                let end = self.offset.checked_add(payload_len).ok_or(
                    TreeCacheError::InvalidChunkRange {
                        offset: self.offset,
                        length: payload_len,
                        total_bytes: self.total_bytes,
                    },
                )?;
                if end > self.total_bytes {
                    return Err(TreeCacheError::InvalidChunkRange {
                        offset: self.offset,
                        length: payload_len,
                        total_bytes: self.total_bytes,
                    });
                }
            }
            TreeCacheResponseStatus::NotFound => {
                if !self.payload.is_empty()
                    || self.payload_blake3.is_some()
                    || self.total_bytes != 0
                {
                    return Err(TreeCacheError::NotFoundWithPayload);
                }
            }
        }
        Ok(())
    }

    /// Fail-closed receipt validation matching this response to its originating [`TreeCacheRequest`].
    // r[impl derive.vcs.iroh_cache]
    pub fn validate_against_request(
        &self,
        request: &TreeCacheRequest,
    ) -> Result<(), TreeCacheError> {
        request.validate()?;
        self.validate()?;
        if self.tree_id != request.tree_id {
            return Err(TreeCacheError::TreeIdMismatch {
                requested: request.tree_id.clone(),
                responded: self.tree_id.clone(),
            });
        }
        if self.offset != request.offset {
            return Err(TreeCacheError::OffsetMismatch {
                requested: request.offset,
                responded: self.offset,
            });
        }
        if self.payload.len() > request.max_bytes {
            return Err(TreeCacheError::ChunkTooLarge {
                length: self.payload.len(),
                max: request.max_bytes,
            });
        }
        Ok(())
    }
}

/// Pure in-memory BLAKE3 `tree_id` cache server implementing lazy chunked serving
/// with fail-closed request/response validation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InMemoryTreeCacheServer {
    trees: BTreeMap<String, (Vec<u8>, String)>,
}

impl InMemoryTreeCacheServer {
    /// Create an empty tree-cache server.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a materialized tree archive under its canonical BLAKE3 `tree_id` and `payload_blake3`.
    pub fn insert_tree(
        &mut self,
        tree_id: String,
        payload: Vec<u8>,
        payload_blake3: String,
    ) -> Result<(), TreeCacheError> {
        validate_digest(&tree_id, "tree_id")?;
        validate_digest(&payload_blake3, "payload_blake3")?;
        self.trees.insert(tree_id, (payload, payload_blake3));
        Ok(())
    }

    /// Serve a validated [`TreeCacheRequest`] lazily by `tree_id`.
    // r[impl derive.vcs.iroh_cache]
    pub fn serve(&self, request: &TreeCacheRequest) -> Result<TreeCacheResponse, TreeCacheError> {
        request.validate()?;
        let Some((bytes, payload_blake3)) = self.trees.get(&request.tree_id) else {
            let miss = TreeCacheResponse {
                schema_version: DERIVATION_GRAPH_SCHEMA.to_owned(),
                tree_id: request.tree_id.clone(),
                status: TreeCacheResponseStatus::NotFound,
                total_bytes: 0,
                offset: request.offset,
                payload: Vec::new(),
                payload_blake3: None,
            };
            miss.validate_against_request(request)?;
            return Ok(miss);
        };

        let total_bytes = u64::try_from(bytes.len()).map_err(|_| TreeCacheError::ChunkTooLarge {
            length: bytes.len(),
            max: MAX_TREE_CACHE_CHUNK_BYTES,
        })?;
        let start = usize::try_from(request.offset).map_err(|_| {
            TreeCacheError::InvalidChunkRange {
                offset: request.offset,
                length: 0,
                total_bytes,
            }
        })?;
        if start > bytes.len() {
            return Err(TreeCacheError::InvalidChunkRange {
                offset: request.offset,
                length: 0,
                total_bytes,
            });
        }
        let end = start.saturating_add(request.max_bytes).min(bytes.len());
        let chunk = bytes
            .get(start..end)
            .ok_or(TreeCacheError::InvalidChunkRange {
                offset: request.offset,
                length: 0,
                total_bytes,
            })?
            .to_vec();

        let response = TreeCacheResponse {
            schema_version: DERIVATION_GRAPH_SCHEMA.to_owned(),
            tree_id: request.tree_id.clone(),
            status: TreeCacheResponseStatus::Hit,
            total_bytes,
            offset: request.offset,
            payload: chunk,
            payload_blake3: Some(payload_blake3.clone()),
        };
        response.validate_against_request(request)?;
        Ok(response)
    }
}

fn validate_digest(value: &str, field: &'static str) -> Result<(), TreeCacheError> {
    if !is_canonical_blake3_hex(value) {
        return Err(TreeCacheError::InvalidDigest { field });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn sample_announcement() -> DerivationGraphAnnouncement {
        DerivationGraphAnnouncement {
            schema_version: DERIVATION_GRAPH_SCHEMA.to_owned(),
            publisher_peer_id: "peer-aspen1".to_owned(),
            head_drv_id: hex('2'),
            head_tree_id: hex('4'),
            nodes: vec![
                DerivationNodeDescriptor {
                    drv_id: hex('1'),
                    parent_tree_ids: vec![hex('0')],
                    tree_id: hex('3'),
                    mode: "hermetic_recipe".to_owned(),
                    recipe_digest: hex('a'),
                    tool_closure_digest: hex('b'),
                    expected_tree_id: None,
                },
                DerivationNodeDescriptor {
                    drv_id: hex('2'),
                    parent_tree_ids: vec![hex('3')],
                    tree_id: hex('4'),
                    mode: "fod_inference".to_owned(),
                    recipe_digest: hex('c'),
                    tool_closure_digest: hex('b'),
                    expected_tree_id: Some(hex('4')),
                },
            ],
        }
    }

    // r[verify derive.vcs.iroh_cache]
    #[test]
    fn replicates_derivation_graph_and_lazily_fetches_missing_trees() {
        let announcement = sample_announcement();
        assert!(announcement.validate().is_ok());

        // Local peer already has tree '3' but is missing tree '4'.
        let known_tree = hex('3');
        let missing = announcement
            .missing_tree_ids(|tree| tree == known_tree)
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(missing, vec![hex('4')]);

        let mut server = InMemoryTreeCacheServer::new();
        assert!(server
            .insert_tree(hex('4'), b"canonical-tree-archive-bytes".to_vec(), hex('d'))
            .is_ok());

        let req = TreeCacheRequest::new(hex('4'), Some(hex('2')), 0, 1024)
            .unwrap_or_else(|_| unreachable!());
        let resp = server.serve(&req).unwrap_or_else(|_| unreachable!());
        assert_eq!(resp.status, TreeCacheResponseStatus::Hit);
        assert_eq!(resp.payload, b"canonical-tree-archive-bytes");
        assert!(resp.validate_against_request(&req).is_ok());

        // Missing tree returns clean NotFound.
        let miss_req = TreeCacheRequest::new(hex('9'), None, 0, 1024)
            .unwrap_or_else(|_| unreachable!());
        let miss_resp = server.serve(&miss_req).unwrap_or_else(|_| unreachable!());
        assert_eq!(miss_resp.status, TreeCacheResponseStatus::NotFound);
        assert!(miss_resp.payload.is_empty());
        assert!(miss_resp.validate_against_request(&miss_req).is_ok());
    }

    // r[verify derive.vcs.iroh_cache]
    #[test]
    fn rejects_non_canonical_uppercase_and_tampered_digests_fail_closed() {
        // Uppercase hex in announcement head_tree_id fails closed.
        let mut bad_upper = sample_announcement();
        bad_upper.head_tree_id = hex('A');
        assert_eq!(
            bad_upper.validate(),
            Err(TreeCacheError::InvalidDigest {
                field: "head_tree_id"
            })
        );

        // Short / non-hex digest in request fails closed.
        assert_eq!(
            TreeCacheRequest::new("deadbeef".to_owned(), None, 0, 1024),
            Err(TreeCacheError::InvalidDigest {
                field: "request.tree_id"
            })
        );

        // Head tree mismatch fails closed.
        let mut head_mismatch = sample_announcement();
        head_mismatch.head_tree_id = hex('9');
        assert!(matches!(
            head_mismatch.validate(),
            Err(TreeCacheError::HeadTreeIdMismatch { .. })
        ));

        // Unpinned FOD node in announcement fails closed.
        let mut unpinned_fod = sample_announcement();
        if let Some(node) = unpinned_fod.nodes.get_mut(1) {
            node.expected_tree_id = None;
        }
        assert!(matches!(
            unpinned_fod.validate(),
            Err(TreeCacheError::UnpinnedFodOutput { .. })
        ));

        // Response with wrong tree_id or NotFound payload fails closed.
        let req = TreeCacheRequest::new(hex('4'), None, 0, 1024)
            .unwrap_or_else(|_| unreachable!());
        let forged_resp = TreeCacheResponse {
            schema_version: DERIVATION_GRAPH_SCHEMA.to_owned(),
            tree_id: hex('5'),
            status: TreeCacheResponseStatus::Hit,
            total_bytes: 3,
            offset: 0,
            payload: b"abc".to_vec(),
            payload_blake3: Some(hex('d')),
        };
        assert!(matches!(
            forged_resp.validate_against_request(&req),
            Err(TreeCacheError::TreeIdMismatch { .. })
        ));

        let bad_not_found = TreeCacheResponse {
            schema_version: DERIVATION_GRAPH_SCHEMA.to_owned(),
            tree_id: hex('4'),
            status: TreeCacheResponseStatus::NotFound,
            total_bytes: 0,
            offset: 0,
            payload: b"leak".to_vec(),
            payload_blake3: None,
        };
        assert_eq!(
            bad_not_found.validate_against_request(&req),
            Err(TreeCacheError::NotFoundWithPayload)
        );
    }
}
