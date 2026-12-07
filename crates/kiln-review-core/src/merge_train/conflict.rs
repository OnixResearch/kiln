use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::error::MergeTrainError;
use super::validation::{validate_regenerator_id, validate_repo_path};
use super::{MAX_ALLOWLIST_RULES, MAX_CONFLICT_LOCATIONS, MAX_PATH_BYTES};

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
