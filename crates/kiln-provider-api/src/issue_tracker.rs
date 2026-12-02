//! Provider-neutral, versioned issue-tracker port (`IssueTrackerPort`).
//!
//! Covers both swappable issue intake (paginated listing into Kiln work items)
//! and opt-in live claim mirroring (workflow state transitions, labels, and
//! structured lease comments). Contains zero provider-specific (Linear, GitHub,
//! Jira, GitLab) types. Unsupported capabilities fail closed before any
//! external effects.

use std::collections::BTreeSet;

use kiln_core::types::{ContentId, Diagnostic, ExternalRef};
use serde::{Deserialize, Serialize};

use crate::{PortFailure, PortResult};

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
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueTrackerCapabilities {
    pub supports_state_transitions: bool,
    pub supports_comments: bool,
    pub supports_labels: bool,
    pub supports_dependencies: bool,
    pub supports_cursor_pagination: bool,
}

/// Coarse provider-neutral lifecycle category for an observed issue or blocker.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStateCategory {
    Open,
    Closed,
}

/// Provider-neutral blocking dependency observed on a [`TrackedIssue`].
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueDependency {
    pub issue_ref: ExternalRef,
    pub native_id: String,
    pub state_category: IssueStateCategory,
}

/// Provider-neutral issue observation returned by [`IssueTrackerPort::list_issues`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackedIssue {
    pub issue_ref: ExternalRef,
    pub native_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_internal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub state_name: String,
    pub state_kind: String,
    pub state_category: IssueStateCategory,
    #[serde(default)]
    pub priority: u8,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub blocked_by: Vec<IssueDependency>,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_hint: Option<String>,
    pub version: ContentId,
}

/// Provider-neutral paginated issue query.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub state_kinds: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub labels: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub limit: u16,
}

/// One bounded page of [`TrackedIssue`] records.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssuePage {
    pub issues: Vec<TrackedIssue>,
    pub has_next_page: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Requested workflow state transition (and optional label additions) for one issue.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueStateTransition {
    pub target_state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_labels: Vec<String>,
}

/// Bounded comment body posted to an issue.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueComment {
    pub body: String,
}

/// Receipt returned after an issue state transition completes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueTransitionReceipt {
    pub issue_ref: ExternalRef,
    pub state_updated: bool,
}

/// Receipt returned after a comment is created on an issue.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueCommentReceipt {
    pub issue_ref: ExternalRef,
    pub comment_id: String,
}

/// Versioned provider-neutral issue-tracker port.
///
/// Implementations must fail closed before performing external effects when
/// an operation requires an unsupported capability or violates input bounds.
pub trait IssueTrackerPort {
    fn capabilities(&self) -> IssueTrackerCapabilities;

    fn list_issues(&mut self, query: &IssueQuery) -> PortResult<IssuePage>;

    fn transition_issue(
        &mut self,
        issue_id: &ExternalRef,
        transition: &IssueStateTransition,
    ) -> PortResult<IssueTransitionReceipt>;

    fn post_comment(
        &mut self,
        issue_id: &ExternalRef,
        comment: &IssueComment,
    ) -> PortResult<IssueCommentReceipt>;
}

/// Pre-effect capability and bound guard for [`IssueTrackerPort::list_issues`].
pub fn admit_issue_query(
    capabilities: &IssueTrackerCapabilities,
    query: &IssueQuery,
) -> PortResult<()> {
    if query.limit == 0 || query.limit > MAX_ISSUE_QUERY_LIMIT {
        return Err(refusal(
            "issue_tracker_query_limit",
            "query.limit",
            "issue query limit must be in 1..=100",
        ));
    }
    if let Some(cursor) = &query.cursor {
        if !capabilities.supports_cursor_pagination {
            return Err(refusal(
                "issue_tracker_unsupported_capability",
                "capabilities.supports_cursor_pagination",
                "provider does not support cursor pagination",
            ));
        }
        if cursor.is_empty()
            || cursor.len() > MAX_ISSUE_CURSOR_BYTES
            || cursor.chars().any(char::is_control)
        {
            return Err(refusal(
                "issue_tracker_cursor",
                "query.cursor",
                "issue query cursor is empty, oversized, or malformed",
            ));
        }
    }
    if !query.labels.is_empty() && !capabilities.supports_labels {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_labels",
            "provider does not support label filtering",
        ));
    }
    if query.labels.len() > MAX_ISSUE_FILTER_ITEMS
        || query.state_kinds.len() > MAX_ISSUE_FILTER_ITEMS
        || query.labels.iter().any(|tag| !valid_tag(tag))
        || query.state_kinds.iter().any(|tag| !valid_tag(tag))
        || query
            .scope_key
            .as_deref()
            .is_some_and(|tag| !valid_tag(tag))
        || query.scope_id.as_deref().is_some_and(|tag| !valid_tag(tag))
    {
        return Err(refusal(
            "issue_tracker_query_filter",
            "query",
            "issue query filter is malformed or exceeds its bound",
        ));
    }
    Ok(())
}

/// Pre-effect capability and bound guard for [`IssueTrackerPort::transition_issue`].
pub fn admit_issue_transition(
    capabilities: &IssueTrackerCapabilities,
    issue_id: &ExternalRef,
    transition: &IssueStateTransition,
) -> PortResult<()> {
    if !capabilities.supports_state_transitions {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_state_transitions",
            "provider does not support workflow state transitions",
        ));
    }
    if !transition.add_labels.is_empty() && !capabilities.supports_labels {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_labels",
            "provider does not support issue labels",
        ));
    }
    issue_id.validate()?;
    if !valid_tag(&transition.target_state) {
        return Err(refusal(
            "issue_tracker_transition_state",
            "transition.target_state",
            "target workflow state is empty, oversized, or malformed",
        ));
    }
    if transition.add_labels.len() > MAX_ISSUE_FILTER_ITEMS
        || transition.add_labels.iter().any(|tag| !valid_tag(tag))
    {
        return Err(refusal(
            "issue_tracker_transition_labels",
            "transition.add_labels",
            "transition labels are malformed or exceed bound",
        ));
    }
    Ok(())
}

/// Pre-effect capability and bound guard for [`IssueTrackerPort::post_comment`].
pub fn admit_issue_comment(
    capabilities: &IssueTrackerCapabilities,
    issue_id: &ExternalRef,
    comment: &IssueComment,
) -> PortResult<()> {
    if !capabilities.supports_comments {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_comments",
            "provider does not support issue comments",
        ));
    }
    issue_id.validate()?;
    if comment.body.trim().is_empty()
        || comment.body.len() > MAX_ISSUE_COMMENT_BYTES
        || comment.body.contains('\0')
    {
        return Err(refusal(
            "issue_tracker_comment_body",
            "comment.body",
            "issue comment body is empty, oversized, or contains NUL",
        ));
    }
    Ok(())
}

/// Guarded helper enforcing [`admit_issue_query`] before calling `port.list_issues`.
pub fn checked_list_issues(
    port: &mut (impl IssueTrackerPort + ?Sized),
    query: &IssueQuery,
) -> PortResult<IssuePage> {
    admit_issue_query(&port.capabilities(), query)?;
    port.list_issues(query)
}

/// Guarded helper enforcing [`admit_issue_transition`] before calling `port.transition_issue`.
pub fn checked_transition_issue(
    port: &mut (impl IssueTrackerPort + ?Sized),
    issue_id: &ExternalRef,
    transition: &IssueStateTransition,
) -> PortResult<IssueTransitionReceipt> {
    admit_issue_transition(&port.capabilities(), issue_id, transition)?;
    port.transition_issue(issue_id, transition)
}

/// Guarded helper enforcing [`admit_issue_comment`] before calling `port.post_comment`.
pub fn checked_post_comment(
    port: &mut (impl IssueTrackerPort + ?Sized),
    issue_id: &ExternalRef,
    comment: &IssueComment,
) -> PortResult<IssueCommentReceipt> {
    admit_issue_comment(&port.capabilities(), issue_id, comment)?;
    port.post_comment(issue_id, comment)
}

fn valid_tag(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= MAX_ISSUE_TAG_BYTES
        && !value.chars().any(char::is_control)
}

fn refusal(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(code, field, message))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ReadOnlyMock {
        calls: usize,
    }

    impl IssueTrackerPort for ReadOnlyMock {
        fn capabilities(&self) -> IssueTrackerCapabilities {
            IssueTrackerCapabilities {
                supports_state_transitions: false,
                supports_comments: false,
                supports_labels: false,
                supports_dependencies: false,
                supports_cursor_pagination: false,
            }
        }

        fn list_issues(&mut self, _query: &IssueQuery) -> PortResult<IssuePage> {
            self.calls += 1;
            Ok(IssuePage::default())
        }

        fn transition_issue(
            &mut self,
            issue_id: &ExternalRef,
            _transition: &IssueStateTransition,
        ) -> PortResult<IssueTransitionReceipt> {
            self.calls += 1;
            Ok(IssueTransitionReceipt {
                issue_ref: issue_id.clone(),
                state_updated: true,
            })
        }

        fn post_comment(
            &mut self,
            issue_id: &ExternalRef,
            _comment: &IssueComment,
        ) -> PortResult<IssueCommentReceipt> {
            self.calls += 1;
            Ok(IssueCommentReceipt {
                issue_ref: issue_id.clone(),
                comment_id: "c1".to_owned(),
            })
        }
    }

    #[test]
    fn unsupported_capabilities_fail_closed_before_external_effects() {
        let mut mock = ReadOnlyMock { calls: 0 };
        let issue_ref =
            ExternalRef::new("tracker", "issue", "PROJ-1").unwrap_or_else(|_| unreachable!());

        // Cursor pagination unsupported -> rejected before list_issues executes.
        let cursor_query = IssueQuery {
            cursor: Some("cur-1".to_owned()),
            limit: 10,
            ..IssueQuery::default()
        };
        assert!(matches!(
            checked_list_issues(&mut mock, &cursor_query),
            Err(PortFailure::Domain(diag)) if diag.code == "issue_tracker_unsupported_capability"
        ));

        // Label filtering unsupported -> rejected before list_issues executes.
        let label_query = IssueQuery {
            labels: BTreeSet::from(["bug".to_owned()]),
            limit: 10,
            ..IssueQuery::default()
        };
        assert!(checked_list_issues(&mut mock, &label_query).is_err());

        // State transition unsupported -> rejected before transition_issue executes.
        let transition = IssueStateTransition {
            target_state: "In Progress".to_owned(),
            add_labels: Vec::new(),
        };
        assert!(checked_transition_issue(&mut mock, &issue_ref, &transition).is_err());

        // Comments unsupported -> rejected before post_comment executes.
        let comment = IssueComment {
            body: "CLAIM holder=a".to_owned(),
        };
        assert!(checked_post_comment(&mut mock, &issue_ref, &comment).is_err());

        // Zero external effects occurred!
        assert_eq!(mock.calls, 0);

        // Plain bounded query succeeds.
        let plain = IssueQuery {
            limit: 25,
            ..IssueQuery::default()
        };
        assert!(checked_list_issues(&mut mock, &plain).is_ok());
        assert_eq!(mock.calls, 1);
    }
}
