//! Pure core for Linear GraphQL issue intake, validation, canonical versioning,
//! filtering, pagination aggregation, and offline snapshot admission.

pub(crate) mod decode;
mod fetch;
mod mapping;
mod verify;
mod wire;

#[cfg(test)]
mod tests;

pub use fetch::{
    admit_linear_into_implementer, poll_into_implementer, poll_linear_issues,
    poll_tracker_into_implementer, poll_via_issue_tracker,
};
pub use mapping::{
    classify_and_project, classify_and_project_tracked, linear_issue_to_tracked,
    project_linear_issue_to_work,
};
pub use verify::{canonical_issue_version, linear_blocker_dependency_id};
pub use wire::{admit_linear_snapshot, build_issues_query_request, parse_graphql_issues_page};

/// Schema tag for standalone offline Linear snapshots.
pub const LINEAR_SNAPSHOT_SCHEMA: &str = "kiln.linear-snapshot.v1";
/// Domain tag for canonical BLAKE3 Linear issue version digests.
pub const LINEAR_ISSUE_VERSION_DOMAIN: &str = "kiln.linear-issue.v1";
/// Domain tag for deterministic blocker dependency identities.
pub const LINEAR_BLOCKER_DEPENDENCY_DOMAIN: &str = "kiln.linear-blocker.v1";

/// Maximum accepted HTTP response or snapshot byte size (`4 MiB`).
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum GraphQL pagination pages allowed in one poll pass.
pub const MAX_POLL_PAGES: u32 = 20;
/// Maximum issues requested per GraphQL page.
pub const MAX_POLL_PAGE_SIZE: u8 = 50;
/// Maximum total issues retained across all pages of one poll or snapshot.
pub const MAX_POLL_RECORDS: usize = 500;
/// Maximum UTF-8 bytes accepted for a raw Linear issue title.
pub const MAX_ISSUE_TITLE_BYTES: usize = 460;
/// Maximum UTF-8 bytes accepted for a Linear issue description (`256 KiB`).
pub const MAX_ISSUE_DESCRIPTION_BYTES: usize = 262_144;
/// Maximum labels allowed on one Linear issue.
pub const MAX_ISSUE_LABELS: usize = 100;
/// Maximum relations / blockers allowed on one Linear issue.
pub const MAX_ISSUE_RELATIONS: usize = 64;
/// Maximum UTF-8 bytes accepted for a Linear issue ID.
pub const MAX_ISSUE_ID_BYTES: usize = 128;
/// Maximum UTF-8 bytes accepted for a Linear issue URL.
pub const MAX_URL_BYTES: usize = 2_048;
/// Maximum UTF-8 bytes accepted for a Linear branchName hint.
pub const MAX_BRANCH_NAME_BYTES: usize = 256;
/// Maximum UTF-8 bytes accepted for a GraphQL pagination cursor.
pub const MAX_CURSOR_BYTES: usize = 512;
/// Maximum GraphQL error messages inspected from one error response.
pub const MAX_GRAPHQL_ERRORS: usize = 16;

/// GraphQL document used for paginated Linear issue polling.
pub const LINEAR_ISSUES_QUERY: &str = r#"query KilnLinearIssues($first: Int!, $after: String, $filter: IssueFilter) {
  issues(first: $first, after: $after, filter: $filter) {
    nodes {
      id
      identifier
      title
      description
      priority
      url
      branchName
      updatedAt
      team {
        id
        key
      }
      state {
        name
        type
      }
      labels {
        nodes {
          name
        }
      }
      relations {
        nodes {
          type
          relatedIssue {
            id
            identifier
            state {
              type
            }
          }
        }
      }
      inverseRelations {
        nodes {
          type
          issue {
            id
            identifier
            state {
              type
            }
          }
        }
      }
    }
    pageInfo {
      hasNextPage
      endCursor
    }
  }
}"#;

/// Validated Linear team metadata on an issue.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LinearTeam {
    pub id: String,
    pub key: String,
}

/// Validated Linear workflow state on an issue.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LinearState {
    pub name: String,
    #[serde(rename = "type")]
    pub state_type: String,
}

/// One blocking Linear issue reference observed via `relations`, `inverseRelations`, or `blockedBy`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct LinearBlockerRef {
    pub identifier: String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub state_type: Option<String>,
}

impl LinearBlockerRef {
    /// Whether this blocker is still unresolved (not `completed` or `canceled`).
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self
            .state_type
            .as_deref()
            .is_some_and(|kind| crate::policy::CLOSED_STATE_TYPES.contains(&kind))
    }
}

/// Normalized, validated Linear issue observation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LinearIssue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    pub priority: u8,
    pub state: LinearState,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub team: Option<LinearTeam>,
    #[serde(default = "crate::defaults::empty_vec")]
    pub labels: Vec<String>,
    #[serde(default = "crate::defaults::empty_vec")]
    pub blocked_by: Vec<LinearBlockerRef>,
    pub updated_at: String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch_name: Option<String>,
}

/// One paginated Linear issues GraphQL query request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearPollRequest {
    pub team_key: Option<String>,
    pub team_id: Option<String>,
    pub state_types: std::collections::BTreeSet<String>,
    pub first: u8,
    pub after: Option<String>,
}

/// One decoded page of Linear issues.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearPollPage {
    pub issues: Vec<LinearIssue>,
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
}

/// Outcome of classifying one validated Linear issue against a [`crate::policy::LinearIntakePolicy`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinearIssueAdmission {
    /// Issue matched policy filters and projected to a canonical `ImplementationWork`.
    Work(Box<kiln_core::implementation::ImplementationWork>),
    /// Issue is in a terminal Linear state (`completed` or `canceled`).
    /// Never admitted as new work and never proves implementation completion.
    Closed {
        identifier: String,
        sequence: u64,
        source_version: kiln_core::types::ContentId,
    },
    /// Issue is open but filtered out by team, state, or label rules.
    Unselected {
        identifier: String,
        sequence: u64,
        source_version: kiln_core::types::ContentId,
    },
}

/// Pure result of admitting one offline Linear snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearSnapshotAdmission {
    pub admissions: Vec<LinearIssueAdmission>,
}

/// Summary printed by `kiln-linear-intake admit` and `kiln-linear-intake poll`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LinearPollSummary {
    pub admitted: usize,
    pub duplicate: usize,
    pub superseded: usize,
    pub stale: usize,
    pub closed: usize,
    pub unselected: usize,
}

/// Transport port for paginated Linear issue queries.
pub trait LinearPollTransport {
    fn fetch_issues_page(
        &mut self,
        request: &LinearPollRequest,
    ) -> kiln_provider_api::PortResult<LinearPollPage>;
}

/// Classify a non-2xx Linear HTTP status into a provider-neutral [`kiln_provider_api::PortFailure`].
#[must_use]
pub fn classify_http_status(status: u16) -> kiln_provider_api::PortFailure {
    match status {
        401 | 403 => crate::domain(
            "linear_unauthorized",
            "linear.http",
            "Linear API credentials were refused",
        ),
        429 => crate::unknown(
            "linear_rate_limited",
            "Linear API rate limit exceeded; retry with backoff",
        ),
        500..=599 => crate::infrastructure(
            "linear_server_error",
            &format!("Linear API returned transient HTTP {status}"),
        ),
        other => crate::infrastructure(
            "linear_http_status",
            &format!("Linear API returned HTTP {other}"),
        ),
    }
}
