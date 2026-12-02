//! Pure typed Linear intake policy, priority mapping, and offline preflight validation.

pub(crate) mod verify;

#[cfg(test)]
pub(crate) mod tests;

pub use verify::{check_linear_policy, validate_linear_policy};

/// Maximum filter entries for labels or state names in one policy.
pub const MAX_FILTER_ENTRIES: usize = 64;
/// Maximum byte length for one Linear label or workflow state name.
pub const MAX_FILTER_VALUE_BYTES: usize = 128;
/// Maximum byte length for one Linear team ID / UUID.
pub const MAX_TEAM_ID_BYTES: usize = 128;

/// Admissible open Linear workflow state types (`completed` and `canceled` are terminal/closed).
pub const ADMISSIBLE_STATE_TYPES: [&str; 4] = ["triage", "backlog", "unstarted", "started"];
/// Closed/terminal Linear workflow state types.
pub const CLOSED_STATE_TYPES: [&str; 2] = ["completed", "canceled"];

/// Explicit mapping from Linear's `0..=4` issue priority scale to Kiln's `u8` priority
/// (where higher Kiln priority ranks earlier in `WorkLedger::ranked()`).
///
/// Linear priority scale:
/// - `0`: No priority
/// - `1`: Urgent
/// - `2`: High
/// - `3`: Medium
/// - `4`: Low
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearPriorityMap {
    pub none: u8,
    pub urgent: u8,
    pub high: u8,
    pub medium: u8,
    pub low: u8,
}

impl Default for LinearPriorityMap {
    fn default() -> Self {
        Self::standard()
    }
}

impl LinearPriorityMap {
    /// Standard Linear-to-Kiln priority scale.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            urgent: 100,
            high: 75,
            medium: 50,
            low: 25,
            none: 10,
        }
    }

    /// Translate one Linear priority integer (`0..=4`) into a Kiln `u8` priority.
    pub fn map(&self, linear_priority: u8) -> kiln_provider_api::PortResult<u8> {
        match linear_priority {
            0 => Ok(self.none),
            1 => Ok(self.urgent),
            2 => Ok(self.high),
            3 => Ok(self.medium),
            4 => Ok(self.low),
            _ => Err(crate::domain(
                "linear_issue_priority",
                "issue.priority",
                "Linear issue priority must be in 0..=4",
            )),
        }
    }
}

/// Operator-authored policy governing Linear issue intake for one enrolled repository.
///
/// Free-form Linear issue prose never grants execution permission, paths, or effects;
/// all execution boundaries come from this policy and Kiln's enrollment.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearIntakePolicy {
    pub repository: String,
    pub project: String,
    /// Enrolled Kiln actor recorded on admitted work items.
    pub actor: String,
    /// Linear team key (e.g., `"ENG"`). At least one of `team_key` or `team_id` must be set.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub team_key: Option<String>,
    /// Linear team UUID/ID. At least one of `team_key` or `team_id` must be set.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub team_id: Option<String>,
    /// Optional Linear workflow state types to admit (subset of `triage`, `backlog`, `unstarted`, `started`).
    /// Empty admits all non-terminal open states.
    #[serde(
        default = "crate::defaults::empty_set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub state_types: std::collections::BTreeSet<String>,
    /// Optional exact workflow state names to admit (e.g., `"Todo"`, `"In Progress"`).
    #[serde(
        default = "crate::defaults::empty_set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub state_names: std::collections::BTreeSet<String>,
    /// Optional exact label names: when non-empty, an issue must carry at least one listed label.
    #[serde(
        default = "crate::defaults::empty_set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub labels: std::collections::BTreeSet<String>,
    /// Optional exact label names that exclude an issue from admission.
    #[serde(
        default = "crate::defaults::empty_set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub exclude_labels: std::collections::BTreeSet<String>,
    /// Exact resolved base git commit / ref frozen into admitted work, when supplied by operator policy.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub base: Option<kiln_core::types::ExternalRef>,
    /// Optional target branch metadata hint (validated as a Git branch reference).
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub base_branch: Option<String>,
    /// Operator-supplied requested outcome.
    pub requested_outcome: String,
    pub acceptance: Vec<kiln_core::implementation::AcceptanceObligation>,
    #[serde(
        default = "crate::defaults::empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub dependencies: Vec<kiln_core::types::ContentId>,
    pub permitted_paths: Vec<String>,
    pub permitted_effects: std::collections::BTreeSet<String>,
    pub verification_profile: kiln_core::types::ContentId,
    pub budget: kiln_core::implementation::WorkBudget,
    pub terminal_policy: kiln_core::implementation::TerminalPolicy,
    #[serde(default = "LinearPriorityMap::standard")]
    pub priority_map: LinearPriorityMap,
}

impl LinearIntakePolicy {
    /// Validate policy bounds, team selectors, filters, paths, effects, and budget.
    pub fn validate(&self) -> kiln_provider_api::PortResult<()> {
        validate_linear_policy(self)
    }
}

/// Result of offline intake preflight (`kiln-linear-intake policy-check`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LinearPolicyCheck {
    pub policy: &'static str,
    pub repository: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
}
