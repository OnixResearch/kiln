//! Pure `no_std + alloc` generation-ordered terminal attribute GC-root retention.
//!
//! Tracks independent `LastGreen` and `LastFailed` retention pointers per
//! `(repository, ref_scope, attr_path, system, build_profile)` ordered strictly
//! by admitted [`RunGeneration`]. Implements the crash-safe
//! `InstallPending -> Verified -> Committed -> ReleasedSuperseded` root-swap
//! protocol and restart reconciliation planner so `nix-collect-garbage` never
//! observes a dangling pointer or loses inspectable build/failure artifacts.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::types::{ContentId, CoreResult, Diagnostic, encode_framed_parts};

use super::{non_empty_trimmed_text, valid_repository};

/// Maximum UTF-8 byte length for any field of [`RetentionKey`].
pub const MAX_RETENTION_KEY_FIELD_BYTES: usize = 256;
/// Maximum number of Nix store paths pinned under one retention slot.
pub const MAX_RETAINED_PATHS_PER_SLOT: usize = 64;
/// Maximum UTF-8 byte length for a Nix store path pinned as a GC root.
pub const MAX_STORE_PATH_BYTES: usize = 512;
/// Maximum UTF-8 byte length for an external log or diagnostics reference.
pub const MAX_DIAGNOSTICS_REF_BYTES: usize = 512;
/// Maximum distinct `(repository, ref_scope, attr_path, system, build_profile)`
/// retention entries tracked in one [`RetentionRegistry`].
pub const MAX_RETENTION_ENTRIES: usize = 4_096;
/// Prefix required for all Nix store object paths pinned by GC roots.
pub const NIX_STORE_PREFIX: &str = "/nix/store/";
/// Canonical symlink name prefix for Kiln-managed terminal attribute GC roots.
pub const KILN_ROOT_LINK_PREFIX: &str = "kiln-attr-root-";

const RETENTION_KEY_DOMAIN: &[u8] = b"kiln.ci.retention-key.v1";

fn reject(code: &str, field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(code, field, message)
}

fn validate_bounded_trimmed_field(
    value: &str,
    max_bytes: usize,
    code: &str,
    field: &str,
    message: &str,
) -> CoreResult<()> {
    if !non_empty_trimmed_text(value) || value.len() > max_bytes {
        return Err(reject(code, field, message));
    }
    Ok(())
}

fn validate_key_field(value: &str, field: &str) -> CoreResult<()> {
    validate_bounded_trimmed_field(
        value,
        MAX_RETENTION_KEY_FIELD_BYTES,
        "retention_key_invalid_field",
        field,
        "retention key field must be non-empty, trimmed, control-free, and within MAX_RETENTION_KEY_FIELD_BYTES",
    )
}

fn validate_store_path(path: &str, field: &str) -> CoreResult<()> {
    if !non_empty_trimmed_text(path)
        || path.len() > MAX_STORE_PATH_BYTES
        || !path.starts_with(NIX_STORE_PREFIX)
        || path.contains('\\')
        || path.contains("..")
    {
        return Err(reject(
            "retention_invalid_store_path",
            field,
            "store path must be a valid bounded /nix/store/... path without traversal",
        ));
    }
    let remainder = path.strip_prefix(NIX_STORE_PREFIX).unwrap_or_default();
    if remainder.is_empty() || remainder.starts_with('/') {
        return Err(reject(
            "retention_invalid_store_path",
            field,
            "store path must name a store entry directly under /nix/store/",
        ));
    }
    Ok(())
}

fn validate_drv_path(path: &str, field: &str) -> CoreResult<()> {
    validate_store_path(path, field)?;
    if !path.ends_with(".drv") {
        return Err(reject(
            "retention_invalid_drv_path",
            field,
            "derivation store path must end with .drv",
        ));
    }
    Ok(())
}

fn validate_diagnostics_ref(reference: &str, field: &str) -> CoreResult<()> {
    validate_bounded_trimmed_field(
        reference,
        MAX_DIAGNOSTICS_REF_BYTES,
        "retention_invalid_diagnostics_ref",
        field,
        "diagnostics/log reference must be non-empty, trimmed, and within MAX_DIAGNOSTICS_REF_BYTES",
    )
}

/// Monotonic admitted run generation used for strict CAS pointer ordering.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash, Serialize, Deserialize)]
pub struct RunGeneration(pub u64);

impl RunGeneration {
    /// Construct a new [`RunGeneration`].
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Return the underlying monotonic generation number.
    #[must_use]
    pub const fn value(self) -> u64 {
        self.0
    }

    /// Returns `true` iff `self` is strictly newer than `other`.
    #[must_use]
    pub const fn is_newer_than(self, other: Self) -> bool {
        self.0 > other.0
    }
}

/// Composite retention identity per `(repository, ref_scope, attr_path, system, build_profile)`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct RetentionKey {
    pub repository: String,
    pub ref_scope: String,
    pub attr_path: String,
    pub system: String,
    pub build_profile: String,
}

impl RetentionKey {
    /// Validate all fields of this retention key.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if `repository` is invalid or any field is empty,
    /// contains control characters/surrounding whitespace, or exceeds bounds.
    pub fn validate(&self) -> CoreResult<()> {
        if !valid_repository(&self.repository) {
            return Err(reject(
                "retention_key_repository",
                "repository",
                "repository must be a valid owner/repo identifier",
            ));
        }
        validate_key_field(&self.ref_scope, "ref_scope")?;
        validate_key_field(&self.attr_path, "attr_path")?;
        validate_key_field(&self.system, "system")?;
        validate_key_field(&self.build_profile, "build_profile")?;
        Ok(())
    }

    /// Compute the deterministic BLAKE3 content identity for this retention key.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if the key fails validation or framing bounds.
    pub fn canonical_id(&self) -> CoreResult<ContentId> {
        self.validate()?;
        let encoded = encode_framed_parts(
            RETENTION_KEY_DOMAIN,
            &[
                self.repository.as_bytes(),
                self.ref_scope.as_bytes(),
                self.attr_path.as_bytes(),
                self.system.as_bytes(),
                self.build_profile.as_bytes(),
            ],
        )?;
        ContentId::from_blake3_hex(blake3::hash(&encoded).to_hex().to_string())
    }
}

/// Independent terminal retention slots tracked per [`RetentionKey`].
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetentionSlot {
    LastGreen,
    LastFailed,
}

impl RetentionSlot {
    /// Stable ASCII slug for GC root symlink names.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::LastGreen => "last-green",
            Self::LastFailed => "last-failed",
        }
    }
}

/// Explicit artifact classification retained for a terminal attribute evaluation/build.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RetainedArtifactSet {
    /// Realized store output paths (plus optional `.drv` and external log reference).
    RealizedOutputs {
        drv_path: Option<String>,
        output_paths: Vec<String>,
        log_ref: Option<String>,
    },
    /// Failed realization with no realized output path: retains the `.drv`,
    /// available input paths, realized sibling outputs, and external log reference.
    FailedRealization {
        drv_path: String,
        input_paths: Vec<String>,
        realized_siblings: Vec<String>,
        log_ref: Option<String>,
    },
    /// Evaluation failure before derivation realization: retains optional source
    /// store path and external diagnostics reference.
    EvalFailure {
        source_path: Option<String>,
        diagnostics_ref: String,
    },
}

impl RetainedArtifactSet {
    /// Validate all store paths, references, and collection bounds.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if any path is malformed, empty, or exceeds bounds.
    pub fn validate(&self) -> CoreResult<()> {
        match self {
            Self::RealizedOutputs {
                drv_path,
                output_paths,
                log_ref,
            } => {
                if output_paths.is_empty() {
                    return Err(reject(
                        "retention_empty_outputs",
                        "output_paths",
                        "RealizedOutputs must include at least one output store path",
                    ));
                }
                let total = output_paths
                    .len()
                    .saturating_add(usize::from(drv_path.is_some()));
                if total > MAX_RETAINED_PATHS_PER_SLOT {
                    return Err(reject(
                        "retention_paths_bound",
                        "output_paths",
                        "retained store paths exceed MAX_RETAINED_PATHS_PER_SLOT",
                    ));
                }
                if let Some(drv) = drv_path {
                    validate_drv_path(drv, "drv_path")?;
                }
                for path in output_paths {
                    validate_store_path(path, "output_paths")?;
                }
                if let Some(log) = log_ref {
                    validate_diagnostics_ref(log, "log_ref")?;
                }
                Ok(())
            }
            Self::FailedRealization {
                drv_path,
                input_paths,
                realized_siblings,
                log_ref,
            } => {
                validate_drv_path(drv_path, "drv_path")?;
                let total = 1usize
                    .saturating_add(input_paths.len())
                    .saturating_add(realized_siblings.len());
                if total > MAX_RETAINED_PATHS_PER_SLOT {
                    return Err(reject(
                        "retention_paths_bound",
                        "failed_realization",
                        "retained failure store paths exceed MAX_RETAINED_PATHS_PER_SLOT",
                    ));
                }
                for path in input_paths {
                    validate_store_path(path, "input_paths")?;
                }
                for path in realized_siblings {
                    validate_store_path(path, "realized_siblings")?;
                }
                if let Some(log) = log_ref {
                    validate_diagnostics_ref(log, "log_ref")?;
                }
                Ok(())
            }
            Self::EvalFailure {
                source_path,
                diagnostics_ref,
            } => {
                if let Some(src) = source_path {
                    validate_store_path(src, "source_path")?;
                }
                validate_diagnostics_ref(diagnostics_ref, "diagnostics_ref")?;
                Ok(())
            }
        }
    }

    /// Return the deterministic, deduplicated list of Nix store paths to pin as GC roots.
    #[must_use]
    pub fn store_paths(&self) -> Vec<String> {
        let mut unique = BTreeSet::new();
        match self {
            Self::RealizedOutputs {
                drv_path,
                output_paths,
                ..
            } => {
                if let Some(drv) = drv_path {
                    unique.insert(drv.clone());
                }
                for path in output_paths {
                    unique.insert(path.clone());
                }
            }
            Self::FailedRealization {
                drv_path,
                input_paths,
                realized_siblings,
                ..
            } => {
                unique.insert(drv_path.clone());
                for path in input_paths {
                    unique.insert(path.clone());
                }
                for path in realized_siblings {
                    unique.insert(path.clone());
                }
            }
            Self::EvalFailure { source_path, .. } => {
                if let Some(src) = source_path {
                    unique.insert(src.clone());
                }
            }
        }
        unique.into_iter().collect()
    }
}

/// One store-local GC root symlink mapping `link_name -> target_store_path`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct RootLinkEntry {
    pub link_name: String,
    pub target_store_path: String,
}

/// Committed pointer value for one `(RetentionKey, RetentionSlot)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RetentionPointer {
    pub generation: RunGeneration,
    pub artifacts: RetainedArtifactSet,
    pub links: Vec<RootLinkEntry>,
}

/// Independent `LastGreen` and `LastFailed` retention pointers for one [`RetentionKey`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlotRetentionState {
    pub last_green: Option<RetentionPointer>,
    pub last_failed: Option<RetentionPointer>,
}

impl SlotRetentionState {
    /// Read the pointer for `slot`.
    #[must_use]
    pub fn get(&self, slot: RetentionSlot) -> Option<&RetentionPointer> {
        match slot {
            RetentionSlot::LastGreen => self.last_green.as_ref(),
            RetentionSlot::LastFailed => self.last_failed.as_ref(),
        }
    }

    fn set(&mut self, slot: RetentionSlot, pointer: RetentionPointer) -> Option<RetentionPointer> {
        match slot {
            RetentionSlot::LastGreen => self.last_green.replace(pointer),
            RetentionSlot::LastFailed => self.last_failed.replace(pointer),
        }
    }
}

mod serde_retention_entries {
    use alloc::collections::BTreeMap;
    use alloc::vec::Vec;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{RetentionKey, SlotRetentionState};

    #[derive(Serialize, Deserialize)]
    struct Entry {
        key: RetentionKey,
        slots: SlotRetentionState,
    }

    pub(super) fn serialize<S>(
        entries: &BTreeMap<RetentionKey, SlotRetentionState>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let list: Vec<Entry> = entries
            .iter()
            .map(|(key, slots)| Entry {
                key: key.clone(),
                slots: slots.clone(),
            })
            .collect();
        list.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<BTreeMap<RetentionKey, SlotRetentionState>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let list = Vec::<Entry>::deserialize(deserializer)?;
        Ok(list
            .into_iter()
            .map(|entry| (entry.key, entry.slots))
            .collect())
    }
}

/// Authoritative retention pointer registry keyed by [`RetentionKey`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RetentionRegistry {
    #[serde(with = "serde_retention_entries")]
    pub entries: BTreeMap<RetentionKey, SlotRetentionState>,
}

impl RetentionRegistry {
    /// Look up the current committed pointer for `(key, slot)`.
    #[must_use]
    pub fn pointer(&self, key: &RetentionKey, slot: RetentionSlot) -> Option<&RetentionPointer> {
        self.entries.get(key).and_then(|state| state.get(slot))
    }

    /// Enumerate every committed [`RootLinkEntry`] across all keys and slots.
    #[must_use]
    pub fn all_committed_links(&self) -> BTreeMap<String, String> {
        let mut links = BTreeMap::new();
        for state in self.entries.values() {
            for pointer in [state.last_green.as_ref(), state.last_failed.as_ref()]
                .into_iter()
                .flatten()
            {
                for entry in &pointer.links {
                    links.insert(entry.link_name.clone(), entry.target_store_path.clone());
                }
            }
        }
        links
    }
}

/// Explicit phase of the install-verify-commit-release root-swap state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum RootSwapPhase {
    /// Candidate GC root symlinks must be installed in the owning store before verification.
    InstallPending,
    /// Candidate GC root symlinks were verified present and intact; ready for pointer CAS.
    Verified,
    /// Pointer CAS committed; superseded root symlinks await release.
    Committed { superseded_links: Vec<String> },
    /// All superseded root symlinks have been unlinked.
    ReleasedSuperseded,
}

/// In-flight state machine record for one generation-ordered root swap.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RootSwapTransaction {
    pub key: RetentionKey,
    pub slot: RetentionSlot,
    pub generation: RunGeneration,
    pub artifacts: RetainedArtifactSet,
    pub planned_links: Vec<RootLinkEntry>,
    pub phase: RootSwapPhase,
}

/// Outcome of attempting to start a generation-ordered root swap.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RootSwapBeginOutcome {
    /// Generation is strictly newer than any committed pointer; install planned links.
    InstallPending(Box<RootSwapTransaction>),
    /// Generation is older than or equal to the committed pointer; do not overwrite.
    RejectedStaleGeneration {
        current_generation: RunGeneration,
        attempted_generation: RunGeneration,
    },
}

/// Outcome of attempting pointer CAS commit after verification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RootSwapCommitOutcome {
    /// Pointer CAS succeeded; caller must now unlink `release_superseded_links`.
    Committed {
        release_superseded_links: Vec<String>,
    },
    /// A newer or equal generation committed concurrently; caller must clean up
    /// `cleanup_candidate_links` without touching the winning pointer.
    SupersededByNewer {
        winning_generation: RunGeneration,
        cleanup_candidate_links: Vec<String>,
    },
}

/// Observed GC root entry reported by an imperative store shell during restart reconciliation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReconcileRootEntry {
    pub link_name: String,
    pub target_store_path: String,
    pub target_exists: bool,
}

/// Pure restart reconciliation plan over persisted pointers and observed store roots.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReconciliationPlan {
    /// Authoritative committed root links observed intact in the store.
    pub keep_links: Vec<String>,
    /// Unreferenced candidate or superseded root links safe to unlink.
    pub unlink_orphans: Vec<String>,
    /// Committed root links missing from disk or pointing to a missing/mismatched store object.
    pub broken_committed_links: Vec<RootLinkEntry>,
}

fn plan_links_for(
    key: &RetentionKey,
    slot: RetentionSlot,
    generation: RunGeneration,
    artifacts: &RetainedArtifactSet,
) -> CoreResult<Vec<RootLinkEntry>> {
    let key_id = key.canonical_id()?;
    let short_key = key_id.as_str().get(..16).unwrap_or(key_id.as_str());
    let paths = artifacts.store_paths();
    let mut links = Vec::with_capacity(paths.len());
    for (idx, store_path) in paths.into_iter().enumerate() {
        let link_name = format!(
            "{KILN_ROOT_LINK_PREFIX}{short_key}-{}-g{}-{idx:02}",
            slot.slug(),
            generation.value()
        );
        links.push(RootLinkEntry {
            link_name,
            target_store_path: store_path,
        });
    }
    Ok(links)
}

/// Step 1 of install-verify-commit-release: validate inputs, enforce strict
/// generation ordering against `registry`, and plan collision-free candidate GC root links.
///
/// # Errors
/// Returns a [`Diagnostic`] if `key` or `artifacts` fail validation or `registry`
/// would exceed [`MAX_RETENTION_ENTRIES`].
pub fn begin_root_swap(
    registry: &RetentionRegistry,
    key: RetentionKey,
    slot: RetentionSlot,
    generation: RunGeneration,
    artifacts: RetainedArtifactSet,
) -> CoreResult<RootSwapBeginOutcome> {
    key.validate()?;
    artifacts.validate()?;

    if !registry.entries.contains_key(&key) && registry.entries.len() >= MAX_RETENTION_ENTRIES {
        return Err(reject(
            "retention_registry_bound",
            "entries",
            "retention registry reached MAX_RETENTION_ENTRIES",
        ));
    }

    if let Some(current) = registry.pointer(&key, slot)
        && !generation.is_newer_than(current.generation)
    {
        return Ok(RootSwapBeginOutcome::RejectedStaleGeneration {
            current_generation: current.generation,
            attempted_generation: generation,
        });
    }

    let planned_links = plan_links_for(&key, slot, generation, &artifacts)?;
    Ok(RootSwapBeginOutcome::InstallPending(Box::new(
        RootSwapTransaction {
            key,
            slot,
            generation,
            artifacts,
            planned_links,
            phase: RootSwapPhase::InstallPending,
        },
    )))
}

/// Step 2 of install-verify-commit-release: verify that every planned GC root
/// symlink exists in the owning Nix store and resolves to its exact expected store object.
///
/// # Errors
/// Returns a [`Diagnostic`] if `tx` is not in [`RootSwapPhase::InstallPending`]
/// or if any planned root link is missing or points to a different target.
pub fn verify_root_swap(
    mut tx: RootSwapTransaction,
    verified_links: &[RootLinkEntry],
) -> CoreResult<RootSwapTransaction> {
    if tx.phase != RootSwapPhase::InstallPending {
        return Err(reject(
            "root_swap_invalid_phase",
            "phase",
            "verify_root_swap requires InstallPending phase",
        ));
    }

    let observed: BTreeMap<&str, &str> = verified_links
        .iter()
        .map(|entry| (entry.link_name.as_str(), entry.target_store_path.as_str()))
        .collect();

    for expected in &tx.planned_links {
        if observed.get(expected.link_name.as_str()) != Some(&expected.target_store_path.as_str()) {
            return Err(reject(
                "root_swap_verification_failed",
                "verified_links",
                "one or more planned GC root symlinks failed store verification before commit",
            ));
        }
    }

    tx.phase = RootSwapPhase::Verified;
    Ok(tx)
}

/// Step 3 of install-verify-commit-release: atomically CAS-commit the verified
/// pointer into `registry` if `tx.generation` is still strictly newer than the
/// current pointer for `(tx.key, tx.slot)`.
///
/// Never mutates the other slot (`LastGreen` vs `LastFailed`). If a newer or
/// equal generation committed concurrently, returns [`RootSwapCommitOutcome::SupersededByNewer`]
/// with `registry` unchanged so the caller cleans up only the losing candidate roots.
///
/// # Errors
/// Returns a [`Diagnostic`] if `tx` is not in [`RootSwapPhase::Verified`].
pub fn commit_root_swap(
    registry: &RetentionRegistry,
    mut tx: RootSwapTransaction,
) -> CoreResult<(
    RetentionRegistry,
    RootSwapTransaction,
    RootSwapCommitOutcome,
)> {
    if tx.phase != RootSwapPhase::Verified {
        return Err(reject(
            "root_swap_unverified_commit",
            "phase",
            "commit_root_swap requires Verified phase; unverified roots cannot commit",
        ));
    }

    if let Some(current) = registry.pointer(&tx.key, tx.slot)
        && !tx.generation.is_newer_than(current.generation)
    {
        let cleanup_candidate_links = tx
            .planned_links
            .iter()
            .map(|entry| entry.link_name.clone())
            .collect();
        return Ok((
            registry.clone(),
            tx,
            RootSwapCommitOutcome::SupersededByNewer {
                winning_generation: current.generation,
                cleanup_candidate_links,
            },
        ));
    }

    let mut next = registry.clone();
    let new_pointer = RetentionPointer {
        generation: tx.generation,
        artifacts: tx.artifacts.clone(),
        links: tx.planned_links.clone(),
    };

    let previous = next
        .entries
        .entry(tx.key.clone())
        .or_default()
        .set(tx.slot, new_pointer);

    let new_names: BTreeSet<&str> = tx
        .planned_links
        .iter()
        .map(|entry| entry.link_name.as_str())
        .collect();
    let superseded_links: Vec<String> = previous
        .into_iter()
        .flat_map(|ptr| ptr.links.into_iter())
        .filter(|entry| !new_names.contains(entry.link_name.as_str()))
        .map(|entry| entry.link_name)
        .collect();

    tx.phase = RootSwapPhase::Committed {
        superseded_links: superseded_links.clone(),
    };
    Ok((
        next,
        tx,
        RootSwapCommitOutcome::Committed {
            release_superseded_links: superseded_links,
        },
    ))
}

/// Step 4 of install-verify-commit-release: confirm that all superseded root
/// symlinks have been unlinked after pointer CAS commit.
///
/// # Errors
/// Returns a [`Diagnostic`] if `tx` is not in [`RootSwapPhase::Committed`] or
/// any superseded symlink was not confirmed unlinked.
pub fn complete_root_release(
    mut tx: RootSwapTransaction,
    unlinked_names: &BTreeSet<String>,
) -> CoreResult<RootSwapTransaction> {
    let RootSwapPhase::Committed {
        ref superseded_links,
    } = tx.phase
    else {
        return Err(reject(
            "root_swap_invalid_phase",
            "phase",
            "complete_root_release requires Committed phase",
        ));
    };

    for link_name in superseded_links {
        if !unlinked_names.contains(link_name) {
            return Err(reject(
                "root_swap_superseded_not_released",
                "unlinked_names",
                "superseded GC root symlink was not confirmed unlinked",
            ));
        }
    }

    tx.phase = RootSwapPhase::ReleasedSuperseded;
    Ok(tx)
}

/// Plan restart reconciliation between the persisted [`RetentionRegistry`] and
/// the observed Kiln-managed GC root symlinks in the owning Nix store.
///
/// - Committed links that exist and point to intact store objects are kept.
/// - Orphaned candidate links (from a crash before CAS commit) or leftover
///   superseded links (from a crash between CAS commit and unlink) are marked
///   in `unlink_orphans`.
/// - Committed links missing from disk or pointing to a missing/wrong target
///   are surfaced in `broken_committed_links`.
#[must_use]
pub fn plan_root_reconciliation(
    registry: &RetentionRegistry,
    observed_store_roots: &[ReconcileRootEntry],
) -> ReconciliationPlan {
    let committed = registry.all_committed_links();
    let mut observed_by_name: BTreeMap<&str, &ReconcileRootEntry> = BTreeMap::new();
    for entry in observed_store_roots {
        observed_by_name.insert(entry.link_name.as_str(), entry);
    }

    let mut keep_links = Vec::new();
    let mut broken_committed_links = Vec::new();
    for (link_name, expected_target) in &committed {
        match observed_by_name.get(link_name.as_str()) {
            Some(obs) if obs.target_exists && obs.target_store_path == *expected_target => {
                keep_links.push(link_name.clone());
            }
            _ => {
                broken_committed_links.push(RootLinkEntry {
                    link_name: link_name.clone(),
                    target_store_path: expected_target.clone(),
                });
            }
        }
    }

    let mut unlink_orphans = Vec::new();
    for (link_name, _) in observed_by_name {
        if !committed.contains_key(link_name) {
            unlink_orphans.push(link_name.to_string());
        }
    }

    ReconciliationPlan {
        keep_links,
        unlink_orphans,
        broken_committed_links,
    }
}
