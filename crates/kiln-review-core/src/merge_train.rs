//! Pure `#![no_std]` + `alloc` Merge Train domain state machine.
//!
//! Owns provider-neutral `dev`-only merge train semantics: admission policy,
//! deterministic FIFO queueing, authenticated operator controls, target-drift
//! invalidation, deterministic mechanical-vs-logic conflict triage, speculative
//! batching, and binary-split culprit bisection (including interacting-pair
//! detection).
//!
//! Imperative shells own forge API calls, `jj` workspace operations, regenerator
//! command execution, clocks, and durable storage. Core never performs I/O,
//! never reads wall clocks, and never stores or executes shell commands.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use serde::{Deserialize, Serialize};

/// Schema version for serialized [`MergeTrainState`].
pub const MERGE_TRAIN_STATE_VERSION: u16 = 1;
/// Hard ceiling on total active entries allowed in one merge train.
pub const MAX_TRAIN_ENTRIES: usize = 128;
/// Default maximum number of PRs combined into one speculative CI batch.
pub const MAX_BATCH_SIZE: usize = 5;
/// Absolute upper bound on [`MergeTrainPolicy::max_batch_size`].
pub const MAX_BATCH_SIZE_CEILING: usize = 32;
/// Default wait window before flushing a partial batch (30 minutes).
pub const DEFAULT_BATCH_WAIT_MS: u64 = 30 * 60 * 1_000;
/// Default freshness window for a PR's last green CI run (8 hours).
pub const DEFAULT_GREEN_WINDOW_MS: u64 = 8 * 60 * 60 * 1_000;
/// Maximum number of rules permitted in a [`MechanicalAllowlist`].
pub const MAX_ALLOWLIST_RULES: usize = 128;
/// Maximum number of conflict locations accepted by [`classify_conflicts`].
pub const MAX_CONFLICT_LOCATIONS: usize = 1_024;
/// Maximum UTF-8 byte length for human-authored reasons.
pub const MAX_REASON_BYTES: usize = 512;
/// Maximum UTF-8 byte length for identifiers (actors, branches, SHAs, repos, regenerators).
pub const MAX_IDENT_BYTES: usize = 256;
/// Maximum UTF-8 byte length for repository-relative paths in allowlists or conflicts.
pub const MAX_PATH_BYTES: usize = 1_024;
/// Default maximum mechanical conflict regeneration attempts per batch before kickback.
pub const DEFAULT_MAX_CONFLICT_ITERATIONS: u32 = 3;
/// Default target branch for the `dev`-only merge train.
pub const DEFAULT_TARGET_BRANCH: &str = "dev";
/// Protected primary branch names refused whenever `forbid_main_target` is enabled.
pub const FORBIDDEN_MAIN_BRANCHES: [&str; 2] = ["main", "master"];
/// Maximum number of repository-relative touched paths tracked per queued PR entry.
pub const MAX_TOUCHED_PATHS_PER_ENTRY: usize = 512;
/// Default maximum number of times a queued PR may be skipped by conflict-aware grouping.
pub const DEFAULT_MAX_FIFO_SKIPS: u32 = 3;
/// Absolute upper bound on [`MergeTrainPolicy::max_fifo_skips`].
pub const MAX_FIFO_SKIPS_CEILING: u32 = 32;
/// Schema version for provider-neutral [`MergeTrainEvent`] payloads.
pub const MERGE_TRAIN_EVENT_SCHEMA_VERSION: u16 = 1;
/// Maximum number of recent [`MergeTrainEvent`] entries retained in [`MergeTrainState`].
pub const MAX_RECENT_MERGE_TRAIN_EVENTS: usize = 64;

const BATCH_ID_DOMAIN: &[u8] = b"kiln.merge-train.batch-id.v1\0";
const BATCH_ID_DIGEST_BYTES: usize = 16;

/// Deterministic BLAKE3-derived identifier for one speculative merge-train CI batch.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BatchId(String);

impl BatchId {
    /// Creates a [`BatchId`] after validating identifier bounds.
    pub fn new(raw: impl Into<String>) -> Result<Self, MergeTrainError> {
        let raw = raw.into();
        validate_ident("batch_id", &raw)?;
        Ok(Self(raw))
    }

    /// Returns the string representation of this batch identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BatchId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Computes a deterministic BLAKE3 [`BatchId`] bound to exact repository, target,
/// base SHA, ordered `(pr_number, head_sha)` entries, and batch sequence number.
#[must_use]
pub fn compute_batch_id(
    repository: &str,
    target_branch: &str,
    base_sha: &str,
    entries: &[MergeTrainEntry],
    sequence: u64,
) -> BatchId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(BATCH_ID_DOMAIN);
    hash_len_prefixed(&mut hasher, repository.as_bytes());
    hash_len_prefixed(&mut hasher, target_branch.as_bytes());
    hash_len_prefixed(&mut hasher, base_sha.as_bytes());
    hasher.update(&sequence.to_le_bytes());
    hasher.update(&(entries.len() as u64).to_le_bytes());
    for entry in entries {
        hasher.update(&entry.pr_number.to_le_bytes());
        hash_len_prefixed(&mut hasher, entry.head_sha.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(4 + BATCH_ID_DIGEST_BYTES * 2);
    hex.push_str("mtb-");
    for byte in digest.as_bytes().iter().take(BATCH_ID_DIGEST_BYTES) {
        let _ = fmt::write(&mut hex, format_args!("{byte:02x}"));
    }
    BatchId(hex)
}

fn hash_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// Typed domain error returned by merge train validation and state transitions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum MergeTrainError {
    InvalidPolicy {
        field: String,
        reason: String,
    },
    InvalidInput {
        field: String,
        reason: String,
    },
    TargetBranchForbidden {
        target_branch: String,
    },
    TargetMismatch {
        expected: String,
        actual: String,
    },
    NotReviewed {
        pr_number: u64,
    },
    MissingGreenCi {
        pr_number: u64,
    },
    StaleGreenCi {
        pr_number: u64,
        age_ms: u64,
        green_window_ms: u64,
    },
    DuplicateEntry {
        pr_number: u64,
    },
    QueueFull {
        max_entries: usize,
    },
    EntryNotFound {
        pr_number: u64,
    },
    PositionOutOfRange {
        requested: usize,
        len: usize,
    },
    EmptyActor,
    ReasonTooLong {
        len: usize,
        max: usize,
    },
    NoActiveBatch,
    BatchNotFound {
        batch_id: BatchId,
    },
    BatchAlreadyInFlight {
        batch_id: BatchId,
    },
    StaleBatchBase {
        expected_base_sha: String,
        observed_base_sha: String,
    },
    TrainPaused,
    ConflictLimitExceeded {
        count: usize,
        max: usize,
    },
    InvalidConflictPath {
        path: String,
    },
}

impl MergeTrainError {
    /// Stable machine-readable error code for HTTP/RPC error envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidPolicy { .. } => "invalid_policy",
            Self::InvalidInput { .. } => "invalid_input",
            Self::TargetBranchForbidden { .. } => "target_branch_forbidden",
            Self::TargetMismatch { .. } => "target_mismatch",
            Self::NotReviewed { .. } => "not_reviewed",
            Self::MissingGreenCi { .. } => "missing_green_ci",
            Self::StaleGreenCi { .. } => "stale_green_ci",
            Self::DuplicateEntry { .. } => "duplicate_entry",
            Self::QueueFull { .. } => "queue_full",
            Self::EntryNotFound { .. } => "entry_not_found",
            Self::PositionOutOfRange { .. } => "position_out_of_range",
            Self::EmptyActor => "empty_actor",
            Self::ReasonTooLong { .. } => "reason_too_long",
            Self::NoActiveBatch => "no_active_batch",
            Self::BatchNotFound { .. } => "batch_not_found",
            Self::BatchAlreadyInFlight { .. } => "batch_already_in_flight",
            Self::StaleBatchBase { .. } => "stale_batch_base",
            Self::TrainPaused => "train_paused",
            Self::ConflictLimitExceeded { .. } => "conflict_limit_exceeded",
            Self::InvalidConflictPath { .. } => "invalid_conflict_path",
        }
    }

    /// Returns `true` when this error reflects a state conflict (suitable for HTTP 409)
    /// rather than malformed client input (HTTP 400).
    #[must_use]
    pub const fn is_conflict(&self) -> bool {
        matches!(
            self,
            Self::DuplicateEntry { .. }
                | Self::QueueFull { .. }
                | Self::BatchAlreadyInFlight { .. }
                | Self::StaleBatchBase { .. }
                | Self::TrainPaused
                | Self::NotReviewed { .. }
                | Self::MissingGreenCi { .. }
                | Self::StaleGreenCi { .. }
        )
    }
}

impl fmt::Display for MergeTrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicy { field, reason } => {
                write!(f, "invalid merge train policy ({field}): {reason}")
            }
            Self::InvalidInput { field, reason } => {
                write!(f, "invalid merge train input ({field}): {reason}")
            }
            Self::TargetBranchForbidden { target_branch } => {
                write!(
                    f,
                    "target branch '{target_branch}' is not allowed on merge train"
                )
            }
            Self::TargetMismatch { expected, actual } => {
                write!(
                    f,
                    "target branch mismatch: expected '{expected}', got '{actual}'"
                )
            }
            Self::NotReviewed { pr_number } => {
                write!(
                    f,
                    "PR #{pr_number} is not reviewed and cannot enter merge train"
                )
            }
            Self::MissingGreenCi { pr_number } => {
                write!(f, "PR #{pr_number} has no recorded green CI timestamp")
            }
            Self::StaleGreenCi {
                pr_number,
                age_ms,
                green_window_ms,
            } => write!(
                f,
                "PR #{pr_number} green CI is stale ({age_ms} ms > {green_window_ms} ms)"
            ),
            Self::DuplicateEntry { pr_number } => {
                write!(f, "PR #{pr_number} is already active in the merge train")
            }
            Self::QueueFull { max_entries } => {
                write!(f, "merge train queue is full (limit {max_entries})")
            }
            Self::EntryNotFound { pr_number } => {
                write!(f, "PR #{pr_number} is not in the merge train")
            }
            Self::PositionOutOfRange { requested, len } => {
                write!(
                    f,
                    "requested position {requested} is out of range 1..={len}"
                )
            }
            Self::EmptyActor => write!(f, "operator actor identity must not be empty"),
            Self::ReasonTooLong { len, max } => {
                write!(f, "reason length {len} exceeds maximum {max} bytes")
            }
            Self::NoActiveBatch => write!(f, "no active merge train batch in flight"),
            Self::BatchNotFound { batch_id } => {
                write!(f, "batch '{batch_id}' is not the active merge train batch")
            }
            Self::BatchAlreadyInFlight { batch_id } => {
                write!(f, "batch '{batch_id}' is already in flight")
            }
            Self::StaleBatchBase {
                expected_base_sha,
                observed_base_sha,
            } => write!(
                f,
                "stale batch base SHA: expected '{expected_base_sha}', observed '{observed_base_sha}'"
            ),
            Self::TrainPaused => write!(f, "merge train is paused"),
            Self::ConflictLimitExceeded { count, max } => {
                write!(f, "conflict count {count} exceeds maximum {max}")
            }
            Self::InvalidConflictPath { path } => {
                write!(f, "invalid repository-relative conflict path '{path}'")
            }
        }
    }
}

/// Path matcher for deterministic allowlisting of mechanically regenerable files.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", content = "pattern", rename_all = "snake_case")]
pub enum PathMatchRule {
    /// Matches one exact repository-relative path (e.g. `"Cargo.lock"`).
    Exact(String),
    /// Matches paths ending with the given suffix (supports an optional single leading `'*'`,
    /// e.g. `"*.lock"` or `".lock"`).
    GlobSuffix(String),
    /// Matches paths inside a directory prefix (boundary-aware when no trailing `'/'` is given).
    Prefix(String),
}

impl PathMatchRule {
    /// Validates that the matcher pattern is bounded, non-empty, and free of traversal tricks.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        match self {
            Self::Exact(path) => validate_repo_path("allowlist.exact", path),
            Self::GlobSuffix(pattern) => {
                if pattern.is_empty() || pattern.len() > MAX_PATH_BYTES {
                    return Err(MergeTrainError::InvalidPolicy {
                        field: "allowlist.glob_suffix".to_string(),
                        reason: "pattern must be non-empty and within path byte limit".to_string(),
                    });
                }
                if pattern.contains('\0')
                    || pattern.contains('\\')
                    || pattern.contains("..")
                    || pattern.chars().any(char::is_control)
                {
                    return Err(MergeTrainError::InvalidPolicy {
                        field: "allowlist.glob_suffix".to_string(),
                        reason: "pattern contains forbidden characters or traversal".to_string(),
                    });
                }
                let effective = pattern.strip_prefix('*').unwrap_or(pattern);
                if effective.is_empty() || effective.contains('*') {
                    return Err(MergeTrainError::InvalidPolicy {
                        field: "allowlist.glob_suffix".to_string(),
                        reason: "glob suffix must have a non-empty literal suffix and at most one leading '*'".to_string(),
                    });
                }
                Ok(())
            }
            Self::Prefix(prefix) => {
                let trimmed = prefix.strip_suffix('/').unwrap_or(prefix);
                validate_repo_path("allowlist.prefix", trimmed)
            }
        }
    }

    /// Evaluates whether a validated repository-relative path matches this rule.
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        match self {
            Self::Exact(exact) => path == exact,
            Self::GlobSuffix(pattern) => {
                let suffix = pattern.strip_prefix('*').unwrap_or(pattern);
                !suffix.is_empty() && path.ends_with(suffix)
            }
            Self::Prefix(prefix) => {
                if prefix.ends_with('/') {
                    path.starts_with(prefix)
                } else {
                    path == prefix
                        || (path.starts_with(prefix)
                            && path.as_bytes().get(prefix.len()) == Some(&b'/'))
                }
            }
        }
    }
}

/// Maps one allowlisted path rule to a named shell regenerator identifier.
///
/// The regenerator's concrete argv command lives strictly in the imperative shell;
/// core only stores validated symbolic identifiers.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct AllowlistRule {
    pub matcher: PathMatchRule,
    pub regenerator_id: String,
}

impl AllowlistRule {
    /// Validates both the path matcher and the symbolic regenerator identifier.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        self.matcher.validate()?;
        validate_regenerator_id(&self.regenerator_id)
    }
}

/// Explicit allowlist of mechanically regenerable files and their named regenerators.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MechanicalAllowlist {
    pub rules: Vec<AllowlistRule>,
}

impl MechanicalAllowlist {
    /// Constructs and validates a [`MechanicalAllowlist`].
    pub fn new(rules: Vec<AllowlistRule>) -> Result<Self, MergeTrainError> {
        let allowlist = Self { rules };
        allowlist.validate()?;
        Ok(allowlist)
    }

    /// Validates rule count, path rules, and regenerator identifiers.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        if self.rules.len() > MAX_ALLOWLIST_RULES {
            return Err(MergeTrainError::InvalidPolicy {
                field: "mechanical_allowlist.rules".to_string(),
                reason: format!(
                    "rule count {} exceeds MAX_ALLOWLIST_RULES ({MAX_ALLOWLIST_RULES})",
                    self.rules.len()
                ),
            });
        }
        for rule in &self.rules {
            rule.validate()?;
        }
        Ok(())
    }

    /// Returns the first matching regenerator ID for `path`, if allowlisted.
    #[must_use]
    pub fn match_path(&self, path: &str) -> Option<&str> {
        self.rules
            .iter()
            .find(|rule| rule.matcher.matches(path))
            .map(|rule| rule.regenerator_id.as_str())
    }
}

/// One conflicted file location reported by the VCS shell.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ConflictLocation {
    pub path: String,
    pub line: Option<u32>,
}

/// Deterministic conflict classification produced by [`classify_conflicts`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConflictTriage {
    /// No conflicts present.
    Clean,
    /// Every conflicted path matches [`MechanicalAllowlist`]; shell may run only
    /// these named deterministic regenerators (never freehand LLM edits).
    MechanicalRegenerable {
        regenerator_ids: BTreeSet<String>,
        paths: Vec<String>,
    },
    /// At least one conflicted path is non-mechanical; PR must be kicked back.
    LogicKickback { locations: Vec<ConflictLocation> },
}

/// Classifies reported conflicts purely against `allowlist`.
///
/// Returns [`ConflictTriage::MechanicalRegenerable`] **only** when every conflicted
/// path matches `allowlist`. If even one path is non-mechanical, returns
/// [`ConflictTriage::LogicKickback`].
pub fn classify_conflicts(
    allowlist: &MechanicalAllowlist,
    locations: &[ConflictLocation],
) -> Result<ConflictTriage, MergeTrainError> {
    allowlist.validate()?;
    if locations.len() > MAX_CONFLICT_LOCATIONS {
        return Err(MergeTrainError::ConflictLimitExceeded {
            count: locations.len(),
            max: MAX_CONFLICT_LOCATIONS,
        });
    }
    if locations.is_empty() {
        return Ok(ConflictTriage::Clean);
    }

    let mut regenerator_ids = BTreeSet::new();
    let mut matched_paths = BTreeSet::new();
    let mut has_non_mechanical = false;

    for loc in locations {
        if validate_repo_path("conflict.path", &loc.path).is_err() {
            return Err(MergeTrainError::InvalidConflictPath {
                path: loc.path.clone(),
            });
        }
        if loc.line == Some(0) {
            return Err(MergeTrainError::InvalidInput {
                field: "conflict.line".to_string(),
                reason: "line numbers must be 1-based when present".to_string(),
            });
        }
        if let Some(regen_id) = allowlist.match_path(&loc.path) {
            regenerator_ids.insert(regen_id.to_string());
            matched_paths.insert(loc.path.clone());
        } else {
            has_non_mechanical = true;
        }
    }

    if has_non_mechanical {
        Ok(ConflictTriage::LogicKickback {
            locations: locations.to_vec(),
        })
    } else {
        Ok(ConflictTriage::MechanicalRegenerable {
            regenerator_ids,
            paths: matched_paths.into_iter().collect(),
        })
    }
}

/// Strategy used to group queued pull requests into speculative CI batches.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchGroupingMode {
    /// Strictly preserve arrival order (`queued[..take_count]`).
    #[default]
    StrictFifo,
    /// Group non-overlapping pull requests around the FIFO head while bounding skips per entry.
    ConflictAware,
}

const fn default_max_fifo_skips() -> u32 {
    DEFAULT_MAX_FIFO_SKIPS
}

/// Policy bounds and safety guards for a merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainPolicy {
    pub allowed_targets: BTreeSet<String>,
    pub forbid_main_target: bool,
    pub max_train_entries: usize,
    pub max_batch_size: usize,
    pub batch_wait_ms: u64,
    pub green_window_ms: u64,
    pub max_conflict_iterations: u32,
    pub mechanical_allowlist: MechanicalAllowlist,
    #[serde(default)]
    pub grouping_mode: BatchGroupingMode,
    #[serde(default = "default_max_fifo_skips")]
    pub max_fifo_skips: u32,
}

impl Default for MergeTrainPolicy {
    fn default() -> Self {
        let mut allowed_targets = BTreeSet::new();
        allowed_targets.insert(DEFAULT_TARGET_BRANCH.to_string());
        Self {
            allowed_targets,
            forbid_main_target: true,
            max_train_entries: MAX_TRAIN_ENTRIES,
            max_batch_size: MAX_BATCH_SIZE,
            batch_wait_ms: DEFAULT_BATCH_WAIT_MS,
            green_window_ms: DEFAULT_GREEN_WINDOW_MS,
            max_conflict_iterations: DEFAULT_MAX_CONFLICT_ITERATIONS,
            mechanical_allowlist: MechanicalAllowlist::default(),
            grouping_mode: BatchGroupingMode::StrictFifo,
            max_fifo_skips: DEFAULT_MAX_FIFO_SKIPS,
        }
    }
}

impl MergeTrainPolicy {
    /// Validates all policy bounds and safety invariants.
    pub fn validate(&self) -> Result<(), MergeTrainError> {
        if self.allowed_targets.is_empty() {
            return Err(MergeTrainError::InvalidPolicy {
                field: "allowed_targets".to_string(),
                reason: "at least one allowed target branch must be configured".to_string(),
            });
        }
        for target in &self.allowed_targets {
            validate_ident("allowed_targets", target)?;
            if self.forbid_main_target && is_forbidden_main_branch(target) {
                return Err(MergeTrainError::TargetBranchForbidden {
                    target_branch: target.clone(),
                });
            }
        }
        if self.max_train_entries == 0 || self.max_train_entries > MAX_TRAIN_ENTRIES {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_train_entries".to_string(),
                reason: format!("must be in 1..={MAX_TRAIN_ENTRIES}"),
            });
        }
        if self.max_batch_size == 0 || self.max_batch_size > MAX_BATCH_SIZE_CEILING {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_batch_size".to_string(),
                reason: format!("must be in 1..={MAX_BATCH_SIZE_CEILING}"),
            });
        }
        if self.max_batch_size > self.max_train_entries {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_batch_size".to_string(),
                reason: "max_batch_size must not exceed max_train_entries".to_string(),
            });
        }
        if self.green_window_ms == 0 {
            return Err(MergeTrainError::InvalidPolicy {
                field: "green_window_ms".to_string(),
                reason: "green_window_ms must be greater than zero".to_string(),
            });
        }
        if self.max_fifo_skips > MAX_FIFO_SKIPS_CEILING {
            return Err(MergeTrainError::InvalidPolicy {
                field: "max_fifo_skips".to_string(),
                reason: format!("must be <= {MAX_FIFO_SKIPS_CEILING}"),
            });
        }
        self.mechanical_allowlist.validate()?;
        Ok(())
    }

    /// Validates that `target_branch` is permitted by this policy.
    pub fn check_target_branch(&self, target_branch: &str) -> Result<(), MergeTrainError> {
        validate_ident("target_branch", target_branch)?;
        if self.forbid_main_target && is_forbidden_main_branch(target_branch) {
            return Err(MergeTrainError::TargetBranchForbidden {
                target_branch: target_branch.to_string(),
            });
        }
        if !self.allowed_targets.contains(target_branch) {
            return Err(MergeTrainError::TargetBranchForbidden {
                target_branch: target_branch.to_string(),
            });
        }
        Ok(())
    }

    /// Returns a read-only policy summary snapshot for status responses.
    #[must_use]
    pub fn summary(&self) -> MergeTrainPolicySummary {
        MergeTrainPolicySummary {
            grouping_mode: self.grouping_mode,
            max_batch_size: self.max_batch_size,
            batch_wait_ms: self.batch_wait_ms,
            green_window_ms: self.green_window_ms,
            max_conflict_iterations: self.max_conflict_iterations,
            max_fifo_skips: self.max_fifo_skips,
            allowlist_rules_count: self.mechanical_allowlist.rules.len(),
            allowlist_rules: self.mechanical_allowlist.rules.clone(),
        }
    }
}

/// Read-only summary of active [`MergeTrainPolicy`] configuration for status views.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainPolicySummary {
    pub grouping_mode: BatchGroupingMode,
    pub max_batch_size: usize,
    pub batch_wait_ms: u64,
    pub green_window_ms: u64,
    pub max_conflict_iterations: u32,
    pub max_fifo_skips: u32,
    pub allowlist_rules_count: usize,
    pub allowlist_rules: Vec<AllowlistRule>,
}

/// One admitted pull request waiting in or being tested by the merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainEntry {
    pub pr_number: u64,
    pub repository: String,
    pub target_branch: String,
    pub head_sha: String,
    pub change_id: Option<String>,
    pub author: String,
    pub reviewed: bool,
    pub last_green_ms: u64,
    pub enqueued_at_ms: u64,
    #[serde(default)]
    pub touched_paths: Vec<String>,
    #[serde(default)]
    pub fifo_skips: u32,
}

/// One speculative CI batch (normal or bisection probe) bound to an exact `base_sha`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainBatch {
    pub batch_id: BatchId,
    pub repository: String,
    pub target_branch: String,
    pub base_sha: String,
    pub entries: Vec<MergeTrainEntry>,
    pub planned_at_ms: u64,
    pub is_bisect_probe: bool,
    pub conflict_iterations: u32,
}

impl MergeTrainBatch {
    /// Returns the ordered PR numbers in this batch.
    #[must_use]
    pub fn pr_numbers(&self) -> Vec<u64> {
        self.entries.iter().map(|entry| entry.pr_number).collect()
    }
}

/// Current phase of binary-split culprit bisection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BisectPhase {
    /// Probing the left half `[0..mid]` of a failed batch of size >= 3.
    ProbingLeft {
        left: Vec<MergeTrainEntry>,
        right: Vec<MergeTrainEntry>,
    },
    /// Left half passed and landed; now probing the right half on the advanced base SHA.
    ProbingRight { right: Vec<MergeTrainEntry> },
    /// Probing `[first]` individually on `base_sha` after `[first, second]` failed together.
    PairProbeFirst {
        first: MergeTrainEntry,
        second: MergeTrainEntry,
    },
    /// `[first]` passed individually on `base_sha`; now probing `[second]` individually on
    /// the same `base_sha` to distinguish a standalone culprit from an interacting pair.
    PairProbeSecond {
        first: MergeTrainEntry,
        first_landed_sha: String,
        first_completed_at_ms: u64,
        first_conflict_iterations: u32,
        second: MergeTrainEntry,
    },
}

/// Active binary-split bisection state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BisectState {
    pub root_batch_id: BatchId,
    pub base_sha: String,
    pub phase: BisectPhase,
    pub deferred: Vec<MergeTrainEntry>,
}

/// Why a PR was ejected from the merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EjectionReason {
    /// Failed CI individually during batch or bisection execution.
    SingleCulprit,
    /// Passed individually alongside `partner_pr`, but failed when combined with it.
    InteractingPair { partner_pr: u64 },
    /// Encountered at least one non-mechanical conflict.
    LogicConflict,
    /// Exceeded `max_conflict_iterations` while applying mechanical regenerators.
    ConflictIterationLimitExceeded,
}

/// CI outcome for an in-flight batch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BatchCiResult {
    Passed {
        batch_id: BatchId,
        tested_base_sha: String,
        landed_sha: String,
        completed_at_ms: u64,
        #[serde(default)]
        conflict_iterations: u32,
    },
    Failed {
        batch_id: BatchId,
        tested_base_sha: String,
        #[serde(default)]
        reason: Option<String>,
        completed_at_ms: u64,
    },
}

/// Commands accepted by the merge train state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum MergeTrainCommand {
    Enqueue {
        pr_number: u64,
        repository: String,
        target_branch: String,
        head_sha: String,
        change_id: Option<String>,
        author: String,
        reviewed: bool,
        last_green_ms: Option<u64>,
        enqueued_at_ms: u64,
    },
    PrSynchronized {
        pr_number: u64,
        new_head_sha: String,
        observed_at_ms: u64,
    },
    Dequeue {
        pr_number: u64,
        actor: String,
        reason: String,
    },
    Pause {
        actor: String,
        reason: String,
        at_ms: u64,
    },
    Resume {
        actor: String,
        at_ms: u64,
    },
    Reorder {
        pr_number: u64,
        new_position: usize,
        actor: String,
        at_ms: u64,
    },
    TargetMoved {
        target_branch: String,
        new_base_sha: String,
        observed_at_ms: u64,
    },
    FlushBatch {
        actor: String,
        at_ms: u64,
    },
    Tick {
        now_ms: u64,
    },
    RecordBatchCiResult(BatchCiResult),
    ReportBatchConflicts {
        batch_id: BatchId,
        pr_number: u64,
        locations: Vec<ConflictLocation>,
        observed_at_ms: u64,
    },
    SetTouchedPaths {
        pr_number: u64,
        touched_paths: Vec<String>,
    },
}

/// Requested imperative-shell effects emitted by state transitions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MergeTrainEffect {
    CommentPosition {
        pr_number: u64,
        position: usize,
        queue_len: usize,
    },
    RemoveMergeTrainLabel {
        pr_number: u64,
        reason: String,
    },
    RunBatchCi {
        batch: MergeTrainBatch,
    },
    CancelBatchCi {
        batch_id: BatchId,
        reason: String,
    },
    FastForwardAndMarkMerged {
        target_branch: String,
        expected_base_sha: String,
        landed_sha: String,
        pr_numbers: Vec<u64>,
    },
    EjectCulprit {
        pr_number: u64,
        reason: EjectionReason,
        details: String,
    },
    RunMechanicalRegenerators {
        batch_id: BatchId,
        regenerator_ids: BTreeSet<String>,
        allowed_paths: Vec<String>,
    },
    KickbackConflict {
        pr_number: u64,
        locations: Vec<ConflictLocation>,
        details: String,
    },
}

/// Result returned by [`MergeTrainState::apply`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub effects: Vec<MergeTrainEffect>,
    pub queue_position: Option<usize>,
    pub planned_batch: Option<MergeTrainBatch>,
}

/// Structured domain event kind for provider-neutral external merge train hooks.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeTrainEventKind {
    Enqueued,
    AutoDequeued,
    Dequeued,
    BatchPlanned,
    MechanicalRegenerated,
    LogicConflictKickback,
    BatchLanded,
    BatchFailedBisecting,
    CulpritEjected,
    TargetMoved,
    Paused,
    Resumed,
}

impl MergeTrainEventKind {
    /// Returns the stable `snake_case` identifier for this event kind.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Enqueued => "enqueued",
            Self::AutoDequeued => "auto_dequeued",
            Self::Dequeued => "dequeued",
            Self::BatchPlanned => "batch_planned",
            Self::MechanicalRegenerated => "mechanical_regenerated",
            Self::LogicConflictKickback => "logic_conflict_kickback",
            Self::BatchLanded => "batch_landed",
            Self::BatchFailedBisecting => "batch_failed_bisecting",
            Self::CulpritEjected => "culprit_ejected",
            Self::TargetMoved => "target_moved",
            Self::Paused => "paused",
            Self::Resumed => "resumed",
        }
    }
}

impl fmt::Display for MergeTrainEventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Provider-neutral structured domain event emitted for configurable external hooks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainEvent {
    pub schema_version: u16,
    pub kind: MergeTrainEventKind,
    pub repository: String,
    pub target_branch: String,
    pub timestamp_ms: u64,
    pub batch_id: Option<BatchId>,
    pub pr_numbers: Vec<u64>,
    pub landed_sha: Option<String>,
    pub base_sha: Option<String>,
    pub conflicts: Vec<ConflictLocation>,
    pub actor: Option<String>,
    pub details: Option<String>,
}

impl MergeTrainEvent {
    /// Creates a new [`MergeTrainEvent`] stamped with [`MERGE_TRAIN_EVENT_SCHEMA_VERSION`].
    #[must_use]
    pub fn new(
        kind: MergeTrainEventKind,
        repository: impl Into<String>,
        target_branch: impl Into<String>,
        timestamp_ms: u64,
    ) -> Self {
        Self {
            schema_version: MERGE_TRAIN_EVENT_SCHEMA_VERSION,
            kind,
            repository: repository.into(),
            target_branch: target_branch.into(),
            timestamp_ms,
            batch_id: None,
            pr_numbers: Vec::new(),
            landed_sha: None,
            base_sha: None,
            conflicts: Vec::new(),
            actor: None,
            details: None,
        }
    }

    /// Attaches a batch identifier to this event.
    #[must_use]
    pub fn with_batch_id(mut self, batch_id: BatchId) -> Self {
        self.batch_id = Some(batch_id);
        self
    }

    /// Attaches the ordered pull request numbers associated with this event.
    #[must_use]
    pub fn with_pr_numbers(mut self, pr_numbers: Vec<u64>) -> Self {
        self.pr_numbers = pr_numbers;
        self
    }

    /// Attaches the landed commit SHA to this event.
    #[must_use]
    pub fn with_landed_sha(mut self, landed_sha: impl Into<String>) -> Self {
        self.landed_sha = Some(landed_sha.into());
        self
    }

    /// Attaches the base commit SHA to this event.
    #[must_use]
    pub fn with_base_sha(mut self, base_sha: impl Into<String>) -> Self {
        self.base_sha = Some(base_sha.into());
        self
    }

    /// Attaches conflict locations to this event.
    #[must_use]
    pub fn with_conflicts(mut self, conflicts: Vec<ConflictLocation>) -> Self {
        self.conflicts = conflicts;
        self
    }

    /// Attaches the actor identity to this event.
    #[must_use]
    pub fn with_actor(mut self, actor: impl Into<String>) -> Self {
        self.actor = Some(actor.into());
        self
    }

    /// Attaches human-readable details to this event.
    #[must_use]
    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }
}

/// Cumulative merge train counters and latency totals.
///
/// Note: `bisect_ejected_total` counts all PRs ejected via CI bisection, while
/// `interacting_pair_ejected_total` counts the subset specifically caused by
/// interacting pairs (`interacting_pair_ejected_total <= bisect_ejected_total`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainMetrics {
    pub enqueued_total: u64,
    pub landed_total: u64,
    pub auto_dequeued_sync_total: u64,
    pub mechanical_autofix_total: u64,
    pub logic_kickback_total: u64,
    pub batch_ci_runs_total: u64,
    pub bisect_ejected_total: u64,
    pub interacting_pair_ejected_total: u64,
    pub target_drift_invalidations_total: u64,
    pub total_wait_ms: u64,
    pub conflict_iterations_total: u64,
    pub conflict_aware_reorders_total: u64,
}

/// One queued entry paired with its 1-based FIFO position for status views.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QueuedEntryView {
    pub position: usize,
    pub entry: MergeTrainEntry,
}

/// Preview of one queued PR skipped during conflict-aware next-batch selection.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkippedPrPreview {
    pub pr_number: u64,
    pub overlapping_paths: Vec<String>,
    pub overlapping_prs: Vec<u64>,
    pub fifo_skips: u32,
    pub is_barrier: bool,
}

/// Read-only preview of the next speculative batch that would be selected from `queued`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NextBatchPreview {
    pub planned_prs: Vec<u64>,
    pub skipped_prs: Vec<SkippedPrPreview>,
    pub barrier_pr: Option<u64>,
    pub wait_remaining_ms: u64,
    pub flush_ready: bool,
}

/// Read-only status summary snapshot suitable for `GET /v1/merge-train/status`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainStatus {
    pub schema_version: u16,
    pub repository: Option<String>,
    pub target_branch: String,
    pub target_base_sha: Option<String>,
    pub paused: bool,
    pub paused_by: Option<String>,
    pub paused_reason: Option<String>,
    pub paused_at_ms: Option<u64>,
    pub active_batch: Option<MergeTrainBatch>,
    pub bisect: Option<BisectState>,
    pub queue: Vec<QueuedEntryView>,
    pub metrics: MergeTrainMetrics,
    #[serde(default)]
    pub policy: MergeTrainPolicySummary,
    #[serde(default)]
    pub next_batch_preview: Option<NextBatchPreview>,
    #[serde(default)]
    pub recent_events: Vec<MergeTrainEvent>,
}

/// Durable pure state for a single target-branch merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainState {
    pub schema_version: u16,
    pub repository: Option<String>,
    pub target_branch: String,
    pub target_base_sha: Option<String>,
    pub policy: MergeTrainPolicy,
    pub paused: bool,
    pub paused_by: Option<String>,
    pub paused_reason: Option<String>,
    pub paused_at_ms: Option<u64>,
    pub last_resumed_by: Option<String>,
    pub last_resumed_at_ms: Option<u64>,
    pub next_batch_seq: u64,
    pub queued: Vec<MergeTrainEntry>,
    pub active_batch: Option<MergeTrainBatch>,
    pub bisect: Option<BisectState>,
    pub metrics: MergeTrainMetrics,
    #[serde(default)]
    pub recent_events: Vec<MergeTrainEvent>,
}

impl Default for MergeTrainState {
    fn default() -> Self {
        Self {
            schema_version: MERGE_TRAIN_STATE_VERSION,
            repository: None,
            target_branch: DEFAULT_TARGET_BRANCH.to_string(),
            target_base_sha: None,
            policy: MergeTrainPolicy::default(),
            paused: false,
            paused_by: None,
            paused_reason: None,
            paused_at_ms: None,
            last_resumed_by: None,
            last_resumed_at_ms: None,
            next_batch_seq: 0,
            queued: Vec::new(),
            active_batch: None,
            bisect: None,
            metrics: MergeTrainMetrics::default(),
            recent_events: Vec::new(),
        }
    }
}

impl MergeTrainState {
    /// Creates a new merge train state for `target_branch` with validated `policy`.
    pub fn new(
        target_branch: impl Into<String>,
        policy: MergeTrainPolicy,
    ) -> Result<Self, MergeTrainError> {
        policy.validate()?;
        let target_branch = target_branch.into();
        policy.check_target_branch(&target_branch)?;
        Ok(Self {
            target_branch,
            policy,
            ..Self::default()
        })
    }

    /// Creates a new merge train state bound to an initial `repository` and `base_sha`.
    pub fn with_base(
        repository: impl Into<String>,
        target_branch: impl Into<String>,
        base_sha: impl Into<String>,
        policy: MergeTrainPolicy,
    ) -> Result<Self, MergeTrainError> {
        let mut state = Self::new(target_branch, policy)?;
        let repository = repository.into();
        let base_sha = base_sha.into();
        validate_ident("repository", &repository)?;
        validate_ident("base_sha", &base_sha)?;
        state.repository = Some(repository);
        state.target_base_sha = Some(base_sha);
        Ok(state)
    }

    /// Returns a read-only status summary snapshot evaluated at `now_ms`.
    #[must_use]
    pub fn status_at(&self, now_ms: u64) -> MergeTrainStatus {
        let queue = self
            .queued
            .iter()
            .enumerate()
            .map(|(index, entry)| QueuedEntryView {
                position: index.saturating_add(1),
                entry: entry.clone(),
            })
            .collect();
        MergeTrainStatus {
            schema_version: self.schema_version,
            repository: self.repository.clone(),
            target_branch: self.target_branch.clone(),
            target_base_sha: self.target_base_sha.clone(),
            paused: self.paused,
            paused_by: self.paused_by.clone(),
            paused_reason: self.paused_reason.clone(),
            paused_at_ms: self.paused_at_ms,
            active_batch: self.active_batch.clone(),
            bisect: self.bisect.clone(),
            queue,
            metrics: self.metrics,
            policy: self.policy.summary(),
            next_batch_preview: self.preview_next_batch(now_ms),
            recent_events: self.recent_events.clone(),
        }
    }

    /// Returns a read-only status summary snapshot.
    #[must_use]
    pub fn status(&self) -> MergeTrainStatus {
        self.status_at(0)
    }

    /// Appends one structured [`MergeTrainEvent`] to the bounded audit ring buffer,
    /// dropping the oldest entries when capacity exceeds [`MAX_RECENT_MERGE_TRAIN_EVENTS`].
    pub fn record_event(&mut self, event: MergeTrainEvent) {
        self.recent_events.push(event);
        if self.recent_events.len() > MAX_RECENT_MERGE_TRAIN_EVENTS {
            let overflow = self
                .recent_events
                .len()
                .saturating_sub(MAX_RECENT_MERGE_TRAIN_EVENTS);
            self.recent_events.drain(..overflow);
        }
    }

    /// Returns a pure read-only preview of the next speculative batch that would be
    /// selected from `queued` at `now_ms`, or `None` when the queue is empty.
    #[must_use]
    pub fn preview_next_batch(&self, now_ms: u64) -> Option<NextBatchPreview> {
        let oldest = self.queued.first()?;
        let plan = self.compute_batch_selection();
        let planned_prs = plan
            .selected_indices
            .iter()
            .filter_map(|&idx| self.queued.get(idx).map(|entry| entry.pr_number))
            .collect();
        let elapsed = now_ms.saturating_sub(oldest.enqueued_at_ms);
        let batch_full = self.queued.len() >= self.policy.max_batch_size;
        let waited_enough = elapsed >= self.policy.batch_wait_ms;
        let flush_ready = batch_full || waited_enough;
        let wait_remaining_ms = if flush_ready {
            0
        } else {
            self.policy.batch_wait_ms.saturating_sub(elapsed)
        };
        Some(NextBatchPreview {
            planned_prs,
            skipped_prs: plan.skipped_prs,
            barrier_pr: plan.barrier_pr,
            wait_remaining_ms,
            flush_ready,
        })
    }

    fn event_repository(&self) -> String {
        self.repository.clone().unwrap_or_default()
    }

    /// Returns total active PRs across queued, in-flight batch, and bisection pools.
    #[must_use]
    pub fn active_entry_count(&self) -> usize {
        self.queued
            .len()
            .saturating_add(self.in_flight_entries().len())
    }

    /// Returns `true` if `pr_number` is currently queued, in-flight, or under bisection.
    #[must_use]
    pub fn contains_pr(&self, pr_number: u64) -> bool {
        self.queued.iter().any(|e| e.pr_number == pr_number)
            || self
                .in_flight_entries()
                .iter()
                .any(|e| e.pr_number == pr_number)
    }

    /// Returns the 1-based FIFO position of `pr_number` in `queued`, if waiting.
    #[must_use]
    pub fn queue_position(&self, pr_number: u64) -> Option<usize> {
        self.queued
            .iter()
            .position(|entry| entry.pr_number == pr_number)
            .map(|idx| idx.saturating_add(1))
    }

    /// Applies one [`MergeTrainCommand`] atomically: on error, `self` is unchanged.
    pub fn apply(&mut self, command: MergeTrainCommand) -> Result<CommandOutcome, MergeTrainError> {
        let mut next = self.clone();
        let outcome = next.apply_in_place(command)?;
        *self = next;
        Ok(outcome)
    }

    /// Pure functional wrapper around [`MergeTrainState::apply`].
    pub fn transition(
        &self,
        command: MergeTrainCommand,
    ) -> Result<(Self, CommandOutcome), MergeTrainError> {
        let mut next = self.clone();
        let outcome = next.apply_in_place(command)?;
        Ok((next, outcome))
    }

    /// Plans the next speculative batch if `!paused`, no batch is currently in flight,
    /// and either a bisection probe is pending, `flush == true`, `queued.len() >= max_batch_size`,
    /// or the oldest queued PR has waited at least `policy.batch_wait_ms`.
    pub fn plan_next_batch(
        &mut self,
        now_ms: u64,
        flush: bool,
    ) -> Result<Option<(MergeTrainBatch, Vec<MergeTrainEffect>)>, MergeTrainError> {
        self.policy.validate()?;
        if self.paused || self.active_batch.is_some() {
            return Ok(None);
        }

        // If a bisection probe is pending (e.g. after pause/resume), resume it first.
        if let Some(bisect) = self.bisect.clone() {
            let probe_entries = match &bisect.phase {
                BisectPhase::ProbingLeft { left, .. } => left.clone(),
                BisectPhase::ProbingRight { right } => right.clone(),
                BisectPhase::PairProbeFirst { first, .. } => vec![first.clone()],
                BisectPhase::PairProbeSecond { second, .. } => vec![second.clone()],
            };
            let batch = self.launch_batch(probe_entries, bisect.base_sha, now_ms, true)?;
            let effect = MergeTrainEffect::RunBatchCi {
                batch: batch.clone(),
            };
            return Ok(Some((batch, vec![effect])));
        }

        let Some(oldest) = self.queued.first() else {
            return Ok(None);
        };
        let batch_full = self.queued.len() >= self.policy.max_batch_size;
        let waited_enough =
            now_ms.saturating_sub(oldest.enqueued_at_ms) >= self.policy.batch_wait_ms;
        if !flush && !batch_full && !waited_enough {
            return Ok(None);
        }

        let base_sha =
            self.target_base_sha
                .clone()
                .ok_or_else(|| MergeTrainError::InvalidInput {
                    field: "target_base_sha".to_string(),
                    reason: "target base SHA must be known before planning a batch".to_string(),
                })?;

        let entries = self.select_batch_entries();
        let batch = self.launch_batch(entries, base_sha, now_ms, false)?;
        let effect = MergeTrainEffect::RunBatchCi {
            batch: batch.clone(),
        };
        Ok(Some((batch, vec![effect])))
    }

    fn compute_batch_selection(&self) -> BatchSelectionPlan {
        if self.queued.is_empty() || self.policy.max_batch_size == 0 {
            return BatchSelectionPlan::default();
        }
        match self.policy.grouping_mode {
            BatchGroupingMode::StrictFifo => {
                let take_count = self.queued.len().min(self.policy.max_batch_size);
                BatchSelectionPlan {
                    selected_indices: (0..take_count).collect(),
                    skipped_prs: Vec::new(),
                    barrier_pr: None,
                    reordered_count: 0,
                }
            }
            BatchGroupingMode::ConflictAware => {
                let max_batch_size = self.policy.max_batch_size;
                let mut selected_indices = BTreeSet::new();
                let mut batch_non_mechanical: BTreeMap<&str, u64> = BTreeMap::new();
                let mut has_skipped = false;
                let mut reordered_count: u64 = 0;
                let mut skipped_prs = Vec::new();
                let mut barrier_pr = None;

                // Always select index 0 (FIFO head-of-line anchor so front never starves).
                if let Some(head) = self.queued.first() {
                    selected_indices.insert(0usize);
                    for path in &head.touched_paths {
                        if self.policy.mechanical_allowlist.match_path(path).is_none() {
                            batch_non_mechanical.insert(path.as_str(), head.pr_number);
                        }
                    }
                }

                for (idx, candidate) in self.queued.iter().enumerate().skip(1) {
                    if selected_indices.len() >= max_batch_size {
                        break;
                    }

                    let (is_compatible, overlapping_paths, overlapping_prs) =
                        if candidate.touched_paths.is_empty() {
                            // If the batch also has no known non-mechanical paths (caller did not
                            // supply touched_paths), degrade smoothly to FIFO; otherwise treat
                            // unknown diff as potentially overlapping.
                            (batch_non_mechanical.is_empty(), Vec::new(), Vec::new())
                        } else {
                            let mut ov_paths = BTreeSet::new();
                            let mut ov_prs = BTreeSet::new();
                            for path in &candidate.touched_paths {
                                if self.policy.mechanical_allowlist.match_path(path).is_none()
                                    && let Some(&owner_pr) = batch_non_mechanical.get(path.as_str())
                                {
                                    ov_paths.insert(path.clone());
                                    ov_prs.insert(owner_pr);
                                }
                            }
                            (
                                ov_paths.is_empty(),
                                ov_paths.into_iter().collect(),
                                ov_prs.into_iter().collect(),
                            )
                        };

                    if is_compatible {
                        selected_indices.insert(idx);
                        for path in &candidate.touched_paths {
                            if self.policy.mechanical_allowlist.match_path(path).is_none() {
                                batch_non_mechanical.insert(path.as_str(), candidate.pr_number);
                            }
                        }
                        if has_skipped {
                            reordered_count = reordered_count.saturating_add(1);
                        }
                    } else {
                        has_skipped = true;
                        // Anti-starvation barrier: once a skipped entry reaches max_fifo_skips,
                        // stop scanning so no newer PR can jump past it.
                        let is_barrier = candidate.fifo_skips >= self.policy.max_fifo_skips;
                        skipped_prs.push(SkippedPrPreview {
                            pr_number: candidate.pr_number,
                            overlapping_paths,
                            overlapping_prs,
                            fifo_skips: candidate.fifo_skips,
                            is_barrier,
                        });
                        if is_barrier {
                            barrier_pr = Some(candidate.pr_number);
                            break;
                        }
                    }
                }

                BatchSelectionPlan {
                    selected_indices,
                    skipped_prs,
                    barrier_pr,
                    reordered_count,
                }
            }
        }
    }

    fn select_batch_entries(&mut self) -> Vec<MergeTrainEntry> {
        if self.queued.is_empty() {
            return Vec::new();
        }
        let plan = self.compute_batch_selection();
        if matches!(self.policy.grouping_mode, BatchGroupingMode::StrictFifo) {
            let take_count = plan.selected_indices.len();
            return self.queued.drain(..take_count).collect();
        }

        let max_selected_idx = plan
            .selected_indices
            .iter()
            .next_back()
            .copied()
            .unwrap_or(0);
        let selected_count = plan.selected_indices.len();
        let remaining_cap = self.queued.len().saturating_sub(selected_count);
        let mut selected_entries = Vec::with_capacity(selected_count);
        let mut remaining_entries = Vec::with_capacity(remaining_cap);

        for (idx, mut entry) in core::mem::take(&mut self.queued).into_iter().enumerate() {
            if plan.selected_indices.contains(&idx) {
                selected_entries.push(entry);
            } else {
                if idx < max_selected_idx {
                    entry.fifo_skips = entry.fifo_skips.saturating_add(1);
                }
                remaining_entries.push(entry);
            }
        }

        self.queued = remaining_entries;
        self.metrics.conflict_aware_reorders_total = self
            .metrics
            .conflict_aware_reorders_total
            .saturating_add(plan.reordered_count);

        selected_entries
    }

    /// Records the CI result for the currently active batch, advancing `dev` on pass
    /// or bisecting / ejecting culprits on failure.
    pub fn record_batch_ci_result(
        &mut self,
        result: BatchCiResult,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let mut next = self.clone();
        let effects = next.record_batch_ci_result_in_place(result)?;
        *self = next;
        Ok(effects)
    }

    fn apply_in_place(
        &mut self,
        command: MergeTrainCommand,
    ) -> Result<CommandOutcome, MergeTrainError> {
        match command {
            MergeTrainCommand::Enqueue {
                pr_number,
                repository,
                target_branch,
                head_sha,
                change_id,
                author,
                reviewed,
                last_green_ms,
                enqueued_at_ms,
            } => self.handle_enqueue(
                pr_number,
                repository,
                target_branch,
                head_sha,
                change_id,
                author,
                reviewed,
                last_green_ms,
                enqueued_at_ms,
            ),
            MergeTrainCommand::PrSynchronized {
                pr_number,
                new_head_sha,
                observed_at_ms,
            } => self.handle_pr_synchronized(pr_number, new_head_sha, observed_at_ms),
            MergeTrainCommand::Dequeue {
                pr_number,
                actor,
                reason,
            } => self.handle_dequeue(pr_number, actor, reason),
            MergeTrainCommand::Pause {
                actor,
                reason,
                at_ms,
            } => self.handle_pause(actor, reason, at_ms),
            MergeTrainCommand::Resume { actor, at_ms } => self.handle_resume(actor, at_ms),
            MergeTrainCommand::Reorder {
                pr_number,
                new_position,
                actor,
                at_ms: _,
            } => self.handle_reorder(pr_number, new_position, actor),
            MergeTrainCommand::TargetMoved {
                target_branch,
                new_base_sha,
                observed_at_ms,
            } => self.handle_target_moved(target_branch, new_base_sha, observed_at_ms),
            MergeTrainCommand::FlushBatch { actor, at_ms } => self.handle_flush_batch(actor, at_ms),
            MergeTrainCommand::Tick { now_ms } => {
                if let Some((batch, effects)) = self.plan_next_batch(now_ms, false)? {
                    Ok(CommandOutcome {
                        effects,
                        queue_position: None,
                        planned_batch: Some(batch),
                    })
                } else {
                    Ok(CommandOutcome::default())
                }
            }
            MergeTrainCommand::RecordBatchCiResult(result) => {
                let effects = self.record_batch_ci_result_in_place(result)?;
                let planned_batch = self.active_batch.clone();
                Ok(CommandOutcome {
                    effects,
                    queue_position: None,
                    planned_batch,
                })
            }
            MergeTrainCommand::ReportBatchConflicts {
                batch_id,
                pr_number,
                locations,
                observed_at_ms,
            } => {
                self.handle_report_batch_conflicts(batch_id, pr_number, &locations, observed_at_ms)
            }
            MergeTrainCommand::SetTouchedPaths {
                pr_number,
                touched_paths,
            } => self.handle_set_touched_paths(pr_number, touched_paths),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_enqueue(
        &mut self,
        pr_number: u64,
        repository: String,
        target_branch: String,
        head_sha: String,
        change_id: Option<String>,
        author: String,
        reviewed: bool,
        last_green_ms: Option<u64>,
        enqueued_at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        self.policy.validate()?;
        if pr_number == 0 {
            return Err(MergeTrainError::InvalidInput {
                field: "pr_number".to_string(),
                reason: "pr_number must be greater than zero".to_string(),
            });
        }
        validate_ident("repository", &repository)?;
        validate_ident("head_sha", &head_sha)?;
        validate_ident("author", &author)?;
        if let Some(ref cid) = change_id {
            validate_ident("change_id", cid)?;
        }
        self.policy.check_target_branch(&target_branch)?;
        if target_branch != self.target_branch {
            return Err(MergeTrainError::TargetMismatch {
                expected: self.target_branch.clone(),
                actual: target_branch,
            });
        }
        if let Some(ref existing_repo) = self.repository
            && existing_repo != &repository
        {
            return Err(MergeTrainError::InvalidInput {
                field: "repository".to_string(),
                reason: format!(
                    "repository '{repository}' does not match train repository '{existing_repo}'"
                ),
            });
        }
        if !reviewed {
            return Err(MergeTrainError::NotReviewed { pr_number });
        }
        let green_ms = last_green_ms.ok_or(MergeTrainError::MissingGreenCi { pr_number })?;
        let age_ms = enqueued_at_ms.saturating_sub(green_ms);
        if age_ms > self.policy.green_window_ms {
            return Err(MergeTrainError::StaleGreenCi {
                pr_number,
                age_ms,
                green_window_ms: self.policy.green_window_ms,
            });
        }
        if self.contains_pr(pr_number) {
            return Err(MergeTrainError::DuplicateEntry { pr_number });
        }
        if self.active_entry_count() >= self.policy.max_train_entries {
            return Err(MergeTrainError::QueueFull {
                max_entries: self.policy.max_train_entries,
            });
        }

        if self.repository.is_none() {
            self.repository = Some(repository.clone());
        }

        let event_repo = repository.clone();
        let event_actor = author.clone();

        self.queued.push(MergeTrainEntry {
            pr_number,
            repository,
            target_branch,
            head_sha,
            change_id,
            author,
            reviewed,
            last_green_ms: green_ms,
            enqueued_at_ms,
            touched_paths: Vec::new(),
            fifo_skips: 0,
        });
        let position = self.queued.len();
        self.metrics.enqueued_total = self.metrics.enqueued_total.saturating_add(1);

        let mut event = MergeTrainEvent::new(
            MergeTrainEventKind::Enqueued,
            event_repo,
            self.target_branch.clone(),
            enqueued_at_ms,
        )
        .with_pr_numbers(vec![pr_number])
        .with_actor(event_actor)
        .with_details(format!("enqueued at position {position}"));
        if let Some(ref base_sha) = self.target_base_sha {
            event = event.with_base_sha(base_sha.clone());
        }
        self.record_event(event);

        Ok(CommandOutcome {
            effects: vec![MergeTrainEffect::CommentPosition {
                pr_number,
                position,
                queue_len: position,
            }],
            queue_position: Some(position),
            planned_batch: None,
        })
    }

    fn handle_pr_synchronized(
        &mut self,
        pr_number: u64,
        new_head_sha: String,
        observed_at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_ident("new_head_sha", &new_head_sha)?;
        let Some(existing_sha) = self.find_head_sha(pr_number) else {
            return Ok(CommandOutcome::default());
        };
        if existing_sha == new_head_sha {
            return Ok(CommandOutcome::default());
        }

        let reason = format!("PR head SHA changed from {existing_sha} to {new_head_sha}");
        let mut effects =
            self.remove_pr_and_unwind_in_flight(pr_number, "pr_synchronized_head_changed");
        self.metrics.auto_dequeued_sync_total =
            self.metrics.auto_dequeued_sync_total.saturating_add(1);
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::AutoDequeued,
                self.event_repository(),
                self.target_branch.clone(),
                observed_at_ms,
            )
            .with_pr_numbers(vec![pr_number])
            .with_details(reason.clone()),
        );
        effects.push(MergeTrainEffect::RemoveMergeTrainLabel { pr_number, reason });

        Ok(CommandOutcome {
            effects,
            queue_position: None,
            planned_batch: None,
        })
    }

    fn handle_dequeue(
        &mut self,
        pr_number: u64,
        actor: String,
        reason: String,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        validate_reason(&reason)?;
        if !self.contains_pr(pr_number) {
            return Err(MergeTrainError::EntryNotFound { pr_number });
        }
        let mut effects = self.remove_pr_and_unwind_in_flight(pr_number, "operator_dequeued");
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::Dequeued,
                self.event_repository(),
                self.target_branch.clone(),
                0,
            )
            .with_pr_numbers(vec![pr_number])
            .with_actor(actor.clone())
            .with_details(reason.clone()),
        );
        effects.push(MergeTrainEffect::RemoveMergeTrainLabel {
            pr_number,
            reason: format!("dequeued by {actor}: {reason}"),
        });
        Ok(CommandOutcome {
            effects,
            queue_position: None,
            planned_batch: None,
        })
    }

    fn handle_pause(
        &mut self,
        actor: String,
        reason: String,
        at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        validate_reason(&reason)?;
        self.paused = true;
        self.paused_by = Some(actor.clone());
        self.paused_reason = Some(reason.clone());
        self.paused_at_ms = Some(at_ms);
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::Paused,
                self.event_repository(),
                self.target_branch.clone(),
                at_ms,
            )
            .with_actor(actor)
            .with_details(reason),
        );
        Ok(CommandOutcome::default())
    }

    fn handle_resume(
        &mut self,
        actor: String,
        at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        self.paused = false;
        self.paused_by = None;
        self.paused_reason = None;
        self.paused_at_ms = None;
        self.last_resumed_by = Some(actor.clone());
        self.last_resumed_at_ms = Some(at_ms);
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::Resumed,
                self.event_repository(),
                self.target_branch.clone(),
                at_ms,
            )
            .with_actor(actor),
        );
        Ok(CommandOutcome::default())
    }

    fn handle_reorder(
        &mut self,
        pr_number: u64,
        new_position: usize,
        actor: String,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        if new_position == 0 || new_position > self.queued.len() {
            return Err(MergeTrainError::PositionOutOfRange {
                requested: new_position,
                len: self.queued.len(),
            });
        }
        if let Some(current_idx) = self.queued.iter().position(|e| e.pr_number == pr_number) {
            let entry = self.queued.remove(current_idx);
            self.queued.insert(new_position.saturating_sub(1), entry);
            let queue_len = self.queued.len();
            return Ok(CommandOutcome {
                effects: vec![MergeTrainEffect::CommentPosition {
                    pr_number,
                    position: new_position,
                    queue_len,
                }],
                queue_position: Some(new_position),
                planned_batch: None,
            });
        }
        if let Some(ref batch) = self.active_batch
            && self
                .in_flight_entries()
                .iter()
                .any(|e| e.pr_number == pr_number)
        {
            return Err(MergeTrainError::BatchAlreadyInFlight {
                batch_id: batch.batch_id.clone(),
            });
        }
        Err(MergeTrainError::EntryNotFound { pr_number })
    }

    fn handle_target_moved(
        &mut self,
        target_branch: String,
        new_base_sha: String,
        observed_at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        self.policy.check_target_branch(&target_branch)?;
        if target_branch != self.target_branch {
            return Err(MergeTrainError::TargetMismatch {
                expected: self.target_branch.clone(),
                actual: target_branch,
            });
        }
        validate_ident("new_base_sha", &new_base_sha)?;

        if self.target_base_sha.as_deref() == Some(new_base_sha.as_str()) {
            return Ok(CommandOutcome::default());
        }

        let previous_base_sha = self.target_base_sha.replace(new_base_sha.clone());
        let mut effects = Vec::new();
        let had_in_flight = self.active_batch.is_some() || self.bisect.is_some();
        let mut cancelled_batch_id = None;

        if had_in_flight {
            if let Some(batch) = self.active_batch.take() {
                cancelled_batch_id = Some(batch.batch_id.clone());
                effects.push(MergeTrainEffect::CancelBatchCi {
                    batch_id: batch.batch_id,
                    reason: "target_branch_moved".to_string(),
                });
                let restored = if let Some(bisect) = self.bisect.take() {
                    bisect_entries_fifo(bisect)
                } else {
                    batch.entries
                };
                self.prepend_to_queue(restored);
            } else if let Some(bisect) = self.bisect.take() {
                self.prepend_to_queue(bisect_entries_fifo(bisect));
            }
            self.metrics.target_drift_invalidations_total = self
                .metrics
                .target_drift_invalidations_total
                .saturating_add(1);
        }

        let target_details = match previous_base_sha {
            Some(old_sha) if had_in_flight => {
                format!(
                    "target moved from {old_sha} to {new_base_sha} (invalidated in-flight batch)"
                )
            }
            Some(old_sha) => format!("target moved from {old_sha} to {new_base_sha}"),
            None => format!("target base set to {new_base_sha}"),
        };
        let mut target_event = MergeTrainEvent::new(
            MergeTrainEventKind::TargetMoved,
            self.event_repository(),
            self.target_branch.clone(),
            observed_at_ms,
        )
        .with_base_sha(new_base_sha)
        .with_details(target_details);
        if let Some(batch_id) = cancelled_batch_id {
            target_event = target_event.with_batch_id(batch_id);
        }
        self.record_event(target_event);

        let mut planned_batch = None;
        if had_in_flight
            && !self.paused
            && !self.queued.is_empty()
            && let Some((batch, mut plan_effects)) = self.plan_next_batch(observed_at_ms, true)?
        {
            planned_batch = Some(batch);
            effects.append(&mut plan_effects);
        }

        Ok(CommandOutcome {
            effects,
            queue_position: None,
            planned_batch,
        })
    }

    fn handle_flush_batch(
        &mut self,
        actor: String,
        at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        if self.paused {
            return Err(MergeTrainError::TrainPaused);
        }
        if let Some(ref batch) = self.active_batch {
            return Err(MergeTrainError::BatchAlreadyInFlight {
                batch_id: batch.batch_id.clone(),
            });
        }
        if let Some((batch, effects)) = self.plan_next_batch(at_ms, true)? {
            if let Some(last) = self.recent_events.last_mut()
                && last.kind == MergeTrainEventKind::BatchPlanned
                && last.batch_id.as_ref() == Some(&batch.batch_id)
            {
                last.actor = Some(actor);
            }
            Ok(CommandOutcome {
                effects,
                queue_position: None,
                planned_batch: Some(batch),
            })
        } else {
            Ok(CommandOutcome::default())
        }
    }

    fn handle_report_batch_conflicts(
        &mut self,
        batch_id: BatchId,
        pr_number: u64,
        locations: &[ConflictLocation],
        observed_at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        let Some(ref batch) = self.active_batch else {
            return Err(MergeTrainError::NoActiveBatch);
        };
        if batch.batch_id != batch_id {
            return Err(MergeTrainError::BatchNotFound { batch_id });
        }
        if !batch.entries.iter().any(|e| e.pr_number == pr_number) {
            return Err(MergeTrainError::EntryNotFound { pr_number });
        }
        let batch_repository = batch.repository.clone();
        let batch_base_sha = batch.base_sha.clone();
        let conflict_iterations = batch.conflict_iterations;

        match classify_conflicts(&self.policy.mechanical_allowlist, locations)? {
            ConflictTriage::Clean => Ok(CommandOutcome::default()),
            ConflictTriage::MechanicalRegenerable {
                regenerator_ids,
                paths,
            } => {
                if conflict_iterations >= self.policy.max_conflict_iterations {
                    self.metrics.logic_kickback_total =
                        self.metrics.logic_kickback_total.saturating_add(1);
                    let details = format!(
                        "exceeded {} mechanical conflict iterations",
                        self.policy.max_conflict_iterations
                    );
                    let mut effects = self.remove_pr_and_unwind_in_flight(
                        pr_number,
                        "mechanical_conflict_iteration_limit_exceeded",
                    );
                    self.record_event(
                        MergeTrainEvent::new(
                            MergeTrainEventKind::CulpritEjected,
                            batch_repository,
                            self.target_branch.clone(),
                            observed_at_ms,
                        )
                        .with_batch_id(batch_id)
                        .with_pr_numbers(vec![pr_number])
                        .with_base_sha(batch_base_sha)
                        .with_conflicts(locations.to_vec())
                        .with_details(details.clone()),
                    );
                    effects.push(MergeTrainEffect::EjectCulprit {
                        pr_number,
                        reason: EjectionReason::ConflictIterationLimitExceeded,
                        details,
                    });
                    effects.push(MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number,
                        reason: "exceeded mechanical conflict iteration limit".to_string(),
                    });
                    return Ok(CommandOutcome {
                        effects,
                        queue_position: None,
                        planned_batch: None,
                    });
                }

                if let Some(ref mut active) = self.active_batch {
                    active.conflict_iterations = active.conflict_iterations.saturating_add(1);
                }
                self.metrics.mechanical_autofix_total =
                    self.metrics.mechanical_autofix_total.saturating_add(1);
                self.metrics.conflict_iterations_total =
                    self.metrics.conflict_iterations_total.saturating_add(1);

                let regen_list: Vec<&str> = regenerator_ids.iter().map(String::as_str).collect();
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::MechanicalRegenerated,
                        batch_repository,
                        self.target_branch.clone(),
                        observed_at_ms,
                    )
                    .with_batch_id(batch_id.clone())
                    .with_pr_numbers(vec![pr_number])
                    .with_base_sha(batch_base_sha)
                    .with_conflicts(locations.to_vec())
                    .with_details(format!("regenerators: {}", regen_list.join(", "))),
                );

                Ok(CommandOutcome {
                    effects: vec![MergeTrainEffect::RunMechanicalRegenerators {
                        batch_id,
                        regenerator_ids,
                        allowed_paths: paths,
                    }],
                    queue_position: None,
                    planned_batch: None,
                })
            }
            ConflictTriage::LogicKickback { locations } => {
                self.metrics.logic_kickback_total =
                    self.metrics.logic_kickback_total.saturating_add(1);
                let details =
                    "non-mechanical merge conflict requires author resolution".to_string();
                let mut effects =
                    self.remove_pr_and_unwind_in_flight(pr_number, "logic_conflict_kickback");
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::LogicConflictKickback,
                        batch_repository,
                        self.target_branch.clone(),
                        observed_at_ms,
                    )
                    .with_batch_id(batch_id)
                    .with_pr_numbers(vec![pr_number])
                    .with_base_sha(batch_base_sha)
                    .with_conflicts(locations.clone())
                    .with_details(details.clone()),
                );
                effects.push(MergeTrainEffect::KickbackConflict {
                    pr_number,
                    locations,
                    details,
                });
                effects.push(MergeTrainEffect::RemoveMergeTrainLabel {
                    pr_number,
                    reason: "non-mechanical merge conflict".to_string(),
                });
                Ok(CommandOutcome {
                    effects,
                    queue_position: None,
                    planned_batch: None,
                })
            }
        }
    }

    fn handle_set_touched_paths(
        &mut self,
        pr_number: u64,
        touched_paths: Vec<String>,
    ) -> Result<CommandOutcome, MergeTrainError> {
        let Some(entry_idx) = self
            .queued
            .iter()
            .position(|entry| entry.pr_number == pr_number)
        else {
            return Err(MergeTrainError::EntryNotFound { pr_number });
        };
        if touched_paths.len() > MAX_TOUCHED_PATHS_PER_ENTRY {
            return Err(MergeTrainError::InvalidInput {
                field: "touched_paths".to_string(),
                reason: format!(
                    "touched_paths count {} exceeds MAX_TOUCHED_PATHS_PER_ENTRY ({MAX_TOUCHED_PATHS_PER_ENTRY})",
                    touched_paths.len()
                ),
            });
        }

        let mut canonical = BTreeSet::new();
        for path in touched_paths {
            validate_repo_path("touched_paths", &path).map_err(|err| match err {
                MergeTrainError::InvalidPolicy { field, reason } => {
                    MergeTrainError::InvalidInput { field, reason }
                }
                other @ (MergeTrainError::InvalidInput { .. }
                | MergeTrainError::TargetBranchForbidden { .. }
                | MergeTrainError::TargetMismatch { .. }
                | MergeTrainError::NotReviewed { .. }
                | MergeTrainError::MissingGreenCi { .. }
                | MergeTrainError::StaleGreenCi { .. }
                | MergeTrainError::DuplicateEntry { .. }
                | MergeTrainError::QueueFull { .. }
                | MergeTrainError::EntryNotFound { .. }
                | MergeTrainError::PositionOutOfRange { .. }
                | MergeTrainError::EmptyActor
                | MergeTrainError::ReasonTooLong { .. }
                | MergeTrainError::NoActiveBatch
                | MergeTrainError::BatchNotFound { .. }
                | MergeTrainError::BatchAlreadyInFlight { .. }
                | MergeTrainError::StaleBatchBase { .. }
                | MergeTrainError::TrainPaused
                | MergeTrainError::ConflictLimitExceeded { .. }
                | MergeTrainError::InvalidConflictPath { .. }) => other,
            })?;
            canonical.insert(path);
        }

        if let Some(entry) = self.queued.get_mut(entry_idx) {
            entry.touched_paths = canonical.into_iter().collect();
        }
        Ok(CommandOutcome::default())
    }

    fn record_batch_ci_result_in_place(
        &mut self,
        result: BatchCiResult,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let active = self
            .active_batch
            .as_ref()
            .ok_or(MergeTrainError::NoActiveBatch)?;

        match result {
            BatchCiResult::Passed {
                batch_id,
                tested_base_sha,
                landed_sha,
                completed_at_ms,
                conflict_iterations,
            } => {
                validate_ident("tested_base_sha", &tested_base_sha)?;
                validate_ident("landed_sha", &landed_sha)?;
                if active.batch_id != batch_id {
                    return Err(MergeTrainError::BatchNotFound { batch_id });
                }
                if active.base_sha != tested_base_sha {
                    return Err(MergeTrainError::StaleBatchBase {
                        expected_base_sha: active.base_sha.clone(),
                        observed_base_sha: tested_base_sha,
                    });
                }
                if let Some(ref current_base) = self.target_base_sha
                    && current_base != &tested_base_sha
                {
                    return Err(MergeTrainError::StaleBatchBase {
                        expected_base_sha: current_base.clone(),
                        observed_base_sha: tested_base_sha,
                    });
                }

                let batch = self
                    .active_batch
                    .take()
                    .ok_or(MergeTrainError::NoActiveBatch)?;
                let additional_conflicts =
                    conflict_iterations.saturating_sub(batch.conflict_iterations);

                if let Some(bisect) = self.bisect.take() {
                    self.handle_bisect_pass(
                        bisect,
                        batch,
                        tested_base_sha,
                        landed_sha,
                        completed_at_ms,
                        additional_conflicts,
                    )
                } else {
                    let effect = self.land_entries(
                        Some(batch.batch_id),
                        &batch.entries,
                        tested_base_sha,
                        landed_sha,
                        completed_at_ms,
                        additional_conflicts,
                    );
                    Ok(vec![effect])
                }
            }
            BatchCiResult::Failed {
                batch_id,
                tested_base_sha,
                reason,
                completed_at_ms,
            } => {
                validate_ident("tested_base_sha", &tested_base_sha)?;
                if let Some(ref r) = reason {
                    validate_reason(r)?;
                }
                if active.batch_id != batch_id {
                    return Err(MergeTrainError::BatchNotFound { batch_id });
                }
                if active.base_sha != tested_base_sha {
                    return Err(MergeTrainError::StaleBatchBase {
                        expected_base_sha: active.base_sha.clone(),
                        observed_base_sha: tested_base_sha,
                    });
                }

                let batch = self
                    .active_batch
                    .take()
                    .ok_or(MergeTrainError::NoActiveBatch)?;

                if let Some(bisect) = self.bisect.take() {
                    self.handle_bisect_fail(bisect, batch.batch_id, completed_at_ms, reason)
                } else {
                    self.begin_bisect_or_eject(batch, completed_at_ms, reason)
                }
            }
        }
    }

    fn begin_bisect_or_eject(
        &mut self,
        batch: MergeTrainBatch,
        at_ms: u64,
        reason: Option<String>,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let details = reason.unwrap_or_else(|| "batch CI failed".to_string());
        match batch.entries.len() {
            0 => Ok(Vec::new()),
            1 => {
                let Some(culprit) = batch.entries.into_iter().next() else {
                    return Ok(Vec::new());
                };
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(batch.batch_id)
                    .with_pr_numbers(vec![culprit.pr_number])
                    .with_base_sha(batch.base_sha)
                    .with_details(details.clone()),
                );
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: culprit.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: culprit.pr_number,
                        reason: details,
                    },
                ])
            }
            2 => {
                let pr_numbers = batch.pr_numbers();
                let mut iter = batch.entries.into_iter();
                let (Some(first), Some(second)) = (iter.next(), iter.next()) else {
                    return Ok(Vec::new());
                };
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(batch.batch_id.clone())
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(batch.base_sha.clone())
                    .with_details(details),
                );
                let probe = vec![first.clone()];
                self.bisect = Some(BisectState {
                    root_batch_id: batch.batch_id,
                    base_sha: batch.base_sha.clone(),
                    phase: BisectPhase::PairProbeFirst { first, second },
                    deferred: Vec::new(),
                });
                self.maybe_launch_probe(probe, batch.base_sha, at_ms)
            }
            len => {
                let pr_numbers = batch.pr_numbers();
                let mid = len / 2;
                let mut left = batch.entries;
                let right = left.split_off(mid);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(batch.batch_id.clone())
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(batch.base_sha.clone())
                    .with_details(details),
                );
                let probe = left.clone();
                self.bisect = Some(BisectState {
                    root_batch_id: batch.batch_id,
                    base_sha: batch.base_sha.clone(),
                    phase: BisectPhase::ProbingLeft { left, right },
                    deferred: Vec::new(),
                });
                self.maybe_launch_probe(probe, batch.base_sha, at_ms)
            }
        }
    }

    fn handle_bisect_pass(
        &mut self,
        bisect: BisectState,
        batch: MergeTrainBatch,
        tested_base_sha: String,
        landed_sha: String,
        completed_at_ms: u64,
        conflict_iterations: u32,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        match bisect.phase {
            BisectPhase::ProbingLeft { left, right } => {
                let land_effect = self.land_entries(
                    Some(batch.batch_id),
                    &left,
                    tested_base_sha,
                    landed_sha.clone(),
                    completed_at_ms,
                    conflict_iterations,
                );
                let mut effects = vec![land_effect];
                let probe = right.clone();
                self.bisect = Some(BisectState {
                    root_batch_id: bisect.root_batch_id,
                    base_sha: landed_sha.clone(),
                    phase: BisectPhase::ProbingRight { right },
                    deferred: bisect.deferred,
                });
                effects.append(&mut self.maybe_launch_probe(probe, landed_sha, completed_at_ms)?);
                Ok(effects)
            }
            BisectPhase::ProbingRight { right } => {
                let land_effect = self.land_entries(
                    Some(batch.batch_id),
                    &right,
                    tested_base_sha,
                    landed_sha,
                    completed_at_ms,
                    conflict_iterations,
                );
                self.prepend_to_queue(bisect.deferred);
                Ok(vec![land_effect])
            }
            BisectPhase::PairProbeFirst { first, second } => {
                // Hold `first`'s passing result while probing `second` on the SAME base_sha
                // so we can distinguish a standalone culprit from an interacting pair.
                let probe = vec![second.clone()];
                let base_sha = bisect.base_sha.clone();
                self.bisect = Some(BisectState {
                    root_batch_id: bisect.root_batch_id,
                    base_sha: base_sha.clone(),
                    phase: BisectPhase::PairProbeSecond {
                        first,
                        first_landed_sha: landed_sha,
                        first_completed_at_ms: completed_at_ms,
                        first_conflict_iterations: conflict_iterations,
                        second,
                    },
                    deferred: bisect.deferred,
                });
                self.maybe_launch_probe(probe, base_sha, completed_at_ms)
            }
            BisectPhase::PairProbeSecond {
                first,
                first_landed_sha,
                first_completed_at_ms,
                first_conflict_iterations,
                second,
            } => {
                // Both `[first]` and `[second]` passed individually on `tested_base_sha`,
                // after `[first, second]` failed together: interacting pair detected.
                // Eject the later PR (`second`) and land `first` cleanly.
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.metrics.interacting_pair_ejected_total = self
                    .metrics
                    .interacting_pair_ejected_total
                    .saturating_add(1);

                let details = format!(
                    "interacting pair with PR #{}: both passed individually but failed together",
                    first.pr_number
                );
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        completed_at_ms,
                    )
                    .with_batch_id(batch.batch_id.clone())
                    .with_pr_numbers(vec![second.pr_number])
                    .with_base_sha(tested_base_sha.clone())
                    .with_details(details.clone()),
                );
                let land_effect = self.land_entries(
                    Some(batch.batch_id),
                    core::slice::from_ref(&first),
                    tested_base_sha,
                    first_landed_sha,
                    first_completed_at_ms,
                    first_conflict_iterations,
                );
                self.prepend_to_queue(bisect.deferred);

                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: second.pr_number,
                        reason: EjectionReason::InteractingPair {
                            partner_pr: first.pr_number,
                        },
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: second.pr_number,
                        reason: details,
                    },
                    land_effect,
                ])
            }
        }
    }

    fn handle_bisect_fail(
        &mut self,
        bisect: BisectState,
        failed_batch_id: BatchId,
        at_ms: u64,
        reason: Option<String>,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let details = reason.unwrap_or_else(|| "bisect probe CI failed".to_string());
        match bisect.phase {
            BisectPhase::ProbingLeft { left, right } => {
                let mut deferred = right;
                deferred.extend(bisect.deferred);
                self.narrow_failed_slice(
                    bisect.root_batch_id,
                    failed_batch_id,
                    bisect.base_sha,
                    left,
                    deferred,
                    at_ms,
                    details,
                )
            }
            BisectPhase::ProbingRight { right } => self.narrow_failed_slice(
                bisect.root_batch_id,
                failed_batch_id,
                bisect.base_sha,
                right,
                bisect.deferred,
                at_ms,
                details,
            ),
            BisectPhase::PairProbeFirst { first, second } => {
                // `[first]` failed individually: single culprit.
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(vec![first.pr_number])
                    .with_base_sha(bisect.base_sha)
                    .with_details(details.clone()),
                );
                let mut restored = vec![second];
                restored.extend(bisect.deferred);
                self.prepend_to_queue(restored);
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: first.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: first.pr_number,
                        reason: details,
                    },
                ])
            }
            BisectPhase::PairProbeSecond {
                first,
                first_landed_sha,
                first_completed_at_ms,
                first_conflict_iterations,
                second,
            } => {
                // `[first]` passed individually and `[second]` failed individually:
                // `second` is a single culprit; land `first` cleanly.
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id.clone())
                    .with_pr_numbers(vec![second.pr_number])
                    .with_base_sha(bisect.base_sha.clone())
                    .with_details(details.clone()),
                );
                let land_effect = self.land_entries(
                    Some(failed_batch_id),
                    core::slice::from_ref(&first),
                    bisect.base_sha,
                    first_landed_sha,
                    first_completed_at_ms,
                    first_conflict_iterations,
                );
                self.prepend_to_queue(bisect.deferred);
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: second.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: second.pr_number,
                        reason: details,
                    },
                    land_effect,
                ])
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn narrow_failed_slice(
        &mut self,
        root_batch_id: BatchId,
        failed_batch_id: BatchId,
        base_sha: String,
        failed_slice: Vec<MergeTrainEntry>,
        deferred: Vec<MergeTrainEntry>,
        at_ms: u64,
        details: String,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        match failed_slice.len() {
            0 => {
                self.prepend_to_queue(deferred);
                Ok(Vec::new())
            }
            1 => {
                let Some(culprit) = failed_slice.into_iter().next() else {
                    self.prepend_to_queue(deferred);
                    return Ok(Vec::new());
                };
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(vec![culprit.pr_number])
                    .with_base_sha(base_sha)
                    .with_details(details.clone()),
                );
                self.prepend_to_queue(deferred);
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: culprit.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: culprit.pr_number,
                        reason: details,
                    },
                ])
            }
            2 => {
                let pr_numbers: Vec<u64> = failed_slice.iter().map(|e| e.pr_number).collect();
                let mut iter = failed_slice.into_iter();
                let (Some(first), Some(second)) = (iter.next(), iter.next()) else {
                    self.prepend_to_queue(deferred);
                    return Ok(Vec::new());
                };
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(base_sha.clone())
                    .with_details(details),
                );
                let probe = vec![first.clone()];
                self.bisect = Some(BisectState {
                    root_batch_id,
                    base_sha: base_sha.clone(),
                    phase: BisectPhase::PairProbeFirst { first, second },
                    deferred,
                });
                self.maybe_launch_probe(probe, base_sha, at_ms)
            }
            len => {
                let pr_numbers: Vec<u64> = failed_slice.iter().map(|e| e.pr_number).collect();
                let mid = len / 2;
                let mut left = failed_slice;
                let right = left.split_off(mid);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(base_sha.clone())
                    .with_details(details),
                );
                let probe = left.clone();
                self.bisect = Some(BisectState {
                    root_batch_id,
                    base_sha: base_sha.clone(),
                    phase: BisectPhase::ProbingLeft { left, right },
                    deferred,
                });
                self.maybe_launch_probe(probe, base_sha, at_ms)
            }
        }
    }

    fn maybe_launch_probe(
        &mut self,
        entries: Vec<MergeTrainEntry>,
        base_sha: String,
        at_ms: u64,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        if self.paused {
            return Ok(Vec::new());
        }
        let batch = self.launch_batch(entries, base_sha, at_ms, true)?;
        Ok(vec![MergeTrainEffect::RunBatchCi { batch }])
    }

    fn launch_batch(
        &mut self,
        entries: Vec<MergeTrainEntry>,
        base_sha: String,
        planned_at_ms: u64,
        is_bisect_probe: bool,
    ) -> Result<MergeTrainBatch, MergeTrainError> {
        let repository = entries
            .first()
            .map(|e| e.repository.clone())
            .or_else(|| self.repository.clone())
            .ok_or_else(|| MergeTrainError::InvalidInput {
                field: "repository".to_string(),
                reason: "cannot launch batch without repository".to_string(),
            })?;
        self.next_batch_seq = self.next_batch_seq.saturating_add(1);
        let batch_id = compute_batch_id(
            &repository,
            &self.target_branch,
            &base_sha,
            &entries,
            self.next_batch_seq,
        );
        let batch = MergeTrainBatch {
            batch_id,
            repository,
            target_branch: self.target_branch.clone(),
            base_sha,
            entries,
            planned_at_ms,
            is_bisect_probe,
            conflict_iterations: 0,
        };
        self.metrics.batch_ci_runs_total = self.metrics.batch_ci_runs_total.saturating_add(1);
        self.active_batch = Some(batch.clone());
        let mut event = MergeTrainEvent::new(
            MergeTrainEventKind::BatchPlanned,
            batch.repository.clone(),
            batch.target_branch.clone(),
            batch.planned_at_ms,
        )
        .with_batch_id(batch.batch_id.clone())
        .with_pr_numbers(batch.pr_numbers())
        .with_base_sha(batch.base_sha.clone());
        if batch.is_bisect_probe {
            event = event.with_details("bisect probe batch planned");
        }
        self.record_event(event);
        Ok(batch)
    }

    fn land_entries(
        &mut self,
        batch_id: Option<BatchId>,
        entries: &[MergeTrainEntry],
        expected_base_sha: String,
        landed_sha: String,
        completed_at_ms: u64,
        conflict_iterations: u32,
    ) -> MergeTrainEffect {
        let pr_numbers: Vec<u64> = entries.iter().map(|e| e.pr_number).collect();
        self.target_base_sha = Some(landed_sha.clone());
        self.metrics.landed_total = self
            .metrics
            .landed_total
            .saturating_add(entries.len() as u64);
        for entry in entries {
            let waited = completed_at_ms.saturating_sub(entry.enqueued_at_ms);
            self.metrics.total_wait_ms = self.metrics.total_wait_ms.saturating_add(waited);
        }
        // Only add conflict_iterations not already accounted for by ReportBatchConflicts.
        if conflict_iterations > 0 {
            self.metrics.conflict_iterations_total = self
                .metrics
                .conflict_iterations_total
                .saturating_add(u64::from(conflict_iterations));
        }

        let mut event = MergeTrainEvent::new(
            MergeTrainEventKind::BatchLanded,
            self.event_repository(),
            self.target_branch.clone(),
            completed_at_ms,
        )
        .with_pr_numbers(pr_numbers.clone())
        .with_base_sha(expected_base_sha.clone())
        .with_landed_sha(landed_sha.clone());
        if let Some(batch_id) = batch_id {
            event = event.with_batch_id(batch_id);
        }
        self.record_event(event);

        MergeTrainEffect::FastForwardAndMarkMerged {
            target_branch: self.target_branch.clone(),
            expected_base_sha,
            landed_sha,
            pr_numbers,
        }
    }

    fn in_flight_entries(&self) -> Vec<MergeTrainEntry> {
        if let Some(ref bisect) = self.bisect {
            bisect_entries_fifo(bisect.clone())
        } else if let Some(ref batch) = self.active_batch {
            batch.entries.clone()
        } else {
            Vec::new()
        }
    }

    fn find_head_sha(&self, pr_number: u64) -> Option<String> {
        if let Some(entry) = self.queued.iter().find(|e| e.pr_number == pr_number) {
            return Some(entry.head_sha.clone());
        }
        self.in_flight_entries()
            .into_iter()
            .find(|e| e.pr_number == pr_number)
            .map(|e| e.head_sha)
    }

    fn remove_pr_and_unwind_in_flight(
        &mut self,
        pr_number: u64,
        cancel_reason: &str,
    ) -> Vec<MergeTrainEffect> {
        if let Some(pos) = self.queued.iter().position(|e| e.pr_number == pr_number) {
            self.queued.remove(pos);
            return Vec::new();
        }

        let mut effects = Vec::new();
        let mut pool = Vec::new();
        if let Some(batch) = self.active_batch.take() {
            effects.push(MergeTrainEffect::CancelBatchCi {
                batch_id: batch.batch_id,
                reason: cancel_reason.to_string(),
            });
            if let Some(bisect) = self.bisect.take() {
                pool = bisect_entries_fifo(bisect);
            } else {
                pool = batch.entries;
            }
        } else if let Some(bisect) = self.bisect.take() {
            pool = bisect_entries_fifo(bisect);
        }

        pool.retain(|entry| entry.pr_number != pr_number);
        self.prepend_to_queue(pool);
        effects
    }

    fn prepend_to_queue(&mut self, mut entries: Vec<MergeTrainEntry>) {
        if entries.is_empty() {
            return;
        }
        entries.append(&mut self.queued);
        self.queued = entries;
    }
}

#[derive(Default)]
struct BatchSelectionPlan {
    selected_indices: BTreeSet<usize>,
    skipped_prs: Vec<SkippedPrPreview>,
    barrier_pr: Option<u64>,
    reordered_count: u64,
}

fn bisect_entries_fifo(bisect: BisectState) -> Vec<MergeTrainEntry> {
    let mut all = match bisect.phase {
        BisectPhase::ProbingLeft { mut left, right } => {
            left.extend(right);
            left
        }
        BisectPhase::ProbingRight { right } => right,
        BisectPhase::PairProbeFirst { first, second } => vec![first, second],
        BisectPhase::PairProbeSecond { first, second, .. } => vec![first, second],
    };
    all.extend(bisect.deferred);
    all
}

fn is_forbidden_main_branch(branch: &str) -> bool {
    const REFS_HEADS_PREFIX: &[u8] = b"refs/heads/";
    let normalized = match branch.as_bytes().get(..REFS_HEADS_PREFIX.len()) {
        Some(prefix) if prefix.eq_ignore_ascii_case(REFS_HEADS_PREFIX) => {
            branch.get(REFS_HEADS_PREFIX.len()..).unwrap_or(branch)
        }
        _ => branch,
    };
    FORBIDDEN_MAIN_BRANCHES
        .iter()
        .any(|forbidden| normalized.eq_ignore_ascii_case(forbidden))
}

fn validate_actor(actor: &str) -> Result<(), MergeTrainError> {
    if actor.trim().is_empty() {
        return Err(MergeTrainError::EmptyActor);
    }
    if actor.len() > MAX_IDENT_BYTES || actor.chars().any(char::is_control) {
        return Err(MergeTrainError::InvalidInput {
            field: "actor".to_string(),
            reason: format!("actor must be <= {MAX_IDENT_BYTES} bytes without control chars"),
        });
    }
    Ok(())
}

fn validate_reason(reason: &str) -> Result<(), MergeTrainError> {
    if reason.len() > MAX_REASON_BYTES {
        return Err(MergeTrainError::ReasonTooLong {
            len: reason.len(),
            max: MAX_REASON_BYTES,
        });
    }
    if reason.chars().any(|ch| ch.is_control() && ch != '\n') {
        return Err(MergeTrainError::InvalidInput {
            field: "reason".to_string(),
            reason: "reason contains forbidden control characters".to_string(),
        });
    }
    Ok(())
}

fn validate_ident(field: &str, value: &str) -> Result<(), MergeTrainError> {
    if value.trim().is_empty() || value.len() > MAX_IDENT_BYTES {
        return Err(MergeTrainError::InvalidInput {
            field: field.to_string(),
            reason: format!("must be non-empty and <= {MAX_IDENT_BYTES} bytes"),
        });
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(MergeTrainError::InvalidInput {
            field: field.to_string(),
            reason: "must not contain whitespace or control characters".to_string(),
        });
    }
    Ok(())
}

fn validate_regenerator_id(id: &str) -> Result<(), MergeTrainError> {
    if id.is_empty() || id.len() > MAX_IDENT_BYTES {
        return Err(MergeTrainError::InvalidPolicy {
            field: "regenerator_id".to_string(),
            reason: format!("must be non-empty and <= {MAX_IDENT_BYTES} bytes"),
        });
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(MergeTrainError::InvalidPolicy {
            field: "regenerator_id".to_string(),
            reason: "must contain only ASCII [A-Za-z0-9._-] (never shell commands)".to_string(),
        });
    }
    Ok(())
}

fn validate_repo_path(field: &str, path: &str) -> Result<(), MergeTrainError> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(MergeTrainError::InvalidPolicy {
            field: field.to_string(),
            reason: format!("path must be non-empty and <= {MAX_PATH_BYTES} bytes"),
        });
    }
    if path.starts_with('/')
        || path.contains('\0')
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return Err(MergeTrainError::InvalidPolicy {
            field: field.to_string(),
            reason: "path must be a normalized repository-relative POSIX path".to_string(),
        });
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(MergeTrainError::InvalidPolicy {
                field: field.to_string(),
                reason: "path must not contain empty, '.' or '..' segments".to_string(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> MergeTrainState {
        let Ok(state) = MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-sha-000",
            MergeTrainPolicy::default(),
        ) else {
            unreachable!("valid default test state");
        };
        state
    }

    fn enqueue_cmd(pr: u64, enqueued_at_ms: u64) -> MergeTrainCommand {
        MergeTrainCommand::Enqueue {
            pr_number: pr,
            repository: "OnixResearch/kiln".to_string(),
            target_branch: "dev".to_string(),
            head_sha: format!("head-sha-{pr}"),
            change_id: Some(format!("chg-{pr}")),
            author: format!("alice-{pr}"),
            reviewed: true,
            last_green_ms: Some(enqueued_at_ms.saturating_sub(1_000)),
            enqueued_at_ms,
        }
    }

    fn must_ok<T>(res: Result<T, MergeTrainError>) -> T {
        match res {
            Ok(v) => v,
            Err(err) => unreachable!("unexpected error: {err}"),
        }
    }

    fn must_some<T>(opt: Option<T>) -> T {
        match opt {
            Some(v) => v,
            None => unreachable!("expected Some value"),
        }
    }

    // -------------------------------------------------------------------------
    // Policy & admission tests (positive + negative)
    // -------------------------------------------------------------------------

    #[test]
    fn default_policy_allows_dev_and_forbids_main_and_master() {
        let policy = MergeTrainPolicy::default();
        assert!(policy.validate().is_ok());
        assert!(policy.check_target_branch("dev").is_ok());
        assert_eq!(
            policy.check_target_branch("main"),
            Err(MergeTrainError::TargetBranchForbidden {
                target_branch: "main".to_string()
            })
        );
        assert_eq!(
            policy.check_target_branch("master"),
            Err(MergeTrainError::TargetBranchForbidden {
                target_branch: "master".to_string()
            })
        );
        assert_eq!(
            policy.check_target_branch("MAIN"),
            Err(MergeTrainError::TargetBranchForbidden {
                target_branch: "MAIN".to_string()
            })
        );
        assert_eq!(
            policy.check_target_branch("release"),
            Err(MergeTrainError::TargetBranchForbidden {
                target_branch: "release".to_string()
            })
        );
    }

    #[test]
    fn policy_validation_rejects_main_even_if_in_allowed_targets() {
        let mut policy = MergeTrainPolicy::default();
        policy.allowed_targets.insert("main".to_string());
        assert_eq!(
            policy.validate(),
            Err(MergeTrainError::TargetBranchForbidden {
                target_branch: "main".to_string()
            })
        );
    }

    #[test]
    fn policy_validation_rejects_out_of_bounds_limits() {
        let p1 = MergeTrainPolicy {
            max_batch_size: 0,
            ..Default::default()
        };
        assert!(matches!(
            p1.validate(),
            Err(MergeTrainError::InvalidPolicy { .. })
        ));

        let p2 = MergeTrainPolicy {
            max_batch_size: MAX_BATCH_SIZE_CEILING + 1,
            ..Default::default()
        };
        assert!(matches!(
            p2.validate(),
            Err(MergeTrainError::InvalidPolicy { .. })
        ));

        let p3 = MergeTrainPolicy {
            max_train_entries: MAX_TRAIN_ENTRIES + 1,
            ..Default::default()
        };
        assert!(matches!(
            p3.validate(),
            Err(MergeTrainError::InvalidPolicy { .. })
        ));

        let p4 = MergeTrainPolicy {
            green_window_ms: 0,
            ..Default::default()
        };
        assert!(matches!(
            p4.validate(),
            Err(MergeTrainError::InvalidPolicy { .. })
        ));

        let mut p5 = MergeTrainPolicy::default();
        p5.allowed_targets.clear();
        assert!(matches!(
            p5.validate(),
            Err(MergeTrainError::InvalidPolicy { .. })
        ));
    }

    #[test]
    fn enqueue_admits_fifo_and_emits_position_comment() {
        let mut state = test_state();
        let out1 = must_ok(state.apply(enqueue_cmd(101, 10_000)));
        assert_eq!(out1.queue_position, Some(1));
        assert_eq!(
            out1.effects,
            vec![MergeTrainEffect::CommentPosition {
                pr_number: 101,
                position: 1,
                queue_len: 1,
            }]
        );

        let out2 = must_ok(state.apply(enqueue_cmd(102, 11_000)));
        assert_eq!(out2.queue_position, Some(2));
        assert_eq!(
            out2.effects,
            vec![MergeTrainEffect::CommentPosition {
                pr_number: 102,
                position: 2,
                queue_len: 2,
            }]
        );
        assert_eq!(state.metrics.enqueued_total, 2);
        assert_eq!(state.queue_position(101), Some(1));
        assert_eq!(state.queue_position(102), Some(2));
    }

    #[test]
    fn enqueue_refuses_main_unreviewed_missing_stale_duplicate_and_full() {
        let mut state = test_state();

        // Main target refused
        let err = state.apply(MergeTrainCommand::Enqueue {
            pr_number: 1,
            repository: "OnixResearch/kiln".to_string(),
            target_branch: "main".to_string(),
            head_sha: "sha1".to_string(),
            change_id: None,
            author: "alice".to_string(),
            reviewed: true,
            last_green_ms: Some(9_000),
            enqueued_at_ms: 10_000,
        });
        assert_eq!(
            err,
            Err(MergeTrainError::TargetBranchForbidden {
                target_branch: "main".to_string()
            })
        );

        // Unreviewed refused
        let err = state.apply(MergeTrainCommand::Enqueue {
            pr_number: 2,
            repository: "OnixResearch/kiln".to_string(),
            target_branch: "dev".to_string(),
            head_sha: "sha2".to_string(),
            change_id: None,
            author: "alice".to_string(),
            reviewed: false,
            last_green_ms: Some(9_000),
            enqueued_at_ms: 10_000,
        });
        assert_eq!(err, Err(MergeTrainError::NotReviewed { pr_number: 2 }));

        // Missing green CI refused
        let err = state.apply(MergeTrainCommand::Enqueue {
            pr_number: 3,
            repository: "OnixResearch/kiln".to_string(),
            target_branch: "dev".to_string(),
            head_sha: "sha3".to_string(),
            change_id: None,
            author: "alice".to_string(),
            reviewed: true,
            last_green_ms: None,
            enqueued_at_ms: 10_000,
        });
        assert_eq!(err, Err(MergeTrainError::MissingGreenCi { pr_number: 3 }));

        // Stale green CI (> 8h) refused
        let err = state.apply(MergeTrainCommand::Enqueue {
            pr_number: 4,
            repository: "OnixResearch/kiln".to_string(),
            target_branch: "dev".to_string(),
            head_sha: "sha4".to_string(),
            change_id: None,
            author: "alice".to_string(),
            reviewed: true,
            last_green_ms: Some(1_000),
            enqueued_at_ms: 1_000 + DEFAULT_GREEN_WINDOW_MS + 1,
        });
        assert_eq!(
            err,
            Err(MergeTrainError::StaleGreenCi {
                pr_number: 4,
                age_ms: DEFAULT_GREEN_WINDOW_MS + 1,
                green_window_ms: DEFAULT_GREEN_WINDOW_MS,
            })
        );

        // Exact boundary (== 8h) admitted
        assert!(
            state
                .apply(MergeTrainCommand::Enqueue {
                    pr_number: 5,
                    repository: "OnixResearch/kiln".to_string(),
                    target_branch: "dev".to_string(),
                    head_sha: "sha5".to_string(),
                    change_id: None,
                    author: "alice".to_string(),
                    reviewed: true,
                    last_green_ms: Some(1_000),
                    enqueued_at_ms: 1_000 + DEFAULT_GREEN_WINDOW_MS,
                })
                .is_ok()
        );

        // Duplicate PR refused
        assert_eq!(
            state.apply(enqueue_cmd(5, 50_000)),
            Err(MergeTrainError::DuplicateEntry { pr_number: 5 })
        );

        // Queue full refused
        let small_policy = MergeTrainPolicy {
            max_train_entries: 2,
            max_batch_size: 2,
            ..Default::default()
        };
        let mut small = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-0",
            small_policy,
        ));
        must_ok(small.apply(enqueue_cmd(10, 10_000)));
        must_ok(small.apply(enqueue_cmd(11, 10_000)));
        assert_eq!(
            small.apply(enqueue_cmd(12, 10_000)),
            Err(MergeTrainError::QueueFull { max_entries: 2 })
        );
    }

    // -------------------------------------------------------------------------
    // PrSynchronized, Dequeue, Pause, Resume, Reorder, TargetMoved
    // -------------------------------------------------------------------------

    #[test]
    fn pr_synchronized_auto_dequeues_on_sha_change_and_ignores_same_sha() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(20, 10_000)));

        // Same SHA is an idempotent no-op
        let noop = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
            pr_number: 20,
            new_head_sha: "head-sha-20".to_string(),
            observed_at_ms: 11_000,
        }));
        assert!(noop.effects.is_empty());
        assert!(state.contains_pr(20));
        assert_eq!(state.metrics.auto_dequeued_sync_total, 0);

        // Changed SHA auto-dequeues and removes label
        let out = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
            pr_number: 20,
            new_head_sha: "head-sha-20-v2".to_string(),
            observed_at_ms: 12_000,
        }));
        assert!(!state.contains_pr(20));
        assert_eq!(state.metrics.auto_dequeued_sync_total, 1);
        assert!(matches!(
            out.effects.as_slice(),
            [MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 20, .. }]
        ));

        // Synchronize for unknown PR is a no-op
        let unknown = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
            pr_number: 999,
            new_head_sha: "whatever".to_string(),
            observed_at_ms: 13_000,
        }));
        assert!(unknown.effects.is_empty());
    }

    #[test]
    fn operator_controls_require_actor_and_validate_bounds() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(1, 10_000)));
        must_ok(state.apply(enqueue_cmd(2, 10_000)));
        must_ok(state.apply(enqueue_cmd(3, 10_000)));

        // Empty actor refused everywhere
        assert_eq!(
            state.apply(MergeTrainCommand::Pause {
                actor: "   ".to_string(),
                reason: "maint".to_string(),
                at_ms: 15_000,
            }),
            Err(MergeTrainError::EmptyActor)
        );
        assert_eq!(
            state.apply(MergeTrainCommand::Resume {
                actor: String::new(),
                at_ms: 15_000,
            }),
            Err(MergeTrainError::EmptyActor)
        );
        assert_eq!(
            state.apply(MergeTrainCommand::Reorder {
                pr_number: 3,
                new_position: 1,
                actor: String::new(),
                at_ms: 15_000,
            }),
            Err(MergeTrainError::EmptyActor)
        );
        assert_eq!(
            state.apply(MergeTrainCommand::Dequeue {
                pr_number: 3,
                actor: String::new(),
                reason: "drop".to_string(),
            }),
            Err(MergeTrainError::EmptyActor)
        );

        // Oversized reason refused
        let long_reason = "x".repeat(MAX_REASON_BYTES + 1);
        assert_eq!(
            state.apply(MergeTrainCommand::Pause {
                actor: "wolf".to_string(),
                reason: long_reason,
                at_ms: 15_000,
            }),
            Err(MergeTrainError::ReasonTooLong {
                len: MAX_REASON_BYTES + 1,
                max: MAX_REASON_BYTES,
            })
        );

        // Pause records attribution and blocks planning
        must_ok(state.apply(MergeTrainCommand::Pause {
            actor: "wolf".to_string(),
            reason: "investigating flaky runner".to_string(),
            at_ms: 15_000,
        }));
        assert!(state.paused);
        assert_eq!(state.paused_by.as_deref(), Some("wolf"));
        assert_eq!(
            state.paused_reason.as_deref(),
            Some("investigating flaky runner")
        );
        assert_eq!(
            must_ok(state.plan_next_batch(15_000 + DEFAULT_BATCH_WAIT_MS, true)),
            None
        );

        // Reorder bounds checks
        assert_eq!(
            state.apply(MergeTrainCommand::Reorder {
                pr_number: 3,
                new_position: 0,
                actor: "wolf".to_string(),
                at_ms: 16_000,
            }),
            Err(MergeTrainError::PositionOutOfRange {
                requested: 0,
                len: 3,
            })
        );
        assert_eq!(
            state.apply(MergeTrainCommand::Reorder {
                pr_number: 3,
                new_position: 4,
                actor: "wolf".to_string(),
                at_ms: 16_000,
            }),
            Err(MergeTrainError::PositionOutOfRange {
                requested: 4,
                len: 3,
            })
        );

        // Valid reorder moves PR #3 to front -> [3, 1, 2]
        let reordered = must_ok(state.apply(MergeTrainCommand::Reorder {
            pr_number: 3,
            new_position: 1,
            actor: "wolf".to_string(),
            at_ms: 16_000,
        }));
        assert_eq!(reordered.queue_position, Some(1));
        let order: Vec<u64> = state.queued.iter().map(|e| e.pr_number).collect();
        assert_eq!(order, vec![3, 1, 2]);

        // Resume clears pause metadata
        must_ok(state.apply(MergeTrainCommand::Resume {
            actor: "britton".to_string(),
            at_ms: 17_000,
        }));
        assert!(!state.paused);
        assert_eq!(state.paused_by, None);
        assert_eq!(state.paused_reason, None);
        assert_eq!(state.last_resumed_by.as_deref(), Some("britton"));

        // Dequeue removes PR #1 and emits label removal
        let dq = must_ok(state.apply(MergeTrainCommand::Dequeue {
            pr_number: 1,
            actor: "britton".to_string(),
            reason: "needs rebase".to_string(),
        }));
        assert!(matches!(
            dq.effects.as_slice(),
            [MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 1, .. }]
        ));
        let order: Vec<u64> = state.queued.iter().map(|e| e.pr_number).collect();
        assert_eq!(order, vec![3, 2]);
    }

    #[test]
    fn target_moved_invalidates_inflight_batch_and_replans_without_losing_entries() {
        let mut state = test_state();
        for pr in 1..=6 {
            must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr)));
        }

        // Batch of 5 launches on base-sha-000; PR #6 stays queued
        let (batch1, _) = must_some(must_ok(state.plan_next_batch(20_000, false)));
        assert_eq!(batch1.pr_numbers(), vec![1, 2, 3, 4, 5]);
        assert_eq!(batch1.base_sha, "base-sha-000");
        assert_eq!(state.queued.len(), 1);

        // Urgent direct push moves dev to base-sha-999
        let moved = must_ok(state.apply(MergeTrainCommand::TargetMoved {
            target_branch: "dev".to_string(),
            new_base_sha: "base-sha-999".to_string(),
            observed_at_ms: 25_000,
        }));
        assert_eq!(state.metrics.target_drift_invalidations_total, 1);
        assert_eq!(state.target_base_sha.as_deref(), Some("base-sha-999"));

        // Old batch cancelled, new batch planned on base-sha-999 with exact same FIFO [1..=5]
        let batch2 = must_some(moved.planned_batch);
        assert_ne!(batch2.batch_id, batch1.batch_id);
        assert_eq!(batch2.base_sha, "base-sha-999");
        assert_eq!(batch2.pr_numbers(), vec![1, 2, 3, 4, 5]);
        assert_eq!(state.queued.len(), 1);
        assert_eq!(state.queued.first().map(|e| e.pr_number), Some(6));
        assert!(matches!(
            moved.effects.as_slice(),
            [
                MergeTrainEffect::CancelBatchCi { batch_id, .. },
                MergeTrainEffect::RunBatchCi { .. }
            ] if *batch_id == batch1.batch_id
        ));

        // Stale CI result for old batch1 is refused with BatchNotFound
        assert_eq!(
            state.record_batch_ci_result(BatchCiResult::Passed {
                batch_id: batch1.batch_id.clone(),
                tested_base_sha: "base-sha-000".to_string(),
                landed_sha: "stale-landed".to_string(),
                completed_at_ms: 30_000,
                conflict_iterations: 0,
            }),
            Err(MergeTrainError::BatchNotFound {
                batch_id: batch1.batch_id,
            })
        );
        // Stale base SHA on active batch2 is refused with StaleBatchBase
        assert_eq!(
            state.record_batch_ci_result(BatchCiResult::Passed {
                batch_id: batch2.batch_id,
                tested_base_sha: "base-sha-000".to_string(),
                landed_sha: "stale-landed".to_string(),
                completed_at_ms: 30_000,
                conflict_iterations: 0,
            }),
            Err(MergeTrainError::StaleBatchBase {
                expected_base_sha: "base-sha-999".to_string(),
                observed_base_sha: "base-sha-000".to_string(),
            })
        );

        // Idempotent TargetMoved with identical SHA is a no-op
        let idem = must_ok(state.apply(MergeTrainCommand::TargetMoved {
            target_branch: "dev".to_string(),
            new_base_sha: "base-sha-999".to_string(),
            observed_at_ms: 31_000,
        }));
        assert!(idem.effects.is_empty());
        assert_eq!(state.metrics.target_drift_invalidations_total, 1);

        // TargetMoved for forbidden branch refused
        assert_eq!(
            state.apply(MergeTrainCommand::TargetMoved {
                target_branch: "main".to_string(),
                new_base_sha: "base-sha-main".to_string(),
                observed_at_ms: 32_000,
            }),
            Err(MergeTrainError::TargetBranchForbidden {
                target_branch: "main".to_string(),
            })
        );
    }

    // -------------------------------------------------------------------------
    // Conflict triage tests (positive + negative)
    // -------------------------------------------------------------------------

    #[test]
    fn classify_conflicts_handles_clean_mechanical_mixed_and_invalid() {
        let allowlist = must_ok(MechanicalAllowlist::new(vec![
            AllowlistRule {
                matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
                regenerator_id: "cargo-lock".to_string(),
            },
            AllowlistRule {
                matcher: PathMatchRule::GlobSuffix("*.snap".to_string()),
                regenerator_id: "insta-snapshots".to_string(),
            },
            AllowlistRule {
                matcher: PathMatchRule::Prefix("generated".to_string()),
                regenerator_id: "codegen".to_string(),
            },
        ]));

        // Empty -> Clean
        assert_eq!(
            must_ok(classify_conflicts(&allowlist, &[])),
            ConflictTriage::Clean
        );

        // All allowlisted -> MechanicalRegenerable
        let mech = must_ok(classify_conflicts(
            &allowlist,
            &[
                ConflictLocation {
                    path: "Cargo.lock".to_string(),
                    line: Some(42),
                },
                ConflictLocation {
                    path: "Cargo.lock".to_string(),
                    line: Some(99),
                },
                ConflictLocation {
                    path: "generated/schema.json".to_string(),
                    line: None,
                },
                ConflictLocation {
                    path: "tests/foo.snap".to_string(),
                    line: Some(12),
                },
            ],
        ));
        let expected_regens: BTreeSet<String> = ["cargo-lock", "codegen", "insta-snapshots"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            mech,
            ConflictTriage::MechanicalRegenerable {
                regenerator_ids: expected_regens,
                paths: vec![
                    "Cargo.lock".to_string(),
                    "generated/schema.json".to_string(),
                    "tests/foo.snap".to_string(),
                ],
            }
        );

        // Even ONE non-mechanical file (or prefix-boundary decoy "generated_notes.rs") -> LogicKickback!
        let mixed = vec![
            ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(10),
            },
            ConflictLocation {
                path: "generated_notes.rs".to_string(),
                line: Some(5),
            },
        ];
        assert_eq!(
            must_ok(classify_conflicts(&allowlist, &mixed)),
            ConflictTriage::LogicKickback { locations: mixed }
        );

        // Traversal path refused
        assert_eq!(
            classify_conflicts(
                &allowlist,
                &[ConflictLocation {
                    path: "../Cargo.lock".to_string(),
                    line: Some(1),
                }]
            ),
            Err(MergeTrainError::InvalidConflictPath {
                path: "../Cargo.lock".to_string()
            })
        );

        // Shell command smuggling in regenerator_id refused
        let shell_smuggle = MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo generate-lockfile && rm -rf /".to_string(),
        }]);
        assert!(matches!(
            shell_smuggle,
            Err(MergeTrainError::InvalidPolicy { .. })
        ));

        // Wildcard-all "*" refused
        let wildcard_all = MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::GlobSuffix("*".to_string()),
            regenerator_id: "all".to_string(),
        }]);
        assert!(matches!(
            wildcard_all,
            Err(MergeTrainError::InvalidPolicy { .. })
        ));
    }

    #[test]
    fn report_batch_conflicts_emits_regenerators_and_enforces_iteration_cap() {
        let policy = MergeTrainPolicy {
            max_conflict_iterations: 2,
            mechanical_allowlist: must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
                matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
                regenerator_id: "cargo-lock".to_string(),
            }])),
            ..Default::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-0",
            policy,
        ));
        must_ok(state.apply(enqueue_cmd(10, 1_000)));
        must_ok(state.apply(enqueue_cmd(11, 2_000)));
        let (batch, _) = must_some(must_ok(state.plan_next_batch(3_000, true)));

        // Iteration 1 & 2 succeed with RunMechanicalRegenerators
        for _ in 0..2 {
            let out = must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
                batch_id: batch.batch_id.clone(),
                pr_number: 11,
                locations: vec![ConflictLocation {
                    path: "Cargo.lock".to_string(),
                    line: Some(12),
                }],
                observed_at_ms: 4_000,
            }));
            assert!(matches!(
                out.effects.as_slice(),
                [MergeTrainEffect::RunMechanicalRegenerators { .. }]
            ));
        }
        assert_eq!(state.metrics.mechanical_autofix_total, 2);

        // Iteration 3 exceeds cap -> ejects PR #11 and restores PR #10
        let cap_out = must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
            batch_id: batch.batch_id,
            pr_number: 11,
            locations: vec![ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(12),
            }],
            observed_at_ms: 5_000,
        }));
        assert!(cap_out.effects.iter().any(|e| matches!(
            e,
            MergeTrainEffect::EjectCulprit {
                pr_number: 11,
                reason: EjectionReason::ConflictIterationLimitExceeded,
                ..
            }
        )));
        assert!(!state.contains_pr(11));
        assert_eq!(state.queue_position(10), Some(1));
        assert_eq!(state.metrics.logic_kickback_total, 1);
    }

    // -------------------------------------------------------------------------
    // Batching & Binary-Split Culprit Bisection tests
    // -------------------------------------------------------------------------

    #[test]
    fn batch_plans_on_wait_window_and_lands_cleanly() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(1, 10_000)));
        must_ok(state.apply(enqueue_cmd(2, 20_000)));

        // Before batch_wait_ms and below max_batch_size -> nothing planned
        assert_eq!(
            must_ok(state.plan_next_batch(10_000 + DEFAULT_BATCH_WAIT_MS - 1, false)),
            None
        );

        // At batch_wait_ms -> plans partial batch [1, 2]
        let (batch, effects) = must_some(must_ok(
            state.plan_next_batch(10_000 + DEFAULT_BATCH_WAIT_MS, false),
        ));
        assert_eq!(batch.pr_numbers(), vec![1, 2]);
        assert_eq!(effects.len(), 1);
        assert_eq!(state.metrics.batch_ci_runs_total, 1);

        // Pass advances dev and records wait metrics
        let pass_time = 10_000 + DEFAULT_BATCH_WAIT_MS + 5_000;
        let pass_effects = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "landed-sha-001".to_string(),
            completed_at_ms: pass_time,
            conflict_iterations: 1,
        }));
        assert_eq!(
            pass_effects,
            vec![MergeTrainEffect::FastForwardAndMarkMerged {
                target_branch: "dev".to_string(),
                expected_base_sha: "base-sha-000".to_string(),
                landed_sha: "landed-sha-001".to_string(),
                pr_numbers: vec![1, 2],
            }]
        );
        assert_eq!(state.target_base_sha.as_deref(), Some("landed-sha-001"));
        assert_eq!(state.metrics.landed_total, 2);
        assert_eq!(state.metrics.conflict_iterations_total, 1);
        assert_eq!(
            state.metrics.total_wait_ms,
            (pass_time - 10_000) + (pass_time - 20_000)
        );
    }

    #[test]
    fn bisect_single_entry_batch_ejects_culprit_directly() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(42, 10_000)));
        let (batch, _) = must_some(must_ok(state.plan_next_batch(15_000, true)));

        let effects = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            reason: Some("unit test failure".to_string()),
            completed_at_ms: 20_000,
        }));
        assert_eq!(
            effects,
            vec![
                MergeTrainEffect::EjectCulprit {
                    pr_number: 42,
                    reason: EjectionReason::SingleCulprit,
                    details: "unit test failure".to_string(),
                },
                MergeTrainEffect::RemoveMergeTrainLabel {
                    pr_number: 42,
                    reason: "unit test failure".to_string(),
                },
            ]
        );
        assert!(!state.contains_pr(42));
        assert_eq!(state.metrics.bisect_ejected_total, 1);
        assert_eq!(state.metrics.interacting_pair_ejected_total, 0);
    }

    #[test]
    fn bisect_four_prs_isolates_single_culprit_in_right_half_and_lands_clean_prs() {
        let mut state = test_state();
        for pr in 1..=4 {
            must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
        }
        let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));
        assert_eq!(batch.pr_numbers(), vec![1, 2, 3, 4]);

        // Full batch [1, 2, 3, 4] fails (PR #3 is broken) -> probes left [1, 2]
        let eff1 = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            reason: None,
            completed_at_ms: 11_000,
        }));
        assert_eq!(eff1.len(), 1);
        let probe_left = must_some(state.active_batch.clone());
        assert!(probe_left.is_bisect_probe);
        assert_eq!(probe_left.pr_numbers(), vec![1, 2]);

        // Left [1, 2] passes -> lands [1, 2] onto sha-12, starts probe right [3, 4] on sha-12
        let eff2 = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: probe_left.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "sha-12".to_string(),
            completed_at_ms: 12_000,
            conflict_iterations: 0,
        }));
        assert!(matches!(
            eff2.first(),
            Some(MergeTrainEffect::FastForwardAndMarkMerged { pr_numbers, .. })
                if *pr_numbers == vec![1, 2]
        ));
        let probe_right = must_some(state.active_batch.clone());
        assert_eq!(probe_right.base_sha, "sha-12");
        assert_eq!(probe_right.pr_numbers(), vec![3, 4]);

        // Right [3, 4] fails -> enters pair probe, starts [3] on sha-12
        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: probe_right.batch_id,
            tested_base_sha: "sha-12".to_string(),
            reason: None,
            completed_at_ms: 13_000,
        }));
        let probe_3 = must_some(state.active_batch.clone());
        assert_eq!(probe_3.pr_numbers(), vec![3]);

        // [3] fails individually -> ejects #3, re-queues #4 cleanly!
        let eff4 = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: probe_3.batch_id,
            tested_base_sha: "sha-12".to_string(),
            reason: Some("pr 3 broken".to_string()),
            completed_at_ms: 14_000,
        }));
        assert!(eff4.iter().any(|e| matches!(
            e,
            MergeTrainEffect::EjectCulprit {
                pr_number: 3,
                reason: EjectionReason::SingleCulprit,
                ..
            }
        )));
        assert!(state.bisect.is_none());
        assert!(state.active_batch.is_none());
        assert_eq!(state.queue_position(4), Some(1));
        assert_eq!(state.metrics.landed_total, 2);
        assert_eq!(state.metrics.bisect_ejected_total, 1);
        assert_eq!(state.metrics.interacting_pair_ejected_total, 0);

        // PR #4 now plans and lands cleanly on sha-12
        let (batch_4, _) = must_some(must_ok(state.plan_next_batch(15_000, true)));
        assert_eq!(batch_4.base_sha, "sha-12");
        assert_eq!(batch_4.pr_numbers(), vec![4]);
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: batch_4.batch_id,
            tested_base_sha: "sha-12".to_string(),
            landed_sha: "sha-124".to_string(),
            completed_at_ms: 16_000,
            conflict_iterations: 0,
        }));
        assert_eq!(state.metrics.landed_total, 3);
        assert_eq!(state.target_base_sha.as_deref(), Some("sha-124"));
    }

    #[test]
    fn bisect_detects_interacting_pair_and_lands_earlier_pr_cleanly() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(10, 1_000)));
        must_ok(state.apply(enqueue_cmd(11, 2_000)));
        must_ok(state.apply(enqueue_cmd(12, 3_000)));

        // Force a 2-PR batch [10, 11] while #12 waits in queue
        state.policy.max_batch_size = 2;
        let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, false)));
        assert_eq!(batch.pr_numbers(), vec![10, 11]);

        // [10, 11] fails together -> probes [10] individually on base-sha-000
        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            reason: None,
            completed_at_ms: 11_000,
        }));
        let probe_10 = must_some(state.active_batch.clone());
        assert_eq!(probe_10.pr_numbers(), vec![10]);

        // [10] passes individually -> holds sha-10 and probes [11] on same base-sha-000
        let eff_p10 = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: probe_10.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "sha-10".to_string(),
            completed_at_ms: 12_000,
            conflict_iterations: 0,
        }));
        assert!(matches!(
            eff_p10.as_slice(),
            [MergeTrainEffect::RunBatchCi { batch }] if batch.pr_numbers() == vec![11]
        ));
        let probe_11 = must_some(state.active_batch.clone());
        assert_eq!(probe_11.base_sha, "base-sha-000");

        // [11] ALSO passes individually -> interacting pair {10, 11}!
        // Ejects later PR #11 and lands earlier PR #10 cleanly.
        let eff_p11 = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: probe_11.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "sha-11".to_string(),
            completed_at_ms: 13_000,
            conflict_iterations: 0,
        }));
        assert!(eff_p11.iter().any(|e| matches!(
            e,
            MergeTrainEffect::EjectCulprit {
                pr_number: 11,
                reason: EjectionReason::InteractingPair { partner_pr: 10 },
                ..
            }
        )));
        assert!(eff_p11.iter().any(|e| matches!(
            e,
            MergeTrainEffect::FastForwardAndMarkMerged {
                expected_base_sha,
                landed_sha,
                pr_numbers,
                ..
            } if expected_base_sha == "base-sha-000"
                && landed_sha == "sha-10"
                && *pr_numbers == vec![10]
        )));
        assert_eq!(state.target_base_sha.as_deref(), Some("sha-10"));
        assert_eq!(state.metrics.landed_total, 1);
        assert_eq!(state.metrics.bisect_ejected_total, 1);
        assert_eq!(state.metrics.interacting_pair_ejected_total, 1);
        assert!(!state.contains_pr(10));
        assert!(!state.contains_pr(11));
        assert_eq!(state.queue_position(12), Some(1));
    }

    #[test]
    fn bisect_pair_second_fails_ejects_second_as_single_culprit_and_lands_first() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(20, 1_000)));
        must_ok(state.apply(enqueue_cmd(21, 2_000)));
        let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));

        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            reason: None,
            completed_at_ms: 11_000,
        }));
        let probe_20 = must_some(state.active_batch.clone());
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: probe_20.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "sha-20".to_string(),
            completed_at_ms: 12_000,
            conflict_iterations: 0,
        }));
        let probe_21 = must_some(state.active_batch.clone());
        let eff = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: probe_21.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            reason: Some("21 fails solo".to_string()),
            completed_at_ms: 13_000,
        }));

        assert!(eff.iter().any(|e| matches!(
            e,
            MergeTrainEffect::EjectCulprit {
                pr_number: 21,
                reason: EjectionReason::SingleCulprit,
                ..
            }
        )));
        assert!(eff.iter().any(|e| matches!(
            e,
            MergeTrainEffect::FastForwardAndMarkMerged { pr_numbers, landed_sha, .. }
                if *pr_numbers == vec![20] && landed_sha == "sha-20"
        )));
        assert_eq!(state.metrics.bisect_ejected_total, 1);
        assert_eq!(state.metrics.interacting_pair_ejected_total, 0);
        assert_eq!(state.metrics.landed_total, 1);
    }

    #[test]
    fn state_and_status_roundtrip_serde_json_deterministically() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(7, 5_000)));
        must_ok(state.apply(enqueue_cmd(8, 6_000)));
        must_ok(state.apply(MergeTrainCommand::Pause {
            actor: "wolf".to_string(),
            reason: "deploy window".to_string(),
            at_ms: 7_000,
        }));

        let Ok(json) = serde_json::to_string(&state) else {
            unreachable!("state serializes to JSON");
        };
        let Ok(decoded): Result<MergeTrainState, _> = serde_json::from_str(&json) else {
            unreachable!("state deserializes from JSON");
        };
        assert_eq!(state, decoded);

        let status = state.status();
        assert!(status.paused);
        assert_eq!(status.queue.len(), 2);
        assert_eq!(status.queue.first().map(|q| q.position), Some(1));
        assert_eq!(status.queue.get(1).map(|q| q.position), Some(2));
        assert!(serde_json::to_string(&status).is_ok());
    }

    #[test]
    fn compute_batch_id_is_deterministic_and_sensitive_to_inputs() {
        let entry1 = MergeTrainEntry {
            pr_number: 1,
            repository: "OnixResearch/kiln".to_string(),
            target_branch: "dev".to_string(),
            head_sha: "sha-a".to_string(),
            change_id: None,
            author: "alice".to_string(),
            reviewed: true,
            last_green_ms: 900,
            enqueued_at_ms: 1_000,
            touched_paths: Vec::new(),
            fifo_skips: 0,
        };
        let id1 = compute_batch_id(
            "OnixResearch/kiln",
            "dev",
            "base-1",
            core::slice::from_ref(&entry1),
            1,
        );
        let id2 = compute_batch_id(
            "OnixResearch/kiln",
            "dev",
            "base-1",
            core::slice::from_ref(&entry1),
            1,
        );
        let id_diff_base = compute_batch_id(
            "OnixResearch/kiln",
            "dev",
            "base-2",
            core::slice::from_ref(&entry1),
            1,
        );
        let id_diff_seq = compute_batch_id(
            "OnixResearch/kiln",
            "dev",
            "base-1",
            core::slice::from_ref(&entry1),
            2,
        );

        assert_eq!(id1, id2);
        assert_ne!(id1, id_diff_base);
        assert_ne!(id1, id_diff_seq);
        assert!(id1.as_str().starts_with("mtb-"));
    }

    #[test]
    fn pr_synchronized_while_inflight_cancels_batch_and_preserves_siblings() {
        let mut state = test_state();
        for pr in 1..=3 {
            must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
        }
        let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));
        assert_eq!(batch.pr_numbers(), vec![1, 2, 3]);

        let out = must_ok(state.apply(MergeTrainCommand::PrSynchronized {
            pr_number: 2,
            new_head_sha: "head-sha-2-updated".to_string(),
            observed_at_ms: 11_000,
        }));
        assert!(out.effects.iter().any(|e| matches!(
            e,
            MergeTrainEffect::CancelBatchCi { batch_id, .. } if *batch_id == batch.batch_id
        )));
        assert!(out.effects.iter().any(|e| matches!(
            e,
            MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 2, .. }
        )));
        assert!(state.active_batch.is_none());
        let remaining: Vec<u64> = state.queued.iter().map(|e| e.pr_number).collect();
        assert_eq!(remaining, vec![1, 3]);
        assert_eq!(state.metrics.auto_dequeued_sync_total, 1);
    }

    #[test]
    fn report_batch_conflicts_mixed_logic_conflict_kicks_back_and_unwinds() {
        let policy = MergeTrainPolicy {
            mechanical_allowlist: must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
                matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
                regenerator_id: "cargo-lock".to_string(),
            }])),
            ..Default::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-0",
            policy,
        ));
        must_ok(state.apply(enqueue_cmd(30, 1_000)));
        must_ok(state.apply(enqueue_cmd(31, 2_000)));
        let (batch, _) = must_some(must_ok(state.plan_next_batch(3_000, true)));

        let out = must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
            batch_id: batch.batch_id.clone(),
            pr_number: 31,
            locations: vec![
                ConflictLocation {
                    path: "Cargo.lock".to_string(),
                    line: Some(15),
                },
                ConflictLocation {
                    path: "src/lib.rs".to_string(),
                    line: Some(88),
                },
            ],
            observed_at_ms: 4_000,
        }));
        assert!(out.effects.iter().any(|e| matches!(
            e,
            MergeTrainEffect::CancelBatchCi { batch_id, .. } if *batch_id == batch.batch_id
        )));
        assert!(out.effects.iter().any(|e| matches!(
            e,
            MergeTrainEffect::KickbackConflict { pr_number: 31, locations, .. }
                if locations.len() == 2
        )));
        assert!(out.effects.iter().any(|e| matches!(
            e,
            MergeTrainEffect::RemoveMergeTrainLabel { pr_number: 31, .. }
        )));
        assert!(!state.contains_pr(31));
        assert_eq!(state.queue_position(30), Some(1));
        assert_eq!(state.metrics.logic_kickback_total, 1);
        assert_eq!(state.metrics.mechanical_autofix_total, 0);
    }

    #[test]
    fn report_batch_conflicts_does_not_double_count_iterations_on_pass() {
        let policy = MergeTrainPolicy {
            mechanical_allowlist: must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
                matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
                regenerator_id: "cargo-lock".to_string(),
            }])),
            ..Default::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-0",
            policy,
        ));
        must_ok(state.apply(enqueue_cmd(50, 1_000)));
        let (batch, _) = must_some(must_ok(state.plan_next_batch(2_000, true)));

        must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
            batch_id: batch.batch_id.clone(),
            pr_number: 50,
            locations: vec![ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(5),
            }],
            observed_at_ms: 3_000,
        }));
        assert_eq!(state.metrics.conflict_iterations_total, 1);

        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-0".to_string(),
            landed_sha: "sha-50".to_string(),
            completed_at_ms: 4_000,
            conflict_iterations: 1,
        }));
        assert_eq!(state.metrics.conflict_iterations_total, 1);
        assert_eq!(state.metrics.mechanical_autofix_total, 1);
    }

    #[test]
    fn bisect_five_prs_finds_interacting_pair_at_tail() {
        let mut state = test_state();
        for pr in 1..=5 {
            must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
        }
        let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, false)));
        assert_eq!(batch.pr_numbers(), vec![1, 2, 3, 4, 5]);

        // Fail [1, 2, 3, 4, 5] -> probe left [1, 2]
        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            reason: None,
            completed_at_ms: 11_000,
        }));
        let p12 = must_some(state.active_batch.clone());
        assert_eq!(p12.pr_numbers(), vec![1, 2]);

        // Pass [1, 2] -> lands [1, 2], probes right [3, 4, 5] on sha-12
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: p12.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            landed_sha: "sha-12".to_string(),
            completed_at_ms: 12_000,
            conflict_iterations: 0,
        }));
        let p345 = must_some(state.active_batch.clone());
        assert_eq!(p345.pr_numbers(), vec![3, 4, 5]);
        assert_eq!(p345.base_sha, "sha-12");

        // Fail [3, 4, 5] -> probes left [3] on sha-12
        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: p345.batch_id,
            tested_base_sha: "sha-12".to_string(),
            reason: None,
            completed_at_ms: 13_000,
        }));
        let p3 = must_some(state.active_batch.clone());
        assert_eq!(p3.pr_numbers(), vec![3]);

        // Pass [3] -> lands [3], probes right [4, 5] on sha-123
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: p3.batch_id,
            tested_base_sha: "sha-12".to_string(),
            landed_sha: "sha-123".to_string(),
            completed_at_ms: 14_000,
            conflict_iterations: 0,
        }));
        let p45 = must_some(state.active_batch.clone());
        assert_eq!(p45.pr_numbers(), vec![4, 5]);

        // Fail [4, 5] -> PairProbeFirst [4] on sha-123
        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: p45.batch_id,
            tested_base_sha: "sha-123".to_string(),
            reason: None,
            completed_at_ms: 15_000,
        }));
        let p4 = must_some(state.active_batch.clone());
        assert_eq!(p4.pr_numbers(), vec![4]);

        // Pass [4] -> PairProbeSecond [5] on sha-123
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: p4.batch_id,
            tested_base_sha: "sha-123".to_string(),
            landed_sha: "sha-1234".to_string(),
            completed_at_ms: 16_000,
            conflict_iterations: 0,
        }));
        let p5 = must_some(state.active_batch.clone());
        assert_eq!(p5.pr_numbers(), vec![5]);

        // Pass [5] -> ejects #5 as interacting pair with #4, lands #4
        let eff = must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: p5.batch_id,
            tested_base_sha: "sha-123".to_string(),
            landed_sha: "sha-1235".to_string(),
            completed_at_ms: 17_000,
            conflict_iterations: 0,
        }));
        assert!(eff.iter().any(|e| matches!(
            e,
            MergeTrainEffect::EjectCulprit {
                pr_number: 5,
                reason: EjectionReason::InteractingPair { partner_pr: 4 },
                ..
            }
        )));
        assert_eq!(state.target_base_sha.as_deref(), Some("sha-1234"));
        assert_eq!(state.metrics.landed_total, 4);
        assert_eq!(state.metrics.bisect_ejected_total, 1);
        assert_eq!(state.metrics.interacting_pair_ejected_total, 1);
        assert!(state.bisect.is_none());
        assert!(state.active_batch.is_none());
        assert!(state.queued.is_empty());
    }

    #[test]
    fn pause_during_bisection_defers_next_probe_until_resumed() {
        let mut state = test_state();
        for pr in 1..=4 {
            must_ok(state.apply(enqueue_cmd(pr, 1_000 * pr)));
        }
        let (batch, _) = must_some(must_ok(state.plan_next_batch(10_000, true)));

        // Operator pauses while batch is in flight
        must_ok(state.apply(MergeTrainCommand::Pause {
            actor: "wolf".to_string(),
            reason: "runner maintenance".to_string(),
            at_ms: 10_500,
        }));

        // Batch fails while paused: enters bisect state without starting a new CI run
        let eff = must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-sha-000".to_string(),
            reason: None,
            completed_at_ms: 11_000,
        }));
        assert!(eff.is_empty());
        assert!(state.active_batch.is_none());
        assert!(state.bisect.is_some());
        assert_eq!(must_ok(state.plan_next_batch(12_000, false)), None);

        // Resume + plan_next_batch launches the pending left probe [1, 2]
        must_ok(state.apply(MergeTrainCommand::Resume {
            actor: "wolf".to_string(),
            at_ms: 13_000,
        }));
        let (probe, _) = must_some(must_ok(state.plan_next_batch(13_100, false)));
        assert!(probe.is_bisect_probe);
        assert_eq!(probe.pr_numbers(), vec![1, 2]);
    }

    #[test]
    fn failed_command_never_mutates_state() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(1, 10_000)));
        let snapshot = state.clone();

        assert!(state.apply(enqueue_cmd(1, 11_000)).is_err());
        assert_eq!(state, snapshot);

        assert!(
            state
                .apply(MergeTrainCommand::Reorder {
                    pr_number: 1,
                    new_position: 99,
                    actor: "wolf".to_string(),
                    at_ms: 12_000,
                })
                .is_err()
        );
        assert_eq!(state, snapshot);
    }

    const fn const_eq_ascii_ignore_case(mut a: &[u8], mut b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        while let ([ha, ra @ ..], [hb, rb @ ..]) = (a, b) {
            if !ha.eq_ignore_ascii_case(hb) {
                return false;
            }
            a = ra;
            b = rb;
        }
        true
    }

    // Compile-time invariants for merge train bounds and forbidden branch policy.
    const _: () = {
        assert!(MERGE_TRAIN_STATE_VERSION >= 1);
        assert!(MERGE_TRAIN_EVENT_SCHEMA_VERSION >= 1);
        assert!(MAX_TRAIN_ENTRIES > 0);
        assert!(MAX_BATCH_SIZE > 0);
        assert!(MAX_BATCH_SIZE <= MAX_BATCH_SIZE_CEILING);
        assert!(MAX_BATCH_SIZE_CEILING <= MAX_TRAIN_ENTRIES);
        assert!(MAX_TOUCHED_PATHS_PER_ENTRY > 0);
        assert!(DEFAULT_MAX_FIFO_SKIPS <= MAX_FIFO_SKIPS_CEILING);
        assert!(DEFAULT_GREEN_WINDOW_MS > 0);
        assert!(DEFAULT_BATCH_WAIT_MS > 0);
        assert!(DEFAULT_MAX_CONFLICT_ITERATIONS > 0);
        assert!(FORBIDDEN_MAIN_BRANCHES.len() == 2);
        assert!(const_eq_ascii_ignore_case(
            FORBIDDEN_MAIN_BRANCHES[0].as_bytes(),
            b"main"
        ));
        assert!(const_eq_ascii_ignore_case(
            FORBIDDEN_MAIN_BRANCHES[1].as_bytes(),
            b"master"
        ));
        assert!(!const_eq_ascii_ignore_case(
            DEFAULT_TARGET_BRANCH.as_bytes(),
            FORBIDDEN_MAIN_BRANCHES[0].as_bytes()
        ));
        assert!(!const_eq_ascii_ignore_case(
            DEFAULT_TARGET_BRANCH.as_bytes(),
            FORBIDDEN_MAIN_BRANCHES[1].as_bytes()
        ));
    };

    #[test]
    fn invariant_never_admits_main_or_master_across_all_transitions() {
        let forbidden_variants = [
            "main",
            "MAIN",
            "Main",
            "mAiN",
            "master",
            "MASTER",
            "Master",
            "mAsTeR",
            "refs/heads/main",
            "refs/heads/MAIN",
            "REFS/HEADS/main",
            "Refs/Heads/Main",
            "refs/heads/master",
            "refs/heads/MASTER",
            "REFS/HEADS/Master",
        ];

        let state = test_state();
        for variant in forbidden_variants {
            assert!(
                is_forbidden_main_branch(variant),
                "expected {variant:?} to be classified as forbidden"
            );

            // 1. Custom policy with forbid_main_target=true refuses variant in allowed_targets.
            let custom_policy = MergeTrainPolicy {
                allowed_targets: BTreeSet::from([variant.to_string()]),
                forbid_main_target: true,
                ..MergeTrainPolicy::default()
            };
            assert!(
                matches!(
                    custom_policy.validate(),
                    Err(MergeTrainError::TargetBranchForbidden { .. })
                ),
                "policy.validate must reject {variant:?}"
            );
            assert!(
                matches!(
                    MergeTrainPolicy::default().check_target_branch(variant),
                    Err(MergeTrainError::TargetBranchForbidden { .. })
                ),
                "default policy must reject {variant:?}"
            );

            // 2. Constructors refuse variant.
            assert!(
                matches!(
                    MergeTrainState::new(variant, MergeTrainPolicy::default()),
                    Err(MergeTrainError::TargetBranchForbidden { .. })
                ),
                "new must reject {variant:?}"
            );
            assert!(
                matches!(
                    MergeTrainState::with_base(
                        "OnixResearch/kiln",
                        variant,
                        "sha-0",
                        MergeTrainPolicy::default(),
                    ),
                    Err(MergeTrainError::TargetBranchForbidden { .. })
                ),
                "with_base must reject {variant:?}"
            );

            // 3. Enqueue transition refuses variant and leaves state unchanged.
            let mut enqueue_state = state.clone();
            let err = enqueue_state.apply(MergeTrainCommand::Enqueue {
                pr_number: 77,
                repository: "OnixResearch/kiln".to_string(),
                target_branch: variant.to_string(),
                head_sha: "head-77".to_string(),
                change_id: None,
                author: "alice".to_string(),
                reviewed: true,
                last_green_ms: Some(9_000),
                enqueued_at_ms: 10_000,
            });
            assert!(
                matches!(err, Err(MergeTrainError::TargetBranchForbidden { .. })),
                "Enqueue must reject {variant:?}"
            );
            assert_eq!(enqueue_state, state);

            // 4. TargetMoved transition refuses variant and leaves state unchanged.
            let mut move_state = state.clone();
            let err = move_state.apply(MergeTrainCommand::TargetMoved {
                target_branch: variant.to_string(),
                new_base_sha: "sha-999".to_string(),
                observed_at_ms: 10_500,
            });
            assert!(
                matches!(err, Err(MergeTrainError::TargetBranchForbidden { .. })),
                "TargetMoved must reject {variant:?}"
            );
            assert_eq!(move_state, state);
        }

        // Non-forbidden branches must not be false-positived.
        for allowed in [
            "dev",
            "main-feature",
            "masterclass",
            "refs/heads/dev",
            "refs/heads/main-v2",
            "refs/tags/main",
        ] {
            assert!(
                !is_forbidden_main_branch(allowed),
                "{allowed:?} should not be flagged as forbidden main/master"
            );
        }
    }

    #[test]
    fn invariant_queue_positions_strictly_contiguous_and_pause_preserves_queue() {
        let mut state = test_state();
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_rng = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };

        let assert_contiguous_invariants = |st: &MergeTrainState| {
            let status = st.status();
            assert_eq!(status.queue.len(), st.queued.len());
            let mut seen_prs = BTreeSet::new();
            for (idx, view) in status.queue.iter().enumerate() {
                assert_eq!(view.position, idx + 1);
                assert_eq!(st.queue_position(view.entry.pr_number), Some(idx + 1));
                assert!(
                    seen_prs.insert(view.entry.pr_number),
                    "duplicate PR {} in queue",
                    view.entry.pr_number
                );
            }
            assert_eq!(
                status.queue.iter().map(|v| v.position).collect::<Vec<_>>(),
                (1..=st.queued.len()).collect::<Vec<_>>()
            );
        };

        let mut next_pr: u64 = 1;
        let mut now_ms: u64 = 10_000;

        for step in 0..400_u64 {
            now_ms = now_ms.saturating_add(100);
            let op = next_rng() % 7;
            match op {
                // Enqueue
                0 | 1 => {
                    let pr = next_pr;
                    next_pr = next_pr.saturating_add(1);
                    let res = state.apply(enqueue_cmd(pr, now_ms));
                    assert!(
                        res.is_ok(),
                        "enqueue PR {pr} failed at step {step}: {res:?}"
                    );
                }
                // Reorder
                2 => {
                    if !state.queued.is_empty() {
                        let pick = usize::try_from(next_rng()).unwrap_or(0) % state.queued.len();
                        let new_pos =
                            (usize::try_from(next_rng()).unwrap_or(0) % state.queued.len()) + 1;
                        let pr = state.queued.get(pick).map(|e| e.pr_number).unwrap_or(0);
                        let before_set: BTreeSet<u64> =
                            state.queued.iter().map(|e| e.pr_number).collect();
                        let res = state.apply(MergeTrainCommand::Reorder {
                            pr_number: pr,
                            new_position: new_pos,
                            actor: "ops".to_string(),
                            at_ms: now_ms,
                        });
                        assert!(res.is_ok(), "reorder failed at step {step}: {res:?}");
                        let after_set: BTreeSet<u64> =
                            state.queued.iter().map(|e| e.pr_number).collect();
                        assert_eq!(before_set, after_set, "reorder must preserve exact PR set");
                        assert_eq!(state.queue_position(pr), Some(new_pos));
                    }
                }
                // Dequeue
                3 => {
                    if !state.queued.is_empty() {
                        let pick = usize::try_from(next_rng()).unwrap_or(0) % state.queued.len();
                        let pr = state.queued.get(pick).map(|e| e.pr_number).unwrap_or(0);
                        let before_len = state.queued.len();
                        let res = state.apply(MergeTrainCommand::Dequeue {
                            pr_number: pr,
                            actor: "ops".to_string(),
                            reason: "cleanup".to_string(),
                        });
                        assert!(res.is_ok(), "dequeue failed at step {step}: {res:?}");
                        assert_eq!(state.queued.len(), before_len - 1);
                        assert!(!state.contains_pr(pr));
                    }
                }
                // Pause (must NEVER drop queued entries)
                4 => {
                    let before_queue = state.queued.clone();
                    let res = state.apply(MergeTrainCommand::Pause {
                        actor: "ops".to_string(),
                        reason: "freeze".to_string(),
                        at_ms: now_ms,
                    });
                    assert!(res.is_ok(), "pause failed at step {step}: {res:?}");
                    assert!(state.paused);
                    assert_eq!(state.queued, before_queue, "pause dropped queued entries");

                    // Tick and FlushBatch while paused must never drop queued entries.
                    let tick_res = state.apply(MergeTrainCommand::Tick {
                        now_ms: now_ms.saturating_add(DEFAULT_BATCH_WAIT_MS * 2),
                    });
                    assert_eq!(tick_res, Ok(CommandOutcome::default()));
                    assert_eq!(
                        state.queued, before_queue,
                        "tick while paused altered queue"
                    );

                    let flush_res = state.apply(MergeTrainCommand::FlushBatch {
                        actor: "ops".to_string(),
                        at_ms: now_ms,
                    });
                    assert_eq!(flush_res, Err(MergeTrainError::TrainPaused));
                    assert_eq!(
                        state.queued, before_queue,
                        "flush while paused altered queue"
                    );
                }
                // Resume (must preserve exact queued entries and order)
                5 => {
                    let before_queue = state.queued.clone();
                    let res = state.apply(MergeTrainCommand::Resume {
                        actor: "ops".to_string(),
                        at_ms: now_ms,
                    });
                    assert!(res.is_ok(), "resume failed at step {step}: {res:?}");
                    assert!(!state.paused);
                    assert_eq!(state.queued, before_queue, "resume altered queued entries");
                }
                // Invalid reorder bounds must fail atomically without touching queue
                _ => {
                    let before_state = state.clone();
                    let bad_pos = if next_rng().is_multiple_of(2) {
                        0
                    } else {
                        state.queued.len().saturating_add(1)
                    };
                    let err = state.apply(MergeTrainCommand::Reorder {
                        pr_number: state.queued.first().map(|e| e.pr_number).unwrap_or(1),
                        new_position: bad_pos,
                        actor: "ops".to_string(),
                        at_ms: now_ms,
                    });
                    assert!(err.is_err());
                    assert_eq!(state, before_state);
                }
            }
            assert_contiguous_invariants(&state);
        }
    }

    // -------------------------------------------------------------------------
    // Conflict-aware pre-grouping, anti-starvation, and domain events
    // -------------------------------------------------------------------------

    fn set_paths_cmd(pr_number: u64, paths: &[&str]) -> MergeTrainCommand {
        MergeTrainCommand::SetTouchedPaths {
            pr_number,
            touched_paths: paths.iter().map(|p| (*p).to_string()).collect(),
        }
    }

    #[test]
    fn strict_fifo_keeps_arrival_order_even_when_touched_paths_overlap() {
        let policy = MergeTrainPolicy {
            max_batch_size: 3,
            grouping_mode: BatchGroupingMode::StrictFifo,
            ..MergeTrainPolicy::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-fifo-0",
            policy,
        ));
        for pr in 1..=4 {
            must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
        }
        must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(3, &["src/b.rs"])));
        must_ok(state.apply(set_paths_cmd(4, &["src/c.rs"])));

        let (batch, _effects) = must_some(must_ok(state.plan_next_batch(11_000, false)));
        assert_eq!(batch.pr_numbers(), vec![1, 2, 3]);
        assert_eq!(state.metrics.conflict_aware_reorders_total, 0);
        assert_eq!(state.queued.len(), 1);
        assert_eq!(state.queued.first().map(|e| e.pr_number), Some(4));
        assert_eq!(state.queued.first().map(|e| e.fifo_skips), Some(0));
    }

    #[test]
    fn conflict_aware_groups_disjoint_prs_and_tracks_skips_and_reorders() {
        let policy = MergeTrainPolicy {
            max_batch_size: 3,
            grouping_mode: BatchGroupingMode::ConflictAware,
            ..MergeTrainPolicy::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-ca-0",
            policy,
        ));
        for pr in 1..=4 {
            must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
        }
        must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(3, &["src/b.rs"])));
        must_ok(state.apply(set_paths_cmd(4, &["src/c.rs"])));

        let (batch, _effects) = must_some(must_ok(state.plan_next_batch(11_000, false)));
        assert_eq!(batch.pr_numbers(), vec![1, 3, 4]);
        assert_eq!(state.metrics.conflict_aware_reorders_total, 2);
        assert_eq!(state.queued.len(), 1);
        let skipped = must_some(state.queued.first());
        assert_eq!(skipped.pr_number, 2);
        assert_eq!(skipped.fifo_skips, 1);

        // Land batch 1 and verify PR 2 is now head-of-line anchor in batch 2.
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: batch.batch_id,
            tested_base_sha: "base-ca-0".to_string(),
            landed_sha: "base-ca-1".to_string(),
            completed_at_ms: 12_000,
            conflict_iterations: 0,
        }));
        let (batch2, _) = must_some(must_ok(state.plan_next_batch(12_500, true)));
        assert_eq!(batch2.pr_numbers(), vec![2]);
        assert!(state.queued.is_empty());
    }

    #[test]
    fn conflict_aware_ignores_allowlisted_mechanical_paths() {
        let allowlist = must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo_lock".to_string(),
        }]));
        let policy = MergeTrainPolicy {
            max_batch_size: 2,
            grouping_mode: BatchGroupingMode::ConflictAware,
            mechanical_allowlist: allowlist,
            ..MergeTrainPolicy::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-mech-0",
            policy,
        ));
        must_ok(state.apply(enqueue_cmd(1, 10_000)));
        must_ok(state.apply(enqueue_cmd(2, 10_010)));
        must_ok(state.apply(set_paths_cmd(1, &["src/a.rs", "Cargo.lock"])));
        must_ok(state.apply(set_paths_cmd(2, &["src/b.rs", "Cargo.lock"])));

        let (batch, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
        assert_eq!(batch.pr_numbers(), vec![1, 2]);
        assert_eq!(state.metrics.conflict_aware_reorders_total, 0);
        assert!(state.queued.is_empty());

        // Contrast: without Cargo.lock allowlisted, PR 2 conflicts on Cargo.lock and is skipped.
        let strict_policy = MergeTrainPolicy {
            max_batch_size: 2,
            grouping_mode: BatchGroupingMode::ConflictAware,
            ..MergeTrainPolicy::default()
        };
        let mut state_no_allow = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-mech-1",
            strict_policy,
        ));
        must_ok(state_no_allow.apply(enqueue_cmd(1, 10_000)));
        must_ok(state_no_allow.apply(enqueue_cmd(2, 10_010)));
        must_ok(state_no_allow.apply(set_paths_cmd(1, &["src/a.rs", "Cargo.lock"])));
        must_ok(state_no_allow.apply(set_paths_cmd(2, &["src/b.rs", "Cargo.lock"])));

        let (batch_no_allow, _) = must_some(must_ok(state_no_allow.plan_next_batch(11_000, false)));
        assert_eq!(batch_no_allow.pr_numbers(), vec![1]);
        assert_eq!(state_no_allow.queued.len(), 1);
        assert_eq!(state_no_allow.queued.first().map(|e| e.pr_number), Some(2));
    }

    #[test]
    fn conflict_aware_anti_starvation_barrier_prevents_indefinite_skipping() {
        let policy = MergeTrainPolicy {
            max_batch_size: 2,
            grouping_mode: BatchGroupingMode::ConflictAware,
            max_fifo_skips: 2,
            ..MergeTrainPolicy::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-starve-0",
            policy,
        ));
        // Four conflicting PRs on a.rs followed by three disjoint PRs.
        for pr in 1..=7 {
            must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
        }
        must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(3, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(4, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(5, &["src/b.rs"])));
        must_ok(state.apply(set_paths_cmd(6, &["src/c.rs"])));
        must_ok(state.apply(set_paths_cmd(7, &["src/d.rs"])));

        // Batch 1: [1, 5]; PRs 2, 3, 4 each reach fifo_skips == 1.
        let (b1, _) = must_some(must_ok(state.plan_next_batch(11_000, false)));
        assert_eq!(b1.pr_numbers(), vec![1, 5]);
        assert_eq!(state.metrics.conflict_aware_reorders_total, 1);
        assert_eq!(
            state
                .queued
                .iter()
                .map(|e| (e.pr_number, e.fifo_skips))
                .collect::<Vec<_>>(),
            vec![(2, 1), (3, 1), (4, 1), (6, 0), (7, 0)]
        );
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: b1.batch_id,
            tested_base_sha: "base-starve-0".to_string(),
            landed_sha: "base-starve-1".to_string(),
            completed_at_ms: 12_000,
            conflict_iterations: 0,
        }));

        // Batch 2: [2, 6]; PRs 3 and 4 reach fifo_skips == 2 == max_fifo_skips.
        let (b2, _) = must_some(must_ok(state.plan_next_batch(12_100, false)));
        assert_eq!(b2.pr_numbers(), vec![2, 6]);
        assert_eq!(state.metrics.conflict_aware_reorders_total, 2);
        assert_eq!(
            state
                .queued
                .iter()
                .map(|e| (e.pr_number, e.fifo_skips))
                .collect::<Vec<_>>(),
            vec![(3, 2), (4, 2), (7, 0)]
        );
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: b2.batch_id,
            tested_base_sha: "base-starve-1".to_string(),
            landed_sha: "base-starve-2".to_string(),
            completed_at_ms: 13_000,
            conflict_iterations: 0,
        }));

        // Batch 3: PR 3 is head-of-line anchor; PR 4 overlaps AND has fifo_skips == max_fifo_skips,
        // so PR 4 acts as an anti-starvation barrier blocking PR 7 from jumping past it!
        let (b3, _) = must_some(must_ok(state.plan_next_batch(13_100, false)));
        assert_eq!(b3.pr_numbers(), vec![3]);
        assert_eq!(state.metrics.conflict_aware_reorders_total, 2);
        assert_eq!(
            state
                .queued
                .iter()
                .map(|e| (e.pr_number, e.fifo_skips))
                .collect::<Vec<_>>(),
            vec![(4, 2), (7, 0)]
        );
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: b3.batch_id,
            tested_base_sha: "base-starve-2".to_string(),
            landed_sha: "base-starve-3".to_string(),
            completed_at_ms: 14_000,
            conflict_iterations: 0,
        }));

        // Batch 4: PR 4 lands on the very next batch (and pairs with disjoint PR 7).
        let (b4, _) = must_some(must_ok(state.plan_next_batch(14_100, false)));
        assert_eq!(b4.pr_numbers(), vec![4, 7]);
        assert!(state.queued.is_empty());

        // Also verify max_fifo_skips == 0 forbids any PR from jumping past a skipped entry.
        let zero_skip_policy = MergeTrainPolicy {
            max_batch_size: 3,
            grouping_mode: BatchGroupingMode::ConflictAware,
            max_fifo_skips: 0,
            ..MergeTrainPolicy::default()
        };
        let mut zero_state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-zero-0",
            zero_skip_policy,
        ));
        for pr in 1..=3 {
            must_ok(zero_state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
        }
        must_ok(zero_state.apply(set_paths_cmd(1, &["src/a.rs"])));
        must_ok(zero_state.apply(set_paths_cmd(2, &["src/a.rs"])));
        must_ok(zero_state.apply(set_paths_cmd(3, &["src/b.rs"])));
        let (bz, _) = must_some(must_ok(zero_state.plan_next_batch(11_000, false)));
        assert_eq!(bz.pr_numbers(), vec![1]);
        assert_eq!(zero_state.metrics.conflict_aware_reorders_total, 0);
        assert_eq!(
            zero_state
                .queued
                .iter()
                .map(|e| (e.pr_number, e.fifo_skips))
                .collect::<Vec<_>>(),
            vec![(2, 0), (3, 0)]
        );
    }

    #[test]
    fn conflict_aware_unknown_touched_paths_degrades_to_fifo_or_defers_conservatively() {
        // 1. All entries lack touched_paths -> smooth FIFO degradation.
        let policy = MergeTrainPolicy {
            max_batch_size: 3,
            grouping_mode: BatchGroupingMode::ConflictAware,
            ..MergeTrainPolicy::default()
        };
        let mut fifo_fallback = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-unk-0",
            policy.clone(),
        ));
        for pr in 1..=3 {
            must_ok(fifo_fallback.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
        }
        let (batch_all_unknown, _) =
            must_some(must_ok(fifo_fallback.plan_next_batch(11_000, false)));
        assert_eq!(batch_all_unknown.pr_numbers(), vec![1, 2, 3]);
        assert_eq!(fifo_fallback.metrics.conflict_aware_reorders_total, 0);

        // 2. Batch has known paths; candidate with empty touched_paths is NOT assumed disjoint.
        let mut mixed = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-unk-1",
            policy,
        ));
        for pr in 1..=3 {
            must_ok(mixed.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
        }
        must_ok(mixed.apply(set_paths_cmd(1, &["src/a.rs"])));
        // PR 2 has empty touched_paths (unknown diff).
        must_ok(mixed.apply(set_paths_cmd(3, &["src/b.rs"])));

        let (batch_mixed, _) = must_some(must_ok(mixed.plan_next_batch(11_000, false)));
        assert_eq!(batch_mixed.pr_numbers(), vec![1, 3]);
        assert_eq!(mixed.metrics.conflict_aware_reorders_total, 1);
        assert_eq!(mixed.queued.len(), 1);
        assert_eq!(mixed.queued.first().map(|e| e.pr_number), Some(2));
        assert_eq!(mixed.queued.first().map(|e| e.fifo_skips), Some(1));

        // 3. Unknown-diff candidate at anti-starvation barrier blocks later PRs from jumping it.
        let barrier_policy = MergeTrainPolicy {
            max_batch_size: 3,
            grouping_mode: BatchGroupingMode::ConflictAware,
            max_fifo_skips: 1,
            ..MergeTrainPolicy::default()
        };
        let mut barrier_state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-unk-2",
            barrier_policy,
        ));
        for pr in 1..=3 {
            must_ok(barrier_state.apply(enqueue_cmd(pr, 10_000 + pr * 10)));
        }
        must_ok(barrier_state.apply(set_paths_cmd(1, &["src/a.rs"])));
        if let Some(entry2) = barrier_state.queued.get_mut(1) {
            entry2.fifo_skips = 1;
        }
        must_ok(barrier_state.apply(set_paths_cmd(3, &["src/b.rs"])));
        let (batch_barrier, _) = must_some(must_ok(barrier_state.plan_next_batch(11_000, false)));
        assert_eq!(batch_barrier.pr_numbers(), vec![1]);
        assert_eq!(
            barrier_state
                .queued
                .iter()
                .map(|e| e.pr_number)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
    }

    #[test]
    fn set_touched_paths_deduplicates_sorts_and_rejects_invalid_inputs() {
        let mut state = test_state();
        must_ok(state.apply(enqueue_cmd(10, 10_000)));

        // Deduplicates and sorts canonically.
        must_ok(state.apply(set_paths_cmd(
            10,
            &["src/z.rs", "src/a.rs", "src/z.rs", "Cargo.lock"],
        )));
        assert_eq!(
            state.queued.first().map(|e| e.touched_paths.as_slice()),
            Some(
                &[
                    "Cargo.lock".to_string(),
                    "src/a.rs".to_string(),
                    "src/z.rs".to_string(),
                ][..]
            )
        );

        let before = state.clone();

        // Unknown PR rejected with EntryNotFound.
        assert_eq!(
            state.apply(set_paths_cmd(999, &["src/a.rs"])),
            Err(MergeTrainError::EntryNotFound { pr_number: 999 })
        );

        // Invalid path inputs rejected and state remains atomic.
        for bad_path in [
            "../etc/passwd",
            "src/../etc/passwd",
            "/etc/passwd",
            "src/\0evil.rs",
            "src/\nnewline.rs",
            "src\\windows.rs",
            "",
            ".",
            "src//double.rs",
        ] {
            let err = state.apply(set_paths_cmd(10, &[bad_path]));
            assert!(
                matches!(err, Err(MergeTrainError::InvalidInput { ref field, .. }) if field == "touched_paths"),
                "expected InvalidInput for bad path {bad_path:?}, got {err:?}"
            );
            assert_eq!(state, before, "state mutated after rejecting {bad_path:?}");
        }

        // Exceeding MAX_TOUCHED_PATHS_PER_ENTRY rejected with InvalidInput.
        let too_many: Vec<String> = (0..=MAX_TOUCHED_PATHS_PER_ENTRY)
            .map(|i| format!("src/file_{i}.rs"))
            .collect();
        let err = state.apply(MergeTrainCommand::SetTouchedPaths {
            pr_number: 10,
            touched_paths: too_many,
        });
        assert!(matches!(
            err,
            Err(MergeTrainError::InvalidInput { ref field, .. }) if field == "touched_paths"
        ));
        assert_eq!(state, before);

        // In-flight PR is no longer queued -> EntryNotFound.
        let (_batch, _) = must_some(must_ok(state.plan_next_batch(11_000, true)));
        assert_eq!(
            state.apply(set_paths_cmd(10, &["src/a.rs"])),
            Err(MergeTrainError::EntryNotFound { pr_number: 10 })
        );
    }

    #[test]
    fn policy_validation_enforces_max_fifo_skips_ceiling() {
        let valid_zero = MergeTrainPolicy {
            max_fifo_skips: 0,
            ..MergeTrainPolicy::default()
        };
        assert!(valid_zero.validate().is_ok());

        let valid_ceiling = MergeTrainPolicy {
            max_fifo_skips: MAX_FIFO_SKIPS_CEILING,
            ..MergeTrainPolicy::default()
        };
        assert!(valid_ceiling.validate().is_ok());

        let over_ceiling = MergeTrainPolicy {
            max_fifo_skips: MAX_FIFO_SKIPS_CEILING + 1,
            ..MergeTrainPolicy::default()
        };
        assert!(matches!(
            over_ceiling.validate(),
            Err(MergeTrainError::InvalidPolicy { ref field, .. }) if field == "max_fifo_skips"
        ));
    }

    #[test]
    fn legacy_merge_train_state_json_deserializes_with_backward_compatible_defaults() {
        let legacy_json = r#"{
            "schema_version": 1,
            "repository": "OnixResearch/kiln",
            "target_branch": "dev",
            "target_base_sha": "base-legacy-1",
            "policy": {
                "allowed_targets": ["dev"],
                "forbid_main_target": true,
                "max_train_entries": 128,
                "max_batch_size": 5,
                "batch_wait_ms": 1800000,
                "green_window_ms": 28800000,
                "max_conflict_iterations": 3,
                "mechanical_allowlist": { "rules": [] }
            },
            "paused": false,
            "paused_by": null,
            "paused_reason": null,
            "paused_at_ms": null,
            "last_resumed_by": null,
            "last_resumed_at_ms": null,
            "next_batch_seq": 4,
            "queued": [
                {
                    "pr_number": 42,
                    "repository": "OnixResearch/kiln",
                    "target_branch": "dev",
                    "head_sha": "head-42",
                    "change_id": "chg-42",
                    "author": "alice",
                    "reviewed": true,
                    "last_green_ms": 9000,
                    "enqueued_at_ms": 10000
                }
            ],
            "active_batch": null,
            "bisect": null,
            "metrics": {
                "enqueued_total": 10,
                "landed_total": 9,
                "auto_dequeued_sync_total": 0,
                "mechanical_autofix_total": 1,
                "logic_kickback_total": 0,
                "batch_ci_runs_total": 4,
                "bisect_ejected_total": 0,
                "interacting_pair_ejected_total": 0,
                "target_drift_invalidations_total": 0,
                "total_wait_ms": 50000,
                "conflict_iterations_total": 1
            }
        }"#;

        let decoded: MergeTrainState = match serde_json::from_str(legacy_json) {
            Ok(v) => v,
            Err(err) => unreachable!("legacy MergeTrainState JSON must deserialize: {err}"),
        };
        assert_eq!(decoded.policy.grouping_mode, BatchGroupingMode::StrictFifo);
        assert_eq!(decoded.policy.max_fifo_skips, DEFAULT_MAX_FIFO_SKIPS);
        assert_eq!(decoded.metrics.conflict_aware_reorders_total, 0);
        let entry = must_some(decoded.queued.first());
        assert_eq!(entry.pr_number, 42);
        assert!(entry.touched_paths.is_empty());
        assert_eq!(entry.fifo_skips, 0);
        assert!(decoded.recent_events.is_empty());
        assert!(decoded.policy.validate().is_ok());
    }

    #[test]
    fn merge_train_event_json_round_trip_and_all_kinds_match_serde() {
        let all_kinds = [
            (MergeTrainEventKind::Enqueued, "enqueued"),
            (MergeTrainEventKind::AutoDequeued, "auto_dequeued"),
            (MergeTrainEventKind::Dequeued, "dequeued"),
            (MergeTrainEventKind::BatchPlanned, "batch_planned"),
            (
                MergeTrainEventKind::MechanicalRegenerated,
                "mechanical_regenerated",
            ),
            (
                MergeTrainEventKind::LogicConflictKickback,
                "logic_conflict_kickback",
            ),
            (MergeTrainEventKind::BatchLanded, "batch_landed"),
            (
                MergeTrainEventKind::BatchFailedBisecting,
                "batch_failed_bisecting",
            ),
            (MergeTrainEventKind::CulpritEjected, "culprit_ejected"),
            (MergeTrainEventKind::TargetMoved, "target_moved"),
            (MergeTrainEventKind::Paused, "paused"),
            (MergeTrainEventKind::Resumed, "resumed"),
        ];

        for (kind, expected_str) in all_kinds {
            assert_eq!(kind.as_str(), expected_str);
            assert_eq!(kind.to_string(), expected_str);
            let encoded = match serde_json::to_string(&kind) {
                Ok(v) => v,
                Err(err) => unreachable!("serialize kind failed: {err}"),
            };
            assert_eq!(encoded, format!("\"{expected_str}\""));
            let decoded: MergeTrainEventKind = match serde_json::from_str(&encoded) {
                Ok(v) => v,
                Err(err) => unreachable!("deserialize kind failed: {err}"),
            };
            assert_eq!(decoded, kind);
        }

        let batch_id = must_ok(BatchId::new("mtb-0123456789abcdef0123456789abcdef"));
        let event = MergeTrainEvent::new(
            MergeTrainEventKind::LogicConflictKickback,
            "OnixResearch/kiln",
            "dev",
            1_700_000_000_000,
        )
        .with_batch_id(batch_id.clone())
        .with_pr_numbers(vec![101, 102])
        .with_landed_sha("sha-landed-1")
        .with_base_sha("sha-base-0")
        .with_conflicts(vec![ConflictLocation {
            path: "crates/kiln-review-core/src/merge_train.rs".to_string(),
            line: Some(42),
        }])
        .with_actor("operator-alice")
        .with_details("non-mechanical conflict in merge_train.rs");

        assert_eq!(event.schema_version, MERGE_TRAIN_EVENT_SCHEMA_VERSION);
        assert_eq!(event.kind, MergeTrainEventKind::LogicConflictKickback);
        assert_eq!(event.batch_id, Some(batch_id));
        assert_eq!(event.pr_numbers, vec![101, 102]);
        assert_eq!(event.landed_sha.as_deref(), Some("sha-landed-1"));
        assert_eq!(event.base_sha.as_deref(), Some("sha-base-0"));
        assert_eq!(event.conflicts.len(), 1);
        assert_eq!(event.actor.as_deref(), Some("operator-alice"));
        assert_eq!(
            event.details.as_deref(),
            Some("non-mechanical conflict in merge_train.rs")
        );

        let json = match serde_json::to_string(&event) {
            Ok(v) => v,
            Err(err) => unreachable!("serialize MergeTrainEvent failed: {err}"),
        };
        let round_tripped: MergeTrainEvent = match serde_json::from_str(&json) {
            Ok(v) => v,
            Err(err) => unreachable!("deserialize MergeTrainEvent failed: {err}"),
        };
        assert_eq!(round_tripped, event);
    }

    // -------------------------------------------------------------------------
    // Phase 1 + Phase 2: policy summary, next-batch preview, recent_events
    // -------------------------------------------------------------------------

    #[test]
    fn policy_summary_and_status_expose_rich_policy_metadata() {
        let allowlist = must_ok(MechanicalAllowlist::new(vec![
            AllowlistRule {
                matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
                regenerator_id: "cargo_lock".to_string(),
            },
            AllowlistRule {
                matcher: PathMatchRule::GlobSuffix("*.snap".to_string()),
                regenerator_id: "insta_snap".to_string(),
            },
        ]));
        let policy = MergeTrainPolicy {
            grouping_mode: BatchGroupingMode::ConflictAware,
            max_batch_size: 4,
            batch_wait_ms: 90_000,
            green_window_ms: 600_000,
            max_conflict_iterations: 2,
            max_fifo_skips: 5,
            mechanical_allowlist: allowlist.clone(),
            ..MergeTrainPolicy::default()
        };
        let summary = policy.summary();
        assert_eq!(summary.grouping_mode, BatchGroupingMode::ConflictAware);
        assert_eq!(summary.max_batch_size, 4);
        assert_eq!(summary.batch_wait_ms, 90_000);
        assert_eq!(summary.green_window_ms, 600_000);
        assert_eq!(summary.max_conflict_iterations, 2);
        assert_eq!(summary.max_fifo_skips, 5);
        assert_eq!(summary.allowlist_rules_count, 2);
        assert_eq!(summary.allowlist_rules, allowlist.rules);

        let state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-sum-0",
            policy,
        ));
        let status = state.status_at(10_000);
        assert_eq!(status.policy, summary);
        assert_eq!(status.next_batch_preview, None);
        assert!(status.recent_events.is_empty());
    }

    #[test]
    fn preview_next_batch_matches_plan_next_batch_for_strict_fifo_and_wait_windows() {
        let policy = MergeTrainPolicy {
            grouping_mode: BatchGroupingMode::StrictFifo,
            max_batch_size: 3,
            batch_wait_ms: 60_000,
            ..MergeTrainPolicy::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-prev-fifo",
            policy,
        ));

        // Empty queue -> None.
        assert_eq!(state.preview_next_batch(10_000), None);

        must_ok(state.apply(enqueue_cmd(1, 10_000)));
        must_ok(state.apply(enqueue_cmd(2, 15_000)));
        must_ok(state.apply(set_paths_cmd(1, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(2, &["src/a.rs"])));

        // Partial batch before wait window expires.
        let p_early = must_some(state.preview_next_batch(25_000));
        assert_eq!(p_early.planned_prs, vec![1, 2]);
        assert!(p_early.skipped_prs.is_empty());
        assert_eq!(p_early.barrier_pr, None);
        assert!(!p_early.flush_ready);
        assert_eq!(p_early.wait_remaining_ms, 45_000);

        // status() at now_ms == 0 never underflows and falls back cleanly to batch_wait_ms.
        let status_zero = state.status();
        let p_zero = must_some(status_zero.next_batch_preview);
        assert_eq!(p_zero.planned_prs, vec![1, 2]);
        assert!(!p_zero.flush_ready);
        assert_eq!(p_zero.wait_remaining_ms, 60_000);

        // Once batch_wait_ms has elapsed, flush_ready is true and wait_remaining_ms == 0.
        let p_ready = must_some(state.preview_next_batch(70_000));
        assert!(p_ready.flush_ready);
        assert_eq!(p_ready.wait_remaining_ms, 0);

        // Adding a 3rd PR reaches max_batch_size -> immediately flush_ready even at t=20_000.
        must_ok(state.apply(enqueue_cmd(3, 18_000)));
        must_ok(state.apply(enqueue_cmd(4, 19_000)));
        let p_full = must_some(state.preview_next_batch(20_000));
        assert_eq!(p_full.planned_prs, vec![1, 2, 3]);
        assert!(p_full.flush_ready);
        assert_eq!(p_full.wait_remaining_ms, 0);

        // Preview remains available while paused (helps operators inspect queued batch).
        must_ok(state.apply(MergeTrainCommand::Pause {
            actor: "ops".to_string(),
            reason: "check".to_string(),
            at_ms: 20_500,
        }));
        assert_eq!(
            state
                .preview_next_batch(20_500)
                .map(|preview| preview.planned_prs),
            Some(vec![1, 2, 3])
        );
        must_ok(state.apply(MergeTrainCommand::Resume {
            actor: "ops".to_string(),
            at_ms: 20_600,
        }));

        // Actual plan_next_batch selects identical PRs.
        let (batch, _) = must_some(must_ok(state.plan_next_batch(21_000, false)));
        assert_eq!(batch.pr_numbers(), p_full.planned_prs);

        // Even while active_batch is in flight, preview shows remaining queued PRs.
        let p_while_active = must_some(state.preview_next_batch(21_000));
        assert_eq!(p_while_active.planned_prs, vec![4]);
    }

    #[test]
    fn preview_next_batch_matches_conflict_aware_with_overlaps_allowlist_unknown_and_barrier() {
        let allowlist = must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo_lock".to_string(),
        }]));
        let policy = MergeTrainPolicy {
            grouping_mode: BatchGroupingMode::ConflictAware,
            max_batch_size: 3,
            batch_wait_ms: 60_000,
            max_fifo_skips: 2,
            mechanical_allowlist: allowlist,
            ..MergeTrainPolicy::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "base-prev-ca-0",
            policy,
        ));

        for pr in 1..=6 {
            must_ok(state.apply(enqueue_cmd(pr, 10_000 + pr * 100)));
        }
        // PR 1: head anchor on src/a.rs + allowlisted Cargo.lock.
        must_ok(state.apply(set_paths_cmd(1, &["src/a.rs", "Cargo.lock"])));
        // PR 2: disjoint non-mechanical src/b.rs + allowlisted Cargo.lock -> selected!
        must_ok(state.apply(set_paths_cmd(2, &["src/b.rs", "Cargo.lock"])));
        // PR 3: overlaps BOTH PR 1 (src/a.rs) and PR 2 (src/b.rs), plus Cargo.lock (ignored).
        must_ok(state.apply(set_paths_cmd(3, &["src/b.rs", "src/a.rs", "Cargo.lock"])));
        // PR 4: unknown touched_paths (empty) -> skipped with empty overlapping_paths/prs.
        // PR 5: disjoint src/c.rs -> selected (fills batch to max_batch_size == 3).
        must_ok(state.apply(set_paths_cmd(5, &["src/c.rs"])));
        // PR 6: disjoint src/d.rs -> not scanned because batch is already full.
        must_ok(state.apply(set_paths_cmd(6, &["src/d.rs"])));

        let preview = must_some(state.preview_next_batch(15_000));
        assert_eq!(preview.planned_prs, vec![1, 2, 5]);
        assert_eq!(preview.barrier_pr, None);
        assert!(preview.flush_ready);
        assert_eq!(preview.wait_remaining_ms, 0);
        assert_eq!(
            preview.skipped_prs,
            vec![
                SkippedPrPreview {
                    pr_number: 3,
                    overlapping_paths: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
                    overlapping_prs: vec![1, 2],
                    fifo_skips: 0,
                    is_barrier: false,
                },
                SkippedPrPreview {
                    pr_number: 4,
                    overlapping_paths: Vec::new(),
                    overlapping_prs: Vec::new(),
                    fifo_skips: 0,
                    is_barrier: false,
                },
            ]
        );

        // Verify plan_next_batch selects the exact same PRs!
        let mut plan_clone = state.clone();
        let (batch, _) = must_some(must_ok(plan_clone.plan_next_batch(15_000, false)));
        assert_eq!(batch.pr_numbers(), preview.planned_prs);

        // Now test anti-starvation barrier: set PR 3's fifo_skips == max_fifo_skips (2).
        if let Some(entry3) = state.queued.get_mut(2) {
            entry3.fifo_skips = 2;
        }
        let barrier_preview = must_some(state.preview_next_batch(15_000));
        assert_eq!(barrier_preview.planned_prs, vec![1, 2]);
        assert_eq!(barrier_preview.barrier_pr, Some(3));
        assert_eq!(
            barrier_preview.skipped_prs,
            vec![SkippedPrPreview {
                pr_number: 3,
                overlapping_paths: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
                overlapping_prs: vec![1, 2],
                fifo_skips: 2,
                is_barrier: true,
            }]
        );

        let (barrier_batch, _) = must_some(must_ok(state.plan_next_batch(15_000, false)));
        assert_eq!(barrier_batch.pr_numbers(), barrier_preview.planned_prs);
    }

    #[test]
    fn recent_events_records_all_lifecycle_transitions_and_caps_at_ring_limit() {
        let allowlist = must_ok(MechanicalAllowlist::new(vec![AllowlistRule {
            matcher: PathMatchRule::Exact("Cargo.lock".to_string()),
            regenerator_id: "cargo_lock".to_string(),
        }]));
        let policy = MergeTrainPolicy {
            max_batch_size: 2,
            max_conflict_iterations: 1,
            mechanical_allowlist: allowlist,
            ..MergeTrainPolicy::default()
        };
        let mut state = must_ok(MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            "sha-0",
            policy,
        ));

        // 1. Enqueue + PrSynchronized (same SHA no-op, then changed SHA -> AutoDequeued).
        must_ok(state.apply(enqueue_cmd(1, 10_000)));
        must_ok(state.apply(MergeTrainCommand::PrSynchronized {
            pr_number: 1,
            new_head_sha: "head-sha-1".to_string(),
            observed_at_ms: 10_100,
        }));
        assert_eq!(state.recent_events.len(), 1);
        must_ok(state.apply(MergeTrainCommand::PrSynchronized {
            pr_number: 1,
            new_head_sha: "head-sha-1-new".to_string(),
            observed_at_ms: 10_200,
        }));

        // 2. Enqueue + Dequeue + Pause + Resume.
        must_ok(state.apply(enqueue_cmd(2, 10_300)));
        must_ok(state.apply(MergeTrainCommand::Dequeue {
            pr_number: 2,
            actor: "ops".to_string(),
            reason: "manual drop".to_string(),
        }));
        must_ok(state.apply(MergeTrainCommand::Pause {
            actor: "ops".to_string(),
            reason: "maintenance".to_string(),
            at_ms: 10_400,
        }));
        must_ok(state.apply(MergeTrainCommand::Resume {
            actor: "ops".to_string(),
            at_ms: 10_500,
        }));

        // 3. TargetMoved (changed SHA -> TargetMoved, same SHA -> no-op).
        must_ok(state.apply(MergeTrainCommand::TargetMoved {
            target_branch: "dev".to_string(),
            new_base_sha: "sha-1".to_string(),
            observed_at_ms: 10_600,
        }));
        let len_after_move = state.recent_events.len();
        must_ok(state.apply(MergeTrainCommand::TargetMoved {
            target_branch: "dev".to_string(),
            new_base_sha: "sha-1".to_string(),
            observed_at_ms: 10_650,
        }));
        assert_eq!(state.recent_events.len(), len_after_move);

        // 4. FlushBatch -> BatchPlanned (with operator actor), MechanicalRegenerated,
        //    exceeding conflict iteration limit -> CulpritEjected.
        must_ok(state.apply(enqueue_cmd(3, 10_700)));
        let flush_out = must_ok(state.apply(MergeTrainCommand::FlushBatch {
            actor: "ops-flush".to_string(),
            at_ms: 10_800,
        }));
        let b1 = must_some(flush_out.planned_batch);
        assert_eq!(
            state.recent_events.last().and_then(|e| e.actor.as_deref()),
            Some("ops-flush")
        );
        must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
            batch_id: b1.batch_id.clone(),
            pr_number: 3,
            locations: vec![ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(10),
            }],
            observed_at_ms: 10_900,
        }));
        must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
            batch_id: b1.batch_id,
            pr_number: 3,
            locations: vec![ConflictLocation {
                path: "Cargo.lock".to_string(),
                line: Some(20),
            }],
            observed_at_ms: 11_000,
        }));

        // 5. LogicConflictKickback.
        must_ok(state.apply(enqueue_cmd(4, 11_100)));
        let (b2, _) = must_some(must_ok(state.plan_next_batch(11_200, true)));
        must_ok(state.apply(MergeTrainCommand::ReportBatchConflicts {
            batch_id: b2.batch_id,
            pr_number: 4,
            locations: vec![ConflictLocation {
                path: "src/lib.rs".to_string(),
                line: Some(42),
            }],
            observed_at_ms: 11_300,
        }));

        // 6. BatchFailedBisecting -> bisect probe BatchPlanned -> BatchLanded + CulpritEjected.
        must_ok(state.apply(enqueue_cmd(5, 11_400)));
        must_ok(state.apply(enqueue_cmd(6, 11_500)));
        let (b3, _) = must_some(must_ok(state.plan_next_batch(11_600, false)));
        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: b3.batch_id,
            tested_base_sha: "sha-1".to_string(),
            reason: Some("combined tests failed".to_string()),
            completed_at_ms: 11_700,
        }));
        let probe1 = must_some(state.active_batch.clone());
        must_ok(state.record_batch_ci_result(BatchCiResult::Passed {
            batch_id: probe1.batch_id,
            tested_base_sha: "sha-1".to_string(),
            landed_sha: "sha-2".to_string(),
            completed_at_ms: 11_800,
            conflict_iterations: 0,
        }));
        let probe2 = must_some(state.active_batch.clone());
        must_ok(state.record_batch_ci_result(BatchCiResult::Failed {
            batch_id: probe2.batch_id,
            tested_base_sha: "sha-1".to_string(),
            reason: Some("pr 6 broken".to_string()),
            completed_at_ms: 11_900,
        }));

        // Rejected command must NOT mutate recent_events.
        let events_before_err = state.recent_events.clone();
        assert!(
            state
                .apply(MergeTrainCommand::Dequeue {
                    pr_number: 999,
                    actor: "ops".to_string(),
                    reason: "missing".to_string(),
                })
                .is_err()
        );
        assert_eq!(state.recent_events, events_before_err);

        let kinds: Vec<MergeTrainEventKind> = state.recent_events.iter().map(|e| e.kind).collect();
        for expected_kind in [
            MergeTrainEventKind::Enqueued,
            MergeTrainEventKind::AutoDequeued,
            MergeTrainEventKind::Dequeued,
            MergeTrainEventKind::Paused,
            MergeTrainEventKind::Resumed,
            MergeTrainEventKind::TargetMoved,
            MergeTrainEventKind::BatchPlanned,
            MergeTrainEventKind::MechanicalRegenerated,
            MergeTrainEventKind::LogicConflictKickback,
            MergeTrainEventKind::BatchFailedBisecting,
            MergeTrainEventKind::CulpritEjected,
            MergeTrainEventKind::BatchLanded,
        ] {
            assert!(
                kinds.contains(&expected_kind),
                "expected event kind {expected_kind:?} in {kinds:?}"
            );
        }

        // Verify strict ring-buffer cap at MAX_RECENT_MERGE_TRAIN_EVENTS (64), dropping oldest.
        let mut capped = test_state();
        let total = (MAX_RECENT_MERGE_TRAIN_EVENTS as u64) + 20;
        for seq in 1..=total {
            capped.record_event(
                MergeTrainEvent::new(
                    MergeTrainEventKind::Enqueued,
                    "OnixResearch/kiln",
                    "dev",
                    seq * 100,
                )
                .with_pr_numbers(vec![seq]),
            );
        }
        assert_eq!(capped.recent_events.len(), MAX_RECENT_MERGE_TRAIN_EVENTS);
        assert_eq!(
            capped
                .recent_events
                .first()
                .map(|e| e.pr_numbers.as_slice()),
            Some(&[21][..])
        );
        assert_eq!(
            capped.recent_events.last().map(|e| e.pr_numbers.as_slice()),
            Some(&[total][..])
        );
        assert_eq!(capped.status_at(99_999).recent_events, capped.recent_events);
    }

    #[test]
    fn legacy_merge_train_status_json_deserializes_and_new_status_round_trips() {
        let legacy_status_json = r#"{
            "schema_version": 1,
            "repository": "OnixResearch/kiln",
            "target_branch": "dev",
            "target_base_sha": "base-legacy-1",
            "paused": false,
            "paused_by": null,
            "paused_reason": null,
            "paused_at_ms": null,
            "active_batch": null,
            "bisect": null,
            "queue": [],
            "metrics": {
                "enqueued_total": 3,
                "landed_total": 2,
                "auto_dequeued_sync_total": 0,
                "mechanical_autofix_total": 0,
                "logic_kickback_total": 0,
                "batch_ci_runs_total": 1,
                "bisect_ejected_total": 0,
                "interacting_pair_ejected_total": 0,
                "target_drift_invalidations_total": 0,
                "total_wait_ms": 1000,
                "conflict_iterations_total": 0
            }
        }"#;

        let decoded: MergeTrainStatus = match serde_json::from_str(legacy_status_json) {
            Ok(v) => v,
            Err(err) => unreachable!("legacy MergeTrainStatus JSON must deserialize: {err}"),
        };
        assert_eq!(decoded.policy, MergeTrainPolicySummary::default());
        assert_eq!(decoded.next_batch_preview, None);
        assert!(decoded.recent_events.is_empty());

        // Round-trip a populated MergeTrainStatus with policy, next_batch_preview, and recent_events.
        let mut state = test_state();
        state.policy.grouping_mode = BatchGroupingMode::ConflictAware;
        must_ok(state.apply(enqueue_cmd(11, 10_000)));
        must_ok(state.apply(enqueue_cmd(12, 10_500)));
        must_ok(state.apply(set_paths_cmd(11, &["src/a.rs"])));
        must_ok(state.apply(set_paths_cmd(12, &["src/a.rs"])));

        let status = state.status_at(12_000);
        assert_eq!(
            status.policy.grouping_mode,
            BatchGroupingMode::ConflictAware
        );
        assert!(status.next_batch_preview.is_some());
        assert_eq!(status.recent_events.len(), 2);

        let encoded = match serde_json::to_string(&status) {
            Ok(v) => v,
            Err(err) => unreachable!("serialize MergeTrainStatus failed: {err}"),
        };
        let round_tripped: MergeTrainStatus = match serde_json::from_str(&encoded) {
            Ok(v) => v,
            Err(err) => unreachable!("deserialize MergeTrainStatus failed: {err}"),
        };
        assert_eq!(round_tripped, status);
    }
}
