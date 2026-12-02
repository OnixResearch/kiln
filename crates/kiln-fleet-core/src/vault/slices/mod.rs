//! Pure repository claim-unit classification, glob snapping, and handoff coverage rules.

mod matcher;
mod rules;
#[cfg(test)]
mod tests;

pub use matcher::{glob_matches_path, match_unit_pattern, normalize_repo_path};
pub use rules::{
    DEFAULT_TWO_SEGMENT_PREFIXES, HandoffCheckInput, check_handoff_files, classify_path,
    distinct_units, snap_paths_to_units,
};

/// Current schema version for `.cairn/claim-units.ncl` manifests.
pub const CLAIM_UNIT_SCHEMA_VERSION: u32 = 1;

const fn default_schema_version() -> u32 {
    CLAIM_UNIT_SCHEMA_VERSION
}

/// Repository-declared claim unit boundaries and shared/generated exclusions.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimUnitManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "crate::support::vec")]
    pub units: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub generated: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::vec")]
    pub shared_append: alloc::vec::Vec<alloc::string::String>,
}

impl Default for ClaimUnitManifest {
    fn default() -> Self {
        Self {
            schema_version: CLAIM_UNIT_SCHEMA_VERSION,
            units: alloc::vec::Vec::new(),
            generated: alloc::vec::Vec::new(),
            shared_append: alloc::vec::Vec::new(),
        }
    }
}

/// Classification of one repo-relative path for claim overlap checks.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathClaimClass {
    /// Generated artifact excluded from claim overlap.
    Generated,
    /// Shared append-only manifest/index file permitting concurrent holders.
    SharedAppend,
    /// Exclusive unit prefix requiring a claim lock.
    ExclusiveUnit(alloc::string::String),
}

/// Result of snapping raw repo-relative file paths into claim scopes and exclusions.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnappedClaimPaths {
    pub exclusive_scopes: alloc::vec::Vec<crate::scope::FleetScope>,
    pub shared_paths: alloc::vec::Vec<alloc::string::String>,
    pub generated_paths: alloc::vec::Vec<alloc::string::String>,
}

/// Pure handoff admission decision over the files an agent modified.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffScopeDecision {
    /// Every exclusive modified unit is already covered by the holder's live claim(s).
    Covered,
    /// Uncovered exclusive units do not conflict with any other live holder and may be widened.
    AutoWiden(alloc::vec::Vec<crate::scope::FleetScope>),
    /// At least one uncovered exclusive unit conflicts with another live claim.
    EnqueueAfter {
        blocking_fence: u64,
        scopes: alloc::vec::Vec<crate::scope::FleetScope>,
    },
}
