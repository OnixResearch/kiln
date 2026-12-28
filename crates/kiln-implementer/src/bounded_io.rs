//! Bounded in-memory eviction cache, symlink-safe bounded directory traversal,
//! and crash-safe atomic file publication for `kiln-implementer`.
//!
//! Provides zero-unsafe bounded shell primitives aligned with `bounded-cache`,
//! `bounded-tree`, and `durable-file-publication` invariants.
// r[impl kiln.eco.infra.cache_tree]
// r[impl kiln.eco.infra.cache_tree.evict]
// r[impl kiln.eco.infra.cache_tree.traversal]
// r[impl kiln.eco.infra.publication.atomic]

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use bounded_cache::Cache as ShardedCache;
use bounded_cache_core::{
    Capacity, PromotionThreshold, Proportion, RetentionBounds, Watermarks, mix_hash,
};
use bounded_tree_core::{
    Blake3Digest, EntryKind, FileMode, LimitValues, RawObservation, SymlinkPolicy, TreeLimits,
    TreePlan, TreeRequest, plan_tree,
};
use durable_file_publication::core::{
    DurabilityMode, PublicationRequest, ReplacementMode, validate_request,
};

/// Deterministic bounded cache enforcing both entry-count and estimated-byte caps
/// with LRU-on-hit eviction and zero `unsafe_code`.
#[derive(Clone, Debug)]
pub struct BoundedMemoryCache<K, V> {
    max_entries: usize,
    max_estimated_bytes: usize,
    estimated_bytes: usize,
    evictions: u64,
    entries: BTreeMap<K, (V, usize)>,
    order: VecDeque<K>,
}

impl<K: Ord + Clone, V> BoundedMemoryCache<K, V> {
    /// Construct a new bounded cache. Zero caps are clamped to `1`.
    #[must_use]
    pub const fn new(max_entries: usize, max_estimated_bytes: usize) -> Self {
        Self {
            max_entries: if max_entries == 0 { 1 } else { max_entries },
            max_estimated_bytes: if max_estimated_bytes == 0 {
                1
            } else {
                max_estimated_bytes
            },
            estimated_bytes: 0,
            evictions: 0,
            entries: BTreeMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Number of active entries currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache currently holds zero entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Current estimated bytes tracked across all stored entries.
    #[must_use]
    pub const fn estimated_bytes(&self) -> usize {
        self.estimated_bytes
    }

    /// Cumulative deterministic eviction count.
    #[must_use]
    pub const fn evictions(&self) -> u64 {
        self.evictions
    }

    /// Look up `key`, promoting it to most-recently-used on hit.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        if self.entries.contains_key(key) {
            self.order.retain(|existing| existing != key);
            self.order.push_back(key.clone());
        }
        self.entries.get(key).map(|(value, _)| value)
    }

    /// Insert or replace `key` with an entry occupying `item_bytes`.
    ///
    /// Returns `Err` fail-closed if `item_bytes > max_estimated_bytes`.
    /// Otherwise evicts least-recently-used entries deterministically until
    /// both `len() <= max_entries` and `estimated_bytes() <= max_estimated_bytes`.
    ///
    /// # Errors
    /// Returns a diagnostic when a single entry exceeds `max_estimated_bytes`.
    // r[impl kiln.eco.infra.cache_tree.evict]
    pub fn insert(&mut self, key: K, value: V, item_bytes: usize) -> Result<(), String> {
        let weight = item_bytes.max(1);
        if weight > self.max_estimated_bytes {
            return Err(format!(
                "cache entry ({weight} bytes) exceeds max_estimated_bytes ({})",
                self.max_estimated_bytes
            ));
        }
        if let Some((_, previous_bytes)) = self.entries.remove(&key) {
            self.estimated_bytes = self.estimated_bytes.saturating_sub(previous_bytes);
            self.order.retain(|existing| existing != &key);
        }
        while self.entries.len() >= self.max_entries
            || self.estimated_bytes.saturating_add(weight) > self.max_estimated_bytes
        {
            let Some(victim) = self.order.pop_front() else {
                break;
            };
            if let Some((_, victim_bytes)) = self.entries.remove(&victim) {
                self.estimated_bytes = self.estimated_bytes.saturating_sub(victim_bytes);
                self.evictions = self.evictions.saturating_add(1);
            }
        }
        self.entries.insert(key.clone(), (value, weight));
        self.order.push_back(key);
        self.estimated_bytes = self.estimated_bytes.saturating_add(weight);
        Ok(())
    }
}

/// Bounds governing [`walk_bounded_tree`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BoundedTreePolicy {
    pub max_depth: usize,
    pub max_entries: usize,
    pub max_path_bytes: usize,
}

impl Default for BoundedTreePolicy {
    fn default() -> Self {
        Self {
            max_depth: 16,
            max_entries: 4_096,
            max_path_bytes: 1_024,
        }
    }
}

/// Typed fail-closed errors returned by [`walk_bounded_tree`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BoundedTreeError {
    InvalidRoot(String),
    DepthExceeded { depth: usize, limit: usize },
    EntriesExceeded { limit: usize },
    PathTooLong { bytes: usize, limit: usize },
    SymlinkRejected { path: PathBuf },
    Io(String),
}

/// Pure entry validator enforcing path length, entry count, symlink refusal,
/// and canonical containment within `canonical_root`.
///
/// # Errors
/// Returns [`BoundedTreeError`] fail-closed if any bound or symlink policy is breached.
pub fn validate_tree_entry(
    canonical_root: &Path,
    path: &Path,
    is_symlink: bool,
    visited: usize,
    policy: BoundedTreePolicy,
) -> Result<PathBuf, BoundedTreeError> {
    if visited > policy.max_entries {
        return Err(BoundedTreeError::EntriesExceeded {
            limit: policy.max_entries,
        });
    }
    let relative =
        path.strip_prefix(canonical_root)
            .map_err(|_| BoundedTreeError::SymlinkRejected {
                path: path.to_path_buf(),
            })?;
    let path_bytes = relative.as_os_str().as_encoded_bytes().len();
    if path_bytes > policy.max_path_bytes {
        return Err(BoundedTreeError::PathTooLong {
            bytes: path_bytes,
            limit: policy.max_path_bytes,
        });
    }
    if is_symlink {
        return Err(BoundedTreeError::SymlinkRejected {
            path: path.to_path_buf(),
        });
    }
    Ok(relative.to_path_buf())
}

/// Deterministically collect regular files beneath `root`, enforcing `max_depth`,
/// `max_entries`, `max_path_bytes`, canonical containment inside `root`, and
/// rejecting symlinks (preventing escaping symlinks and directory cycles) before
/// any file bytes are read.
///
/// # Errors
/// Returns [`BoundedTreeError`] fail-closed on bound exceedance, symlink encounter,
/// containment breach, or I/O error.
// r[impl kiln.eco.infra.cache_tree.traversal]
pub fn walk_bounded_tree(
    root: &Path,
    policy: BoundedTreePolicy,
) -> Result<Vec<PathBuf>, BoundedTreeError> {
    let canonical_root = fs::canonicalize(root)
        .map_err(|err| BoundedTreeError::InvalidRoot(format!("cannot canonicalize root: {err}")))?;
    if !canonical_root.is_dir() {
        return Err(BoundedTreeError::InvalidRoot(
            "bounded tree root is not a directory".to_owned(),
        ));
    }

    let mut files = Vec::new();
    let mut visited: usize = 0;
    let mut stack: Vec<(PathBuf, usize)> = vec![(canonical_root.clone(), 0)];

    while let Some((dir, depth)) = stack.pop() {
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|err| BoundedTreeError::Io(err.to_string()))?
            .map(|entry| {
                entry
                    .map(|e| e.path())
                    .map_err(|err| BoundedTreeError::Io(err.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort();

        for path in entries {
            visited = visited.saturating_add(1);
            let metadata =
                fs::symlink_metadata(&path).map_err(|err| BoundedTreeError::Io(err.to_string()))?;
            let relative = validate_tree_entry(
                &canonical_root,
                &path,
                metadata.file_type().is_symlink(),
                visited,
                policy,
            )?;
            if metadata.is_dir() {
                let next_depth = depth.saturating_add(1);
                if next_depth > policy.max_depth {
                    return Err(BoundedTreeError::DepthExceeded {
                        depth: next_depth,
                        limit: policy.max_depth,
                    });
                }
                stack.push((path, next_depth));
            } else if metadata.is_file() {
                let canonical =
                    fs::canonicalize(&path).map_err(|err| BoundedTreeError::Io(err.to_string()))?;
                if !canonical.starts_with(&canonical_root) {
                    return Err(BoundedTreeError::SymlinkRejected { path });
                }
                files.push(relative);
            }
        }
    }

    files.sort();
    admit_tree_observations_via_core(&canonical_root, &files, policy)?;
    Ok(files)
}

/// Build a sharded concurrent bounded cache backed directly by `bounded-cache`
/// and `bounded-cache-core`.
///
/// # Errors
/// Returns a diagnostic when `max_entries` is zero or exceeds `u32::MAX`.
// r[impl kiln.eco.infra.cache_tree]
// r[impl kiln.eco.infra.cache_tree.evict]
pub fn build_sharded_bounded_cache<V: Send>(
    max_entries: u32,
) -> Result<ShardedCache<String, V, fn(&String) -> u64>, String> {
    if max_entries == 0 {
        return Err("bounded-cache capacity must be positive".to_owned());
    }
    let cap = Capacity::new(max_entries);
    let high = Proportion::new(90).map_err(|err| format!("{err:?}"))?;
    let low = Proportion::new(75).map_err(|err| format!("{err:?}"))?;
    let watermarks = Watermarks::new(high, low).map_err(|err| format!("{err:?}"))?;
    let bounds = RetentionBounds::new(cap, PromotionThreshold::STRICT_LRU, watermarks);
    let hasher: fn(&String) -> u64 = hash_cache_key;
    ShardedCache::new(bounds, 1, 4, hasher).map_err(|err| format!("{err:?}"))
}

fn hash_cache_key(key: &String) -> u64 {
    let digest = blake3::hash(key.as_bytes());
    let bytes = digest.as_bytes();
    let head = [
        bytes.first().copied().unwrap_or(0),
        bytes.get(1).copied().unwrap_or(0),
        bytes.get(2).copied().unwrap_or(0),
        bytes.get(3).copied().unwrap_or(0),
        bytes.get(4).copied().unwrap_or(0),
        bytes.get(5).copied().unwrap_or(0),
        bytes.get(6).copied().unwrap_or(0),
        bytes.get(7).copied().unwrap_or(0),
    ];
    mix_hash(u64::from_le_bytes(head))
}

/// Admit observed relative file paths through `bounded-tree-core::plan_tree`,
/// rejecting symlinks, escaping segments, duplicates, and bound violations.
///
/// # Errors
/// Returns [`BoundedTreeError`] when `bounded-tree-core` rejects any observation.
// r[impl kiln.eco.infra.cache_tree.traversal]
pub fn admit_tree_observations_via_core(
    canonical_root: &Path,
    relative_files: &[PathBuf],
    policy: BoundedTreePolicy,
) -> Result<TreePlan, BoundedTreeError> {
    let mut dirs_seen = std::collections::BTreeSet::<Vec<Vec<u8>>>::new();
    let mut observations = Vec::new();
    for rel in relative_files {
        let components: Vec<Vec<u8>> = rel
            .components()
            .map(|c| c.as_os_str().as_encoded_bytes().to_vec())
            .collect();
        for prefix_len in 1..components.len() {
            if let Some(prefix) = components.get(..prefix_len) {
                let prefix_vec = prefix.to_vec();
                if dirs_seen.insert(prefix_vec.clone()) {
                    observations.push(RawObservation {
                        path_components: prefix_vec,
                        kind: EntryKind::Directory,
                        mode: FileMode::new(0o755),
                        file_bytes: 0,
                        symlink_target: None,
                        file_content: None,
                    });
                }
            }
        }
        let full_path = canonical_root.join(rel);
        let bytes = fs::read(&full_path).map_err(|err| BoundedTreeError::Io(err.to_string()))?;
        let digest = blake3::hash(&bytes);
        observations.push(RawObservation {
            path_components: components,
            kind: EntryKind::File,
            mode: FileMode::new(0o644),
            file_bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            symlink_target: None,
            file_content: Some(Blake3Digest::from_bytes(*digest.as_bytes())),
        });
    }
    let limits = TreeLimits::new(LimitValues {
        entries: u64::try_from(policy.max_entries.max(1)).unwrap_or(u64::MAX),
        depth: u64::try_from(policy.max_depth.saturating_add(1).max(1)).unwrap_or(u64::MAX),
        path_bytes: u64::try_from(policy.max_path_bytes.max(1)).unwrap_or(u64::MAX),
        file_bytes: 64 * 1024 * 1024,
        total_bytes: 256 * 1024 * 1024,
        symlink_target_bytes: 1_024,
    })
    .map_err(|err| BoundedTreeError::InvalidRoot(format!("invalid tree limits: {err:?}")))?;
    plan_tree(TreeRequest {
        observations,
        limits,
        symlink_policy: SymlinkPolicy::Reject,
    })
    .map_err(|err| BoundedTreeError::Io(format!("bounded-tree-core refused plan: {err:?}")))
}

/// Crash-safe atomic file publication: writes `bytes` to a sibling staging file
/// in `target`'s parent directory, invokes `sync_all()` on the staged file,
/// atomically renames onto `target`, and syncs the parent directory.
///
/// If `bytes.len() > max_bytes` or staging fails, any temporary file is removed
/// and any existing `target` remains byte-for-byte intact.
///
/// # Errors
/// Returns a diagnostic when bounds fail, parent directory is missing, or I/O fails.
// r[impl kiln.eco.infra.publication.atomic]
pub fn publish_file_atomic(target: &Path, bytes: &[u8], max_bytes: usize) -> Result<(), String> {
    if bytes.len() > max_bytes {
        return Err(format!(
            "atomic publication payload ({} bytes) exceeds bound ({max_bytes})",
            bytes.len()
        ));
    }
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "atomic publication target requires a parent directory".to_owned())?;
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "atomic publication target requires a valid UTF-8 file name".to_owned())?;
    let pub_request = PublicationRequest {
        destination_leaf: file_name.to_owned(),
        payload_bytes: bytes.len(),
        maximum_payload_bytes: max_bytes,
        collision_attempt_limit: 8,
        final_mode: 0o600,
        replacement: ReplacementMode::Replace,
        durability: DurabilityMode::DurabilityRequired,
    };
    let issues = validate_request(&pub_request);
    if !issues.is_empty() {
        return Err(format!(
            "durable-file-publication rejected request: {issues:?}"
        ));
    }

    let digest_prefix = &blake3::hash(bytes).to_hex()[..12];
    let staging = parent.join(format!(".{file_name}.staging-{digest_prefix}.tmp"));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&staging)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&staging);
        return Err(format!("atomic staging write failed: {err}"));
    }

    if let Err(err) = fs::rename(&staging, target) {
        let _ = fs::remove_file(&staging);
        return Err(format!("atomic rename failed: {err}"));
    }

    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.infra.cache_tree.evict]
    #[test]
    fn bounded_cache_evicts_deterministically_by_entries_and_bytes() {
        let mut cache = BoundedMemoryCache::new(2, 10);
        assert!(cache.insert("k1".to_owned(), "v1", 4).is_ok());
        assert!(cache.insert("k2".to_owned(), "v2", 4).is_ok());
        // Touch k1 so k2 is least recently used.
        assert_eq!(cache.get(&"k1".to_owned()), Some(&"v1"));
        // Inserting k3 evicts k2.
        assert!(cache.insert("k3".to_owned(), "v3", 4).is_ok());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.evictions(), 1);
        assert_eq!(cache.get(&"k2".to_owned()), None);
        assert_eq!(cache.get(&"k1".to_owned()), Some(&"v1"));

        // Byte bound eviction: inserting 8-byte entry forces eviction of k3 (and leaves room for k4).
        assert!(cache.insert("k4".to_owned(), "v4", 8).is_ok());
        assert!(cache.estimated_bytes() <= 10);
        assert!(cache.evictions() >= 2);

        // Single entry exceeding max_estimated_bytes fails closed without corrupting cache.
        assert!(cache.insert("huge".to_owned(), "vx", 11).is_err());
        assert_eq!(cache.get(&"k4".to_owned()), Some(&"v4"));
    }

    // r[verify kiln.eco.infra.cache_tree.traversal]
    #[test]
    fn bounded_tree_walk_enforces_depth_entries_and_rejects_escaping_symlinks() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e:?}"));
        let root = tmp.path().join("workspace");
        fs::create_dir_all(root.join("a/b")).unwrap_or_else(|e| unreachable!("{e:?}"));
        fs::write(root.join("root.txt"), b"ok").unwrap_or_else(|e| unreachable!("{e:?}"));
        fs::write(root.join("a/b/leaf.txt"), b"leaf").unwrap_or_else(|e| unreachable!("{e:?}"));

        let files = walk_bounded_tree(&root, BoundedTreePolicy::default())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            files,
            vec![PathBuf::from("a/b/leaf.txt"), PathBuf::from("root.txt")]
        );

        // Depth cap fails closed.
        let shallow = BoundedTreePolicy {
            max_depth: 1,
            ..BoundedTreePolicy::default()
        };
        assert!(matches!(
            walk_bounded_tree(&root, shallow),
            Err(BoundedTreeError::DepthExceeded { depth: 2, limit: 1 })
        ));

        // Entry cap fails closed.
        let tiny_entries = BoundedTreePolicy {
            max_entries: 2,
            ..BoundedTreePolicy::default()
        };
        assert_eq!(
            walk_bounded_tree(&root, tiny_entries),
            Err(BoundedTreeError::EntriesExceeded { limit: 2 })
        );

        // Escaping path & symlink flags fail closed before reading bytes.
        let outside = tmp.path().join("outside-secret.txt");
        let canonical_root = fs::canonicalize(&root).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(matches!(
            validate_tree_entry(
                &canonical_root,
                &canonical_root.join("escape-link"),
                true,
                1,
                BoundedTreePolicy::default(),
            ),
            Err(BoundedTreeError::SymlinkRejected { .. })
        ));
        assert!(matches!(
            validate_tree_entry(
                &canonical_root,
                &outside,
                false,
                1,
                BoundedTreePolicy::default(),
            ),
            Err(BoundedTreeError::SymlinkRejected { .. })
        ));
        assert!(matches!(
            validate_tree_entry(
                &canonical_root,
                &canonical_root.join("long-path.txt"),
                false,
                1,
                BoundedTreePolicy {
                    max_path_bytes: 4,
                    ..BoundedTreePolicy::default()
                },
            ),
            Err(BoundedTreeError::PathTooLong { .. })
        ));
    }

    // r[verify kiln.eco.infra.publication.atomic]
    #[test]
    fn atomic_publication_replaces_cleanly_and_leaves_prior_target_intact_on_failure() {
        let tmp = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e:?}"));
        let target = tmp.path().join("artifact.json");

        publish_file_atomic(&target, br#"{"v":1}"#, 64).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            fs::read(&target).unwrap_or_else(|e| unreachable!("{e:?}")),
            br#"{"v":1}"#
        );

        // Oversized staged write fails closed and preserves prior target byte-for-byte.
        assert!(publish_file_atomic(&target, &[b'x'; 65], 64).is_err());
        assert_eq!(
            fs::read(&target).unwrap_or_else(|e| unreachable!("{e:?}")),
            br#"{"v":1}"#
        );

        // Successful atomic overwrite replaces target and leaves zero staging temp files.
        publish_file_atomic(&target, br#"{"v":2}"#, 64).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            fs::read(&target).unwrap_or_else(|e| unreachable!("{e:?}")),
            br#"{"v":2}"#
        );
        let entries: Vec<_> = fs::read_dir(tmp.path())
            .unwrap_or_else(|e| unreachable!("{e:?}"))
            .collect();
        assert_eq!(entries.len(), 1);
    }

    // r[verify kiln.eco.infra.cache_tree]
    // r[verify kiln.eco.infra.cache_tree.evict]
    #[test]
    fn sharded_bounded_cache_evicts_and_rejects_zero_capacity() {
        assert!(build_sharded_bounded_cache::<u64>(0).is_err());
        let cache = build_sharded_bounded_cache::<u64>(4).unwrap_or_else(|e| unreachable!("{e:?}"));
        for i in 0..32u64 {
            let _ = cache.insert(format!("repo-{i}"), i);
        }
        assert!(cache.len() <= 4);
    }
}
