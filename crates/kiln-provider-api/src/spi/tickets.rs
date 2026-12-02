//! Provider-neutral, versioned issue-tracker port (`IssueTrackerPort`).
//!
//! Covers both swappable issue intake (paginated listing into Kiln work items)
//! and opt-in live claim mirroring (workflow state transitions, labels, and
//! structured lease comments). Contains zero provider-specific (Linear, GitHub,
//! Jira, GitLab) types. Unsupported capabilities fail closed before any
//! external effects.

/// Contract version for [`IssueTrackerPort`].
pub const ISSUE_TRACKER_PORT_CONTRACT_VERSION: u16 = 1;
/// Maximum issues requested per page via [`IssueQuery`].
pub const MAX_ISSUE_QUERY_LIMIT: u16 = 100;
/// Maximum byte length for a pagination cursor.
pub const MAX_ISSUE_CURSOR_BYTES: usize = 512;
/// Maximum labels or state kinds in one query or transition.
pub const MAX_ISSUE_FILTER_ITEMS: usize = 64;
/// Maximum byte length for a state name/ID, scope key, or label.
pub const MAX_ISSUE_TAG_BYTES: usize = 128;
/// Maximum byte length for a posted issue comment body (`16 KiB`).
pub const MAX_ISSUE_COMMENT_BYTES: usize = 16_384;

/// Declared capability profile of an [`IssueTrackerPort`] provider.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueTrackerCapabilities {
    pub supports_state_transitions: bool,
    pub supports_comments: bool,
    pub supports_labels: bool,
    pub supports_dependencies: bool,
    pub supports_cursor_pagination: bool,
}

/// Coarse provider-neutral lifecycle category for an observed issue or blocker.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum IssueStateCategory {
    Open,
    Closed,
}

/// Provider-neutral blocking dependency observed on a [`TrackedIssue`].
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueDependency {
    pub issue_ref: kiln_core::types::ExternalRef,
    pub native_id: String,
    pub state_category: IssueStateCategory,
}

/// Provider-neutral issue observation returned by [`IssueTrackerPort::list_issues`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackedIssue {
    pub issue_ref: kiln_core::types::ExternalRef,
    pub native_id: String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_internal_id: Option<String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope_key: Option<String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope_id: Option<String>,
    pub title: String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    pub state_name: String,
    pub state_kind: String,
    pub state_category: IssueStateCategory,
    #[serde(default = "crate::defaults::zero_u8")]
    pub priority: u8,
    #[serde(default = "crate::defaults::vec")]
    pub labels: Vec<String>,
    #[serde(default = "crate::defaults::vec")]
    pub blocked_by: Vec<IssueDependency>,
    pub updated_at_ms: u64,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch_hint: Option<String>,
    pub version: kiln_core::types::ContentId,
}

/// Provider-neutral paginated issue query.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueQuery {
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope_key: Option<String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope_id: Option<String>,
    #[serde(
        default = "crate::defaults::set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub state_kinds: std::collections::BTreeSet<String>,
    #[serde(
        default = "crate::defaults::set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub labels: std::collections::BTreeSet<String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub cursor: Option<String>,
    pub limit: u16,
}

/// One bounded page of [`TrackedIssue`] records.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssuePage {
    pub issues: Vec<TrackedIssue>,
    pub has_next_page: bool,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_cursor: Option<String>,
}

/// Requested workflow state transition (and optional label additions) for one issue.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueStateTransition {
    pub target_state: String,
    #[serde(
        default = "crate::defaults::vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub add_labels: Vec<String>,
}

/// Bounded comment body posted to an issue.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueComment {
    pub body: String,
}

/// Receipt returned after an issue state transition completes.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueTransitionReceipt {
    pub issue_ref: kiln_core::types::ExternalRef,
    pub state_updated: bool,
}

/// Receipt returned after a comment is created on an issue.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueCommentReceipt {
    pub issue_ref: kiln_core::types::ExternalRef,
    pub comment_id: String,
}

/// Versioned provider-neutral issue-tracker port.
///
/// Implementations must fail closed before performing external effects when
/// an operation requires an unsupported capability or violates input bounds.
pub trait IssueTrackerPort {
    fn capabilities(&self) -> IssueTrackerCapabilities;

    fn list_issues(&mut self, query: &IssueQuery) -> crate::PortResult<IssuePage>;

    fn transition_issue(
        &mut self,
        issue_id: &kiln_core::types::ExternalRef,
        transition: &IssueStateTransition,
    ) -> crate::PortResult<IssueTransitionReceipt>;

    fn post_comment(
        &mut self,
        issue_id: &kiln_core::types::ExternalRef,
        comment: &IssueComment,
    ) -> crate::PortResult<IssueCommentReceipt>;
}
