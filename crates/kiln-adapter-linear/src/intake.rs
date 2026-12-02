//! Pure core for Linear GraphQL issue intake, validation, canonical versioning,
//! filtering, pagination aggregation, and offline snapshot admission.

use std::collections::{BTreeMap, BTreeSet};

use kiln_core::implementation::{
    AdmissionDecision, IMPLEMENTATION_WORK_SCHEMA, ImplementationWork, MAX_DEPENDENCIES,
    MAX_TITLE_BYTES, SourceRef, WorkSourceKind,
};
use kiln_core::types::{ContentId, ExternalRef};
use kiln_implementer::Implementer;
use kiln_provider_api::issue_tracker::{
    IssueDependency, IssueQuery, IssueStateCategory, IssueTrackerPort, TrackedIssue,
    checked_list_issues,
};
use kiln_provider_api::{PortFailure, PortResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::policy::{
    ADMISSIBLE_STATE_TYPES, CLOSED_STATE_TYPES, LinearIntakePolicy, MAX_FILTER_VALUE_BYTES,
    MAX_TEAM_ID_BYTES, bounded_id, valid_filter_value,
};
use crate::{
    domain, identifier_team_key, infrastructure, parse_iso8601_millis, unknown,
    valid_linear_identifier, valid_team_key,
};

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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinearTeam {
    pub id: String,
    pub key: String,
}

/// Validated Linear workflow state on an issue.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinearState {
    pub name: String,
    #[serde(rename = "type")]
    pub state_type: String,
}

/// One blocking Linear issue reference observed via `relations`, `inverseRelations`, or `blockedBy`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct LinearBlockerRef {
    pub identifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_type: Option<String>,
}

impl LinearBlockerRef {
    /// Whether this blocker is still unresolved (not `completed` or `canceled`).
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self
            .state_type
            .as_deref()
            .is_some_and(|kind| CLOSED_STATE_TYPES.contains(&kind))
    }
}

/// Normalized, validated Linear issue observation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinearIssue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub priority: u8,
    pub state: LinearState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<LinearTeam>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub blocked_by: Vec<LinearBlockerRef>,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
}

/// One paginated Linear issues GraphQL query request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearPollRequest {
    pub team_key: Option<String>,
    pub team_id: Option<String>,
    pub state_types: BTreeSet<String>,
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

/// Outcome of classifying one validated Linear issue against a [`LinearIntakePolicy`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinearIssueAdmission {
    /// Issue matched policy filters and projected to a canonical `ImplementationWork`.
    Work(Box<ImplementationWork>),
    /// Issue is in a terminal Linear state (`completed` or `canceled`).
    /// Never admitted as new work and never proves implementation completion.
    Closed {
        identifier: String,
        sequence: u64,
        source_version: ContentId,
    },
    /// Issue is open but filtered out by team, state, or label rules.
    Unselected {
        identifier: String,
        sequence: u64,
        source_version: ContentId,
    },
}

/// Pure result of admitting one offline Linear snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearSnapshotAdmission {
    pub admissions: Vec<LinearIssueAdmission>,
}

/// Summary printed by `kiln-linear-intake admit` and `kiln-linear-intake poll`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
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
    fn fetch_issues_page(&mut self, request: &LinearPollRequest) -> PortResult<LinearPollPage>;
}

/// Classify a non-2xx Linear HTTP status into a provider-neutral [`PortFailure`].
#[must_use]
pub fn classify_http_status(status: u16) -> PortFailure {
    match status {
        401 | 403 => domain(
            "linear_unauthorized",
            "linear.http",
            "Linear API credentials were refused",
        ),
        429 => unknown(
            "linear_rate_limited",
            "Linear API rate limit exceeded; retry with backoff",
        ),
        500..=599 => infrastructure(
            "linear_server_error",
            &format!("Linear API returned transient HTTP {status}"),
        ),
        other => infrastructure(
            "linear_http_status",
            &format!("Linear API returned HTTP {other}"),
        ),
    }
}

/// Build the GraphQL JSON request body for one [`LinearPollRequest`].
pub fn build_issues_query_request(request: &LinearPollRequest) -> PortResult<Value> {
    if request.first == 0 || request.first > MAX_POLL_PAGE_SIZE {
        return Err(domain(
            "linear_poll_page_size",
            "poll.first",
            "Linear page size must be in 1..=50",
        ));
    }
    if let Some(cursor) = &request.after
        && (cursor.is_empty()
            || cursor.len() > MAX_CURSOR_BYTES
            || cursor.chars().any(char::is_control))
    {
        return Err(domain(
            "linear_poll_cursor",
            "poll.after",
            "Linear pagination cursor is invalid or oversized",
        ));
    }
    let mut filter = serde_json::Map::new();
    let mut team_filter = serde_json::Map::new();
    if let Some(team_id) = &request.team_id {
        team_filter.insert("id".to_owned(), json!({ "eq": team_id }));
    }
    if let Some(team_key) = &request.team_key {
        team_filter.insert("key".to_owned(), json!({ "eq": team_key }));
    }
    if !team_filter.is_empty() {
        filter.insert("team".to_owned(), Value::Object(team_filter));
    }
    if !request.state_types.is_empty() {
        let types: Vec<&str> = request.state_types.iter().map(String::as_str).collect();
        filter.insert("state".to_owned(), json!({ "type": { "in": types } }));
    }
    let mut variables = serde_json::Map::new();
    variables.insert("first".to_owned(), json!(request.first));
    if let Some(cursor) = &request.after {
        variables.insert("after".to_owned(), json!(cursor));
    }
    if !filter.is_empty() {
        variables.insert("filter".to_owned(), Value::Object(filter));
    }
    Ok(json!({
        "query": LINEAR_ISSUES_QUERY,
        "variables": Value::Object(variables),
    }))
}

/// Parse and validate one Linear GraphQL issues response payload.
pub fn parse_graphql_issues_page(bytes: &[u8], max_nodes: u8) -> PortResult<LinearPollPage> {
    if bytes.is_empty() || bytes.len() > MAX_RESPONSE_BYTES {
        return Err(domain(
            "linear_response_bound",
            "response",
            "Linear response is empty or exceeds its byte bound",
        ));
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| {
        domain(
            "linear_response_json",
            "response",
            "Linear response is not valid JSON",
        )
    })?;
    let object = root.as_object().ok_or_else(|| {
        domain(
            "linear_response_shape",
            "response",
            "Linear GraphQL response must be a JSON object",
        )
    })?;
    check_graphql_errors(object)?;
    let issues_obj = object
        .get("data")
        .and_then(Value::as_object)
        .and_then(|data| data.get("issues"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            domain(
                "linear_response_shape",
                "response.data.issues",
                "Linear GraphQL response is missing data.issues",
            )
        })?;
    let nodes = issues_obj
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            domain(
                "linear_response_shape",
                "response.data.issues.nodes",
                "Linear GraphQL response is missing data.issues.nodes array",
            )
        })?;
    if nodes.len() > usize::from(max_nodes) {
        return Err(domain(
            "linear_page_bound",
            "response.data.issues.nodes",
            "Linear GraphQL page exceeds requested page size",
        ));
    }
    let page_info = issues_obj.get("pageInfo").and_then(Value::as_object);
    let has_next_page = page_info
        .and_then(|info| info.get("hasNextPage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let end_cursor = match page_info.and_then(|info| info.get("endCursor")) {
        None | Some(Value::Null) => None,
        Some(Value::String(cursor)) => {
            if cursor.is_empty()
                || cursor.len() > MAX_CURSOR_BYTES
                || cursor.chars().any(char::is_control)
            {
                return Err(domain(
                    "linear_cursor_bound",
                    "response.data.issues.pageInfo.endCursor",
                    "Linear pagination endCursor is empty, oversized, or malformed",
                ));
            }
            Some(cursor.clone())
        }
        Some(_) => {
            return Err(domain(
                "linear_cursor_shape",
                "response.data.issues.pageInfo.endCursor",
                "Linear pagination endCursor must be a string or null",
            ));
        }
    };
    if has_next_page && end_cursor.is_none() {
        return Err(domain(
            "linear_cursor_missing",
            "response.data.issues.pageInfo",
            "Linear GraphQL page reports hasNextPage=true without endCursor",
        ));
    }
    let mut issues = Vec::with_capacity(nodes.len());
    for node in nodes {
        issues.push(parse_issue_node(node)?);
    }
    Ok(LinearPollPage {
        issues,
        has_next_page,
        end_cursor,
    })
}

/// Inspect a GraphQL response object for non-empty `errors`.
pub(crate) fn check_graphql_errors(object: &serde_json::Map<String, Value>) -> PortResult<()> {
    let Some(errors_val) = object.get("errors") else {
        return Ok(());
    };
    if errors_val.is_null() {
        return Ok(());
    }
    let errors = errors_val.as_array().ok_or_else(|| {
        domain(
            "linear_graphql_error",
            "response.errors",
            "Linear GraphQL errors field is malformed",
        )
    })?;
    if errors.is_empty() {
        return Ok(());
    }
    let first_msg = errors
        .iter()
        .take(MAX_GRAPHQL_ERRORS)
        .filter_map(|err| err.get("message").and_then(Value::as_str))
        .next()
        .unwrap_or("Linear GraphQL operation returned an error");
    let sanitized: String = first_msg
        .chars()
        .filter(|ch| !ch.is_control())
        .take(256)
        .collect();
    Err(domain(
        "linear_graphql_error",
        "response.errors",
        &format!("Linear GraphQL error: {sanitized}"),
    ))
}

/// Admit one offline Linear snapshot file (`kiln.linear-snapshot.v1` or raw GraphQL issues response).
pub fn admit_linear_snapshot(
    policy: &LinearIntakePolicy,
    sequence: u64,
    bytes: &[u8],
) -> PortResult<LinearSnapshotAdmission> {
    policy.validate()?;
    if bytes.is_empty() || bytes.len() > MAX_RESPONSE_BYTES {
        return Err(domain(
            "linear_snapshot_bound",
            "snapshot",
            "Linear snapshot is empty or exceeds its byte bound",
        ));
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| {
        domain(
            "linear_snapshot_json",
            "snapshot",
            "Linear snapshot is not valid JSON",
        )
    })?;
    let object = root.as_object().ok_or_else(|| {
        domain(
            "linear_snapshot_shape",
            "snapshot",
            "Linear snapshot must be a JSON object",
        )
    })?;
    check_graphql_errors(object)?;

    let nodes: &[Value] = if let Some(schema) = object.get("schema").and_then(Value::as_str) {
        if schema != LINEAR_SNAPSHOT_SCHEMA {
            return Err(domain(
                "linear_snapshot_schema",
                "snapshot.schema",
                "Linear snapshot schema is unsupported",
            ));
        }
        object
            .get("issues")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                domain(
                    "linear_snapshot_issues",
                    "snapshot.issues",
                    "Linear snapshot is missing issues array",
                )
            })?
    } else if let Some(nodes) = object
        .get("data")
        .and_then(Value::as_object)
        .and_then(|data| data.get("issues"))
        .and_then(Value::as_object)
        .and_then(|issues| issues.get("nodes"))
        .and_then(Value::as_array)
    {
        nodes.as_slice()
    } else {
        return Err(domain(
            "linear_snapshot_shape",
            "snapshot",
            "Linear snapshot must contain either schema=kiln.linear-snapshot.v1 with issues or GraphQL data.issues.nodes",
        ));
    };

    if nodes.len() > MAX_POLL_RECORDS {
        return Err(domain(
            "linear_snapshot_record_bound",
            "snapshot.issues",
            "Linear snapshot exceeds maximum record bound",
        ));
    }
    let mut parsed = Vec::with_capacity(nodes.len());
    let mut seen_identifiers = BTreeSet::new();
    for node in nodes {
        let issue = parse_issue_node(node)?;
        if !seen_identifiers.insert(issue.identifier.clone()) {
            return Err(domain(
                "linear_snapshot_duplicate",
                "snapshot.issues",
                "Linear snapshot contains duplicate issue identifier",
            ));
        }
        parsed.push(issue);
    }
    parsed.sort_by(|left, right| left.identifier.cmp(&right.identifier));
    let mut admissions = Vec::with_capacity(parsed.len());
    for issue in &parsed {
        admissions.push(classify_and_project(policy, issue, Some(sequence))?);
    }
    Ok(LinearSnapshotAdmission { admissions })
}

/// Poll up to `max_pages` cursor-paginated pages from Linear and classify all observed issues.
///
/// Duplicate issues seen across pages retain the record with the highest `updatedAt` timestamp.
/// Exceeding `max_pages` while `hasNextPage` is still `true`, cursor cycles, or exceeding
/// `MAX_POLL_RECORDS` fails closed instead of silently truncating.
pub fn poll_linear_issues(
    policy: &LinearIntakePolicy,
    transport: &mut impl LinearPollTransport,
    max_pages: u32,
    sequence_override: Option<u64>,
) -> PortResult<Vec<LinearIssueAdmission>> {
    if max_pages == 0 || max_pages > MAX_POLL_PAGES {
        return Err(domain(
            "linear_poll_page_bound",
            "poll.max_pages",
            "Linear polling max_pages must be in 1..=20",
        ));
    }
    policy.validate()?;

    let mut records: BTreeMap<String, (u64, LinearIssue)> = BTreeMap::new();
    let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut pages_fetched = 0_u32;

    while pages_fetched < max_pages {
        let request = LinearPollRequest {
            team_key: policy.team_key.clone(),
            team_id: policy.team_id.clone(),
            state_types: policy.state_types.clone(),
            first: MAX_POLL_PAGE_SIZE,
            after: cursor.clone(),
        };
        let page = transport.fetch_issues_page(&request)?;
        pages_fetched += 1;
        if page.issues.len() > usize::from(MAX_POLL_PAGE_SIZE) {
            return Err(domain(
                "linear_page_bound",
                "poll.records",
                "Linear page exceeds its requested size",
            ));
        }
        for issue in page.issues {
            let updated_ms = validate_issue(&issue)?;
            match records.get(&issue.identifier) {
                Some((existing_ms, _)) if *existing_ms >= updated_ms => {}
                _ => {
                    records.insert(issue.identifier.clone(), (updated_ms, issue));
                }
            }
            if records.len() > MAX_POLL_RECORDS {
                return Err(domain(
                    "linear_poll_record_bound",
                    "poll.records",
                    "Linear poll exceeded maximum record bound",
                ));
            }
        }
        if !page.has_next_page {
            break;
        }
        let next_cursor = page.end_cursor.ok_or_else(|| {
            domain(
                "linear_cursor_missing",
                "poll.cursor",
                "Linear page reported hasNextPage without endCursor",
            )
        })?;
        if !seen_cursors.insert(next_cursor.clone()) {
            return Err(domain(
                "linear_cursor_cycle",
                "poll.cursor",
                "Linear pagination cursor repeated without making progress",
            ));
        }
        if pages_fetched >= max_pages {
            return Err(domain(
                "linear_poll_page_bound",
                "poll.max_pages",
                "Linear poll exceeded max_pages with more pages remaining",
            ));
        }
        cursor = Some(next_cursor);
    }

    let mut ordered: Vec<(u64, LinearIssue)> = records.into_values().collect();
    ordered.sort_by(|(left_ms, left), (right_ms, right)| {
        left_ms
            .cmp(right_ms)
            .then_with(|| left.identifier.cmp(&right.identifier))
    });
    let mut admissions = Vec::with_capacity(ordered.len());
    for (_, issue) in &ordered {
        admissions.push(classify_and_project(policy, issue, sequence_override)?);
    }
    Ok(admissions)
}

/// Admit a slice of [`LinearIssueAdmission`] values into the durable [`Implementer`] ledger.
pub fn admit_linear_into_implementer(
    admissions: &[LinearIssueAdmission],
    implementer: &mut Implementer,
) -> PortResult<LinearPollSummary> {
    let mut summary = LinearPollSummary::default();
    for admission in admissions {
        match admission {
            LinearIssueAdmission::Work(work) => match implementer.admit(work, None) {
                Ok(AdmissionDecision::Admitted { .. }) => summary.admitted += 1,
                Ok(AdmissionDecision::Duplicate { .. }) => summary.duplicate += 1,
                Ok(AdmissionDecision::Superseded { .. }) => summary.superseded += 1,
                Ok(AdmissionDecision::Stale { .. }) => summary.stale += 1,
                Err(error) => {
                    return Err(infrastructure(
                        "linear_ledger_admit",
                        &format!("Linear work could not be admitted into ledger: {error}"),
                    ));
                }
            },
            LinearIssueAdmission::Closed { .. } => summary.closed += 1,
            LinearIssueAdmission::Unselected { .. } => summary.unselected += 1,
        }
    }
    Ok(summary)
}

/// Poll Linear issues via `transport` and admit them into the durable [`Implementer`] ledger.
pub fn poll_into_implementer(
    policy: &LinearIntakePolicy,
    transport: &mut impl LinearPollTransport,
    max_pages: u32,
    sequence_override: Option<u64>,
    implementer: &mut Implementer,
) -> PortResult<LinearPollSummary> {
    let admissions = poll_linear_issues(policy, transport, max_pages, sequence_override)?;
    admit_linear_into_implementer(&admissions, implementer)
}

/// Convert one validated [`LinearIssue`] into a provider-neutral [`TrackedIssue`].
pub fn linear_issue_to_tracked(issue: &LinearIssue) -> PortResult<TrackedIssue> {
    let updated_at_ms = validate_issue(issue)?;
    let version = canonical_issue_version(issue, updated_at_ms)?;
    let issue_ref = ExternalRef::new("linear", "issue", &issue.identifier).map_err(|_| {
        domain(
            "linear_issue_identifier",
            "issue.identifier",
            "Linear issue identifier could not be encoded as ExternalRef",
        )
    })?;
    let state_category = if CLOSED_STATE_TYPES.contains(&issue.state.state_type.as_str()) {
        IssueStateCategory::Closed
    } else {
        IssueStateCategory::Open
    };
    let mut blocked_by = Vec::with_capacity(issue.blocked_by.len());
    for blocker in &issue.blocked_by {
        let blocker_ref =
            ExternalRef::new("linear", "issue", &blocker.identifier).map_err(|_| {
                domain(
                    "linear_issue_relations",
                    "issue.blockedBy",
                    "Linear blocker identifier could not be encoded as ExternalRef",
                )
            })?;
        blocked_by.push(IssueDependency {
            issue_ref: blocker_ref,
            native_id: blocker.identifier.clone(),
            state_category: if blocker.is_active() {
                IssueStateCategory::Open
            } else {
                IssueStateCategory::Closed
            },
        });
    }
    Ok(TrackedIssue {
        issue_ref,
        native_id: issue.identifier.clone(),
        provider_internal_id: Some(issue.id.clone()),
        scope_key: issue.team.as_ref().map(|t| t.key.clone()),
        scope_id: issue.team.as_ref().map(|t| t.id.clone()),
        title: issue.title.clone(),
        description: issue.description.clone(),
        state_name: issue.state.name.clone(),
        state_kind: issue.state.state_type.clone(),
        state_category,
        priority: issue.priority,
        labels: issue.labels.clone(),
        blocked_by,
        updated_at_ms,
        url: issue.url.clone(),
        branch_hint: issue.branch_name.clone(),
        version,
    })
}

/// Poll issues through the provider-neutral [`IssueTrackerPort`] and classify/project them
/// according to `policy`.
pub fn poll_via_issue_tracker(
    policy: &LinearIntakePolicy,
    tracker: &mut (impl IssueTrackerPort + ?Sized),
    max_pages: u32,
    sequence_override: Option<u64>,
) -> PortResult<Vec<LinearIssueAdmission>> {
    if max_pages == 0 || max_pages > MAX_POLL_PAGES {
        return Err(domain(
            "linear_poll_page_bound",
            "poll.max_pages",
            "Linear polling max_pages must be in 1..=20",
        ));
    }
    policy.validate()?;

    let mut records: BTreeMap<String, TrackedIssue> = BTreeMap::new();
    let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut pages_fetched = 0_u32;

    while pages_fetched < max_pages {
        let query = IssueQuery {
            scope_key: policy.team_key.clone(),
            scope_id: policy.team_id.clone(),
            state_kinds: policy.state_types.clone(),
            labels: BTreeSet::new(),
            cursor: cursor.clone(),
            limit: u16::from(MAX_POLL_PAGE_SIZE),
        };
        let page = checked_list_issues(tracker, &query)?;
        pages_fetched += 1;
        if page.issues.len() > usize::from(MAX_POLL_PAGE_SIZE) {
            return Err(domain(
                "linear_page_bound",
                "poll.records",
                "issue tracker page exceeds its requested size",
            ));
        }
        for issue in page.issues {
            validate_tracked_issue(&issue)?;
            match records.get(&issue.native_id) {
                Some(existing) if existing.updated_at_ms >= issue.updated_at_ms => {}
                _ => {
                    records.insert(issue.native_id.clone(), issue);
                }
            }
            if records.len() > MAX_POLL_RECORDS {
                return Err(domain(
                    "linear_poll_record_bound",
                    "poll.records",
                    "issue tracker poll exceeded maximum record bound",
                ));
            }
        }
        if !page.has_next_page {
            break;
        }
        let next_cursor = page.next_cursor.ok_or_else(|| {
            domain(
                "linear_cursor_missing",
                "poll.cursor",
                "issue tracker page reported has_next_page without next_cursor",
            )
        })?;
        if !seen_cursors.insert(next_cursor.clone()) {
            return Err(domain(
                "linear_cursor_cycle",
                "poll.cursor",
                "issue tracker pagination cursor repeated without making progress",
            ));
        }
        if pages_fetched >= max_pages {
            return Err(domain(
                "linear_poll_page_bound",
                "poll.max_pages",
                "issue tracker poll exceeded max_pages with more pages remaining",
            ));
        }
        cursor = Some(next_cursor);
    }

    let mut ordered: Vec<TrackedIssue> = records.into_values().collect();
    ordered.sort_by(|left, right| {
        left.updated_at_ms
            .cmp(&right.updated_at_ms)
            .then_with(|| left.native_id.cmp(&right.native_id))
    });
    let mut admissions = Vec::with_capacity(ordered.len());
    for issue in &ordered {
        admissions.push(classify_and_project_tracked(
            policy,
            issue,
            sequence_override,
        )?);
    }
    Ok(admissions)
}

/// Poll issues via [`IssueTrackerPort`] and admit them into the durable [`Implementer`] ledger.
pub fn poll_tracker_into_implementer(
    policy: &LinearIntakePolicy,
    tracker: &mut (impl IssueTrackerPort + ?Sized),
    max_pages: u32,
    sequence_override: Option<u64>,
    implementer: &mut Implementer,
) -> PortResult<LinearPollSummary> {
    let admissions = poll_via_issue_tracker(policy, tracker, max_pages, sequence_override)?;
    admit_linear_into_implementer(&admissions, implementer)
}

/// Classify and project one provider-neutral [`TrackedIssue`] against `policy`.
pub fn classify_and_project_tracked(
    policy: &LinearIntakePolicy,
    issue: &TrackedIssue,
    sequence_override: Option<u64>,
) -> PortResult<LinearIssueAdmission> {
    validate_tracked_issue(issue)?;
    let sequence = sequence_override.unwrap_or(issue.updated_at_ms);
    if issue.state_category == IssueStateCategory::Closed {
        return Ok(LinearIssueAdmission::Closed {
            identifier: issue.native_id.clone(),
            sequence,
            source_version: issue.version.clone(),
        });
    }
    if !tracked_matches_policy(policy, issue) {
        return Ok(LinearIssueAdmission::Unselected {
            identifier: issue.native_id.clone(),
            sequence,
            source_version: issue.version.clone(),
        });
    }
    let priority = policy.priority_map.map(issue.priority)?;
    let title = format!("{}: {}", issue.native_id, issue.title.trim());
    if title.len() > MAX_TITLE_BYTES {
        return Err(domain(
            "linear_issue_title_bound",
            "issue.title",
            "projected Linear work title exceeds Kiln MAX_TITLE_BYTES",
        ));
    }
    let mut dependencies = policy.dependencies.clone();
    let mut seen_deps: BTreeSet<String> = dependencies
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    let mut active_blockers: Vec<&str> = issue
        .blocked_by
        .iter()
        .filter(|dep| dep.state_category == IssueStateCategory::Open)
        .map(|dep| dep.native_id.as_str())
        .collect();
    active_blockers.sort_unstable();
    active_blockers.dedup();
    for blocker_id in active_blockers {
        let dep_id = linear_blocker_dependency_id(&policy.repository, blocker_id)?;
        if seen_deps.insert(dep_id.as_str().to_owned()) {
            dependencies.push(dep_id);
        }
    }
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(domain(
            "linear_issue_dependencies_bound",
            "issue.blockedBy",
            "projected Linear dependencies exceed Kiln MAX_DEPENDENCIES",
        ));
    }
    let alias = SourceRef {
        kind: WorkSourceKind::LinearIssue,
        source: issue.issue_ref.clone(),
        native_id: issue.native_id.clone(),
        version: issue.version.clone(),
    };
    Ok(LinearIssueAdmission::Work(Box::new(ImplementationWork {
        schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: sequence,
        actor: policy.actor.clone(),
        repository: policy.repository.clone(),
        project: policy.project.clone(),
        base: policy.base.clone(),
        title,
        requested_outcome: policy.requested_outcome.clone(),
        acceptance: policy.acceptance.clone(),
        dependencies,
        permitted_paths: policy.permitted_paths.clone(),
        permitted_effects: policy.permitted_effects.clone(),
        verification_profile: policy.verification_profile.clone(),
        budget: policy.budget,
        terminal_policy: policy.terminal_policy,
        priority,
        aliases: vec![alias],
    })))
}

fn validate_tracked_issue(issue: &TrackedIssue) -> PortResult<()> {
    issue.issue_ref.validate()?;
    if !valid_linear_identifier(&issue.native_id) {
        return Err(domain(
            "linear_issue_identifier",
            "issue.native_id",
            "tracked Linear issue identifier is malformed",
        ));
    }
    if issue.title.trim().is_empty()
        || issue.title.len() > MAX_ISSUE_TITLE_BYTES
        || issue.title.contains('\0')
    {
        return Err(domain(
            "linear_issue_title",
            "issue.title",
            "tracked issue title is empty, oversized, or contains NUL",
        ));
    }
    if issue.priority > 4 {
        return Err(domain(
            "linear_issue_priority",
            "issue.priority",
            "tracked issue priority must be in 0..=4",
        ));
    }
    if issue.updated_at_ms == 0 {
        return Err(domain(
            "linear_issue_updated_at",
            "issue.updated_at_ms",
            "tracked issue updated_at_ms must be positive",
        ));
    }
    Ok(())
}

fn tracked_matches_policy(policy: &LinearIntakePolicy, issue: &TrackedIssue) -> bool {
    if let Some(expected_key) = &policy.team_key {
        let id_team_matches = identifier_team_key(&issue.native_id)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(expected_key));
        let payload_team_matches = issue
            .scope_key
            .as_deref()
            .is_none_or(|key| key.eq_ignore_ascii_case(expected_key));
        if !id_team_matches || !payload_team_matches {
            return false;
        }
    }
    if let Some(expected_id) = &policy.team_id
        && issue.scope_id.as_deref() != Some(expected_id.as_str())
    {
        return false;
    }
    if !policy.state_types.is_empty() && !policy.state_types.contains(&issue.state_kind) {
        return false;
    }
    if !policy.state_names.is_empty() && !policy.state_names.contains(&issue.state_name) {
        return false;
    }
    if !policy.labels.is_empty()
        && !issue
            .labels
            .iter()
            .any(|label| policy.labels.contains(label))
    {
        return false;
    }
    if !policy.exclude_labels.is_empty()
        && issue
            .labels
            .iter()
            .any(|label| policy.exclude_labels.contains(label))
    {
        return false;
    }
    true
}

/// Classify one validated [`LinearIssue`] against `policy` and project admitted issues
/// to [`ImplementationWork`].
pub fn classify_and_project(
    policy: &LinearIntakePolicy,
    issue: &LinearIssue,
    sequence_override: Option<u64>,
) -> PortResult<LinearIssueAdmission> {
    let updated_ms = validate_issue(issue)?;
    let sequence = sequence_override.unwrap_or(updated_ms);
    let source_version = canonical_issue_version(issue, updated_ms)?;

    if CLOSED_STATE_TYPES.contains(&issue.state.state_type.as_str()) {
        return Ok(LinearIssueAdmission::Closed {
            identifier: issue.identifier.clone(),
            sequence,
            source_version,
        });
    }
    if !matches_policy_filters(policy, issue) {
        return Ok(LinearIssueAdmission::Unselected {
            identifier: issue.identifier.clone(),
            sequence,
            source_version,
        });
    }
    let work = project_linear_issue_to_work(policy, issue, sequence)?;
    Ok(LinearIssueAdmission::Work(Box::new(work)))
}

/// Project one validated open [`LinearIssue`] into a canonical [`ImplementationWork`].
pub fn project_linear_issue_to_work(
    policy: &LinearIntakePolicy,
    issue: &LinearIssue,
    sequence: u64,
) -> PortResult<ImplementationWork> {
    let updated_ms = validate_issue(issue)?;
    let source_version = canonical_issue_version(issue, updated_ms)?;
    let priority = policy.priority_map.map(issue.priority)?;
    let title = format!("{}: {}", issue.identifier, issue.title.trim());
    if title.len() > MAX_TITLE_BYTES {
        return Err(domain(
            "linear_issue_title_bound",
            "issue.title",
            "projected Linear work title exceeds Kiln MAX_TITLE_BYTES",
        ));
    }

    let mut dependencies = policy.dependencies.clone();
    let mut seen_deps: BTreeSet<String> = dependencies
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    let mut active_blockers: Vec<&str> = issue
        .blocked_by
        .iter()
        .filter(|blocker| blocker.is_active())
        .map(|blocker| blocker.identifier.as_str())
        .collect();
    active_blockers.sort_unstable();
    active_blockers.dedup();
    for blocker_id in active_blockers {
        let dep_id = linear_blocker_dependency_id(&policy.repository, blocker_id)?;
        if seen_deps.insert(dep_id.as_str().to_owned()) {
            dependencies.push(dep_id);
        }
    }
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(domain(
            "linear_issue_dependencies_bound",
            "issue.blockedBy",
            "projected Linear dependencies exceed Kiln MAX_DEPENDENCIES",
        ));
    }

    let alias = SourceRef {
        kind: WorkSourceKind::LinearIssue,
        source: ExternalRef::new("linear", "issue", &issue.identifier).map_err(|_| {
            domain(
                "linear_issue_identifier",
                "issue.identifier",
                "Linear issue identifier could not be encoded as ExternalRef",
            )
        })?,
        native_id: issue.identifier.clone(),
        version: source_version,
    };

    Ok(ImplementationWork {
        schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: sequence,
        actor: policy.actor.clone(),
        repository: policy.repository.clone(),
        project: policy.project.clone(),
        base: policy.base.clone(),
        title,
        requested_outcome: policy.requested_outcome.clone(),
        acceptance: policy.acceptance.clone(),
        dependencies,
        permitted_paths: policy.permitted_paths.clone(),
        permitted_effects: policy.permitted_effects.clone(),
        verification_profile: policy.verification_profile.clone(),
        budget: policy.budget,
        terminal_policy: policy.terminal_policy,
        priority,
        aliases: vec![alias],
    })
}

/// Deterministic BLAKE3 `ContentId` representing an unresolved Linear blocker issue.
pub fn linear_blocker_dependency_id(
    repository: &str,
    blocker_identifier: &str,
) -> PortResult<ContentId> {
    let mut bytes = Vec::new();
    push_field(&mut bytes, LINEAR_BLOCKER_DEPENDENCY_DOMAIN)?;
    push_field(&mut bytes, &repository.to_ascii_lowercase())?;
    push_field(&mut bytes, blocker_identifier)?;
    ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string()).map_err(|_| {
        domain(
            "linear_blocker_identity",
            "issue.blockedBy",
            "blocker dependency identity could not be encoded",
        )
    })
}

/// Compute the deterministic BLAKE3 `version` digest over canonicalized Linear issue bytes.
pub fn canonical_issue_version(issue: &LinearIssue, updated_at_ms: u64) -> PortResult<ContentId> {
    let mut bytes = Vec::new();
    push_field(&mut bytes, LINEAR_ISSUE_VERSION_DOMAIN)?;
    push_field(&mut bytes, &issue.id)?;
    push_field(&mut bytes, &issue.identifier)?;
    push_field(&mut bytes, issue.title.trim())?;
    push_field(&mut bytes, issue.description.as_deref().unwrap_or(""))?;
    bytes.push(issue.priority);
    push_field(&mut bytes, &issue.state.state_type)?;
    push_field(&mut bytes, &issue.state.name)?;
    if let Some(team) = &issue.team {
        bytes.push(1);
        push_field(&mut bytes, &team.id)?;
        push_field(&mut bytes, &team.key)?;
    } else {
        bytes.push(0);
    }
    let mut labels: Vec<&str> = issue.labels.iter().map(String::as_str).collect();
    labels.sort_unstable();
    labels.dedup();
    let label_count = u32::try_from(labels.len()).map_err(|_| {
        domain(
            "linear_issue_encoding",
            "issue.labels",
            "Linear issue labels exceed encoding bound",
        )
    })?;
    bytes.extend_from_slice(&label_count.to_be_bytes());
    for label in labels {
        push_field(&mut bytes, label)?;
    }
    let mut blockers: Vec<&LinearBlockerRef> = issue.blocked_by.iter().collect();
    blockers.sort();
    blockers.dedup();
    let blocker_count = u32::try_from(blockers.len()).map_err(|_| {
        domain(
            "linear_issue_encoding",
            "issue.blockedBy",
            "Linear issue blockers exceed encoding bound",
        )
    })?;
    bytes.extend_from_slice(&blocker_count.to_be_bytes());
    for blocker in blockers {
        push_field(&mut bytes, &blocker.identifier)?;
        push_field(&mut bytes, blocker.state_type.as_deref().unwrap_or(""))?;
    }
    push_field(&mut bytes, issue.url.as_deref().unwrap_or(""))?;
    push_field(&mut bytes, issue.branch_name.as_deref().unwrap_or(""))?;
    bytes.extend_from_slice(&updated_at_ms.to_be_bytes());
    ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string()).map_err(|_| {
        domain(
            "linear_issue_version",
            "issue",
            "Linear issue version identity could not be encoded",
        )
    })
}

fn matches_policy_filters(policy: &LinearIntakePolicy, issue: &LinearIssue) -> bool {
    if let Some(expected_key) = &policy.team_key {
        let id_team_matches = identifier_team_key(&issue.identifier)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(expected_key));
        let payload_team_matches = issue
            .team
            .as_ref()
            .is_none_or(|team| team.key.eq_ignore_ascii_case(expected_key));
        if !id_team_matches || !payload_team_matches {
            return false;
        }
    }
    if let Some(expected_id) = &policy.team_id {
        let Some(team) = &issue.team else {
            return false;
        };
        if team.id != *expected_id {
            return false;
        }
    }
    if !policy.state_types.is_empty() && !policy.state_types.contains(&issue.state.state_type) {
        return false;
    }
    if !policy.state_names.is_empty() && !policy.state_names.contains(&issue.state.name) {
        return false;
    }
    if !policy.labels.is_empty()
        && !issue
            .labels
            .iter()
            .any(|label| policy.labels.contains(label))
    {
        return false;
    }
    if !policy.exclude_labels.is_empty()
        && issue
            .labels
            .iter()
            .any(|label| policy.exclude_labels.contains(label))
    {
        return false;
    }
    true
}

fn validate_issue(issue: &LinearIssue) -> PortResult<u64> {
    if !bounded_id(&issue.id, MAX_ISSUE_ID_BYTES) {
        return Err(domain(
            "linear_issue_id",
            "issue.id",
            "Linear issue id is empty, oversized, or malformed",
        ));
    }
    if !valid_linear_identifier(&issue.identifier) {
        return Err(domain(
            "linear_issue_identifier",
            "issue.identifier",
            "Linear issue identifier must match <TEAM>-<N> (e.g. ENG-123)",
        ));
    }
    if issue.title.trim().is_empty()
        || issue.title.len() > MAX_ISSUE_TITLE_BYTES
        || issue.title.contains('\0')
        || issue.title.chars().any(|ch| ch.is_control() && ch != '\t')
    {
        return Err(domain(
            "linear_issue_title",
            "issue.title",
            "Linear issue title is empty, oversized, or contains control characters",
        ));
    }
    if let Some(desc) = &issue.description
        && (desc.len() > MAX_ISSUE_DESCRIPTION_BYTES || desc.contains('\0'))
    {
        return Err(domain(
            "linear_issue_description",
            "issue.description",
            "Linear issue description exceeds its byte bound or contains NUL",
        ));
    }
    if issue.priority > 4 {
        return Err(domain(
            "linear_issue_priority",
            "issue.priority",
            "Linear issue priority must be in 0..=4",
        ));
    }
    if !ADMISSIBLE_STATE_TYPES.contains(&issue.state.state_type.as_str())
        && !CLOSED_STATE_TYPES.contains(&issue.state.state_type.as_str())
    {
        return Err(domain(
            "linear_issue_state",
            "issue.state.type",
            "Linear issue state type is unsupported",
        ));
    }
    if !valid_filter_value(&issue.state.name) {
        return Err(domain(
            "linear_issue_state",
            "issue.state.name",
            "Linear issue state name is empty, oversized, or malformed",
        ));
    }
    if let Some(team) = &issue.team
        && (!bounded_id(&team.id, MAX_TEAM_ID_BYTES) || !valid_team_key(&team.key))
    {
        return Err(domain(
            "linear_issue_team",
            "issue.team",
            "Linear issue team metadata is malformed",
        ));
    }
    if issue.labels.len() > MAX_ISSUE_LABELS
        || issue.labels.iter().any(|label| !valid_filter_value(label))
    {
        return Err(domain(
            "linear_issue_labels",
            "issue.labels",
            "Linear issue labels exceed bound or contain malformed names",
        ));
    }
    if issue.blocked_by.len() > MAX_ISSUE_RELATIONS {
        return Err(domain(
            "linear_issue_relations",
            "issue.relations",
            "Linear issue relations exceed bound",
        ));
    }
    for blocker in &issue.blocked_by {
        if !valid_linear_identifier(&blocker.identifier) {
            return Err(domain(
                "linear_issue_relations",
                "issue.blockedBy",
                "Linear blocker identifier is malformed",
            ));
        }
        if let Some(state_type) = &blocker.state_type
            && !ADMISSIBLE_STATE_TYPES.contains(&state_type.as_str())
            && !CLOSED_STATE_TYPES.contains(&state_type.as_str())
        {
            return Err(domain(
                "linear_issue_relations",
                "issue.blockedBy.state",
                "Linear blocker state type is unsupported",
            ));
        }
    }
    if let Some(url) = &issue.url
        && (url.is_empty()
            || url.len() > MAX_URL_BYTES
            || !(url.starts_with("https://") || url.starts_with("http://"))
            || !url.bytes().all(|byte| (0x21..=0x7e).contains(&byte)))
    {
        return Err(domain(
            "linear_issue_url",
            "issue.url",
            "Linear issue URL is malformed or oversized",
        ));
    }
    if let Some(branch) = &issue.branch_name
        && (branch.is_empty()
            || branch.len() > MAX_BRANCH_NAME_BYTES
            || branch
                .chars()
                .any(|ch| ch.is_control() || ch.is_ascii_whitespace()))
    {
        return Err(domain(
            "linear_issue_branch",
            "issue.branchName",
            "Linear issue branchName is malformed or oversized",
        ));
    }
    let updated_ms = parse_iso8601_millis(&issue.updated_at).ok_or_else(|| {
        domain(
            "linear_issue_updated_at",
            "issue.updatedAt",
            "Linear issue updatedAt must be a valid RFC 3339 UTC timestamp",
        )
    })?;
    if updated_ms == 0 {
        return Err(domain(
            "linear_issue_updated_at",
            "issue.updatedAt",
            "Linear issue updatedAt must be positive",
        ));
    }
    Ok(updated_ms)
}

fn parse_issue_node(node: &Value) -> PortResult<LinearIssue> {
    let obj = node.as_object().ok_or_else(|| {
        domain(
            "linear_issue_shape",
            "issue",
            "Linear issue node must be a JSON object",
        )
    })?;
    let id = required_string(obj, "id", "issue.id")?;
    let identifier = required_string(obj, "identifier", "issue.identifier")?;
    let title = required_string(obj, "title", "issue.title")?;
    let description = optional_string(obj, "description", "issue.description")?;
    let priority = parse_priority_field(obj.get("priority"))?;
    let updated_at = required_string(obj, "updatedAt", "issue.updatedAt")?;
    let url = optional_string(obj, "url", "issue.url")?;
    let branch_name = optional_string(obj, "branchName", "issue.branchName")?;

    let state_obj = obj.get("state").and_then(Value::as_object).ok_or_else(|| {
        domain(
            "linear_issue_state",
            "issue.state",
            "Linear issue state object is missing",
        )
    })?;
    let state = LinearState {
        name: required_string(state_obj, "name", "issue.state.name")?,
        state_type: required_string(state_obj, "type", "issue.state.type")?,
    };

    let team = match obj.get("team") {
        None | Some(Value::Null) => None,
        Some(Value::Object(team_obj)) => Some(LinearTeam {
            id: required_string(team_obj, "id", "issue.team.id")?,
            key: required_string(team_obj, "key", "issue.team.key")?,
        }),
        Some(_) => {
            return Err(domain(
                "linear_issue_team",
                "issue.team",
                "Linear issue team must be an object or null",
            ));
        }
    };

    let labels = parse_labels_field(obj.get("labels"))?;
    let blocked_by = parse_blockers(obj)?;

    let issue = LinearIssue {
        id,
        identifier,
        title,
        description,
        priority,
        state,
        team,
        labels,
        blocked_by,
        updated_at,
        url,
        branch_name,
    };
    validate_issue(&issue)?;
    Ok(issue)
}

fn required_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    field: &str,
) -> PortResult<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            domain(
                "linear_issue_field",
                field,
                &format!("Linear issue field {key} is missing or not a string"),
            )
        })
}

fn optional_string(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    field: &str,
) -> PortResult<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(domain(
            "linear_issue_field",
            field,
            &format!("Linear issue field {key} must be a string or null"),
        )),
    }
}

fn parse_priority_field(value: Option<&Value>) -> PortResult<u8> {
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(num)) => {
            if let Some(u) = num.as_u64() {
                u8::try_from(u).ok().filter(|p| *p <= 4).ok_or_else(|| {
                    domain(
                        "linear_issue_priority",
                        "issue.priority",
                        "Linear issue priority must be in 0..=4",
                    )
                })
            } else if let Some(f) = num.as_f64() {
                if f.is_finite() && (0.0..=4.0).contains(&f) && f.fract() == 0.0 {
                    Ok(f as u8)
                } else {
                    Err(domain(
                        "linear_issue_priority",
                        "issue.priority",
                        "Linear issue priority must be an integer in 0..=4",
                    ))
                }
            } else {
                Err(domain(
                    "linear_issue_priority",
                    "issue.priority",
                    "Linear issue priority must be in 0..=4",
                ))
            }
        }
        Some(_) => Err(domain(
            "linear_issue_priority",
            "issue.priority",
            "Linear issue priority must be a number in 0..=4",
        )),
    }
}

fn parse_labels_field(value: Option<&Value>) -> PortResult<Vec<String>> {
    let nodes: &[Value] = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(arr)) => arr.as_slice(),
        Some(Value::Object(obj)) => obj
            .get("nodes")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                domain(
                    "linear_issue_labels",
                    "issue.labels",
                    "Linear labels object must contain a nodes array",
                )
            })?,
        Some(_) => {
            return Err(domain(
                "linear_issue_labels",
                "issue.labels",
                "Linear labels must be a GraphQL connection or array",
            ));
        }
    };
    if nodes.len() > MAX_ISSUE_LABELS {
        return Err(domain(
            "linear_issue_labels",
            "issue.labels",
            "Linear issue labels exceed maximum bound",
        ));
    }
    let mut out = Vec::with_capacity(nodes.len());
    for entry in nodes {
        let name = match entry {
            Value::String(s) => s.as_str(),
            Value::Object(o) => o.get("name").and_then(Value::as_str).ok_or_else(|| {
                domain(
                    "linear_issue_labels",
                    "issue.labels",
                    "Linear label object is missing name",
                )
            })?,
            _ => {
                return Err(domain(
                    "linear_issue_labels",
                    "issue.labels",
                    "Linear label entry is malformed",
                ));
            }
        };
        if name.len() > MAX_FILTER_VALUE_BYTES || !valid_filter_value(name) {
            return Err(domain(
                "linear_issue_labels",
                "issue.labels",
                "Linear label name is empty, oversized, or malformed",
            ));
        }
        out.push(name.to_owned());
    }
    Ok(out)
}

fn extract_connection_nodes<'a>(value: Option<&'a Value>, field: &str) -> PortResult<&'a [Value]> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(arr)) => Ok(arr.as_slice()),
        Some(Value::Object(obj)) => obj
            .get("nodes")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                domain(
                    "linear_issue_relations",
                    field,
                    "Linear relation connection must contain a nodes array",
                )
            }),
        Some(_) => Err(domain(
            "linear_issue_relations",
            field,
            "Linear relation field must be a GraphQL connection or array",
        )),
    }
}

fn parse_blockers(obj: &serde_json::Map<String, Value>) -> PortResult<Vec<LinearBlockerRef>> {
    let mut blockers = Vec::new();
    let mut relation_count = 0usize;

    // 1. Direct `relations` where type is `blockedBy` / `blocked_by`.
    for entry in extract_connection_nodes(obj.get("relations"), "issue.relations")? {
        relation_count += 1;
        if relation_count > MAX_ISSUE_RELATIONS {
            return Err(domain(
                "linear_issue_relations",
                "issue.relations",
                "Linear issue relations exceed bound",
            ));
        }
        let rel = entry.as_object().ok_or_else(|| {
            domain(
                "linear_issue_relations",
                "issue.relations",
                "Linear relation node must be an object",
            )
        })?;
        let rel_type = rel.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(rel_type, "blockedBy" | "blocked_by") {
            let related = rel
                .get("relatedIssue")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    domain(
                        "linear_issue_relations",
                        "issue.relations.relatedIssue",
                        "blockedBy relation is missing relatedIssue",
                    )
                })?;
            blockers.push(parse_blocker_issue_object(related)?);
        }
    }

    // 2. `inverseRelations` where type is `blocks` (the source `issue` blocks this issue).
    for entry in extract_connection_nodes(obj.get("inverseRelations"), "issue.inverseRelations")? {
        relation_count += 1;
        if relation_count > MAX_ISSUE_RELATIONS {
            return Err(domain(
                "linear_issue_relations",
                "issue.inverseRelations",
                "Linear issue inverseRelations exceed bound",
            ));
        }
        let rel = entry.as_object().ok_or_else(|| {
            domain(
                "linear_issue_relations",
                "issue.inverseRelations",
                "Linear inverseRelation node must be an object",
            )
        })?;
        let rel_type = rel.get("type").and_then(Value::as_str).unwrap_or("");
        if rel_type == "blocks" {
            let source_issue = rel.get("issue").and_then(Value::as_object).ok_or_else(|| {
                domain(
                    "linear_issue_relations",
                    "issue.inverseRelations.issue",
                    "blocks inverseRelation is missing issue",
                )
            })?;
            blockers.push(parse_blocker_issue_object(source_issue)?);
        }
    }

    // 3. Direct `blockedBy` convenience array/connection in snapshots.
    for entry in extract_connection_nodes(obj.get("blockedBy"), "issue.blockedBy")? {
        relation_count += 1;
        if relation_count > MAX_ISSUE_RELATIONS {
            return Err(domain(
                "linear_issue_relations",
                "issue.blockedBy",
                "Linear issue blockedBy exceeds bound",
            ));
        }
        match entry {
            Value::String(id) => blockers.push(LinearBlockerRef {
                identifier: id.clone(),
                state_type: None,
            }),
            Value::Object(blocker_obj) => blockers.push(parse_blocker_issue_object(blocker_obj)?),
            _ => {
                return Err(domain(
                    "linear_issue_relations",
                    "issue.blockedBy",
                    "Linear blockedBy entry must be a string identifier or issue object",
                ));
            }
        }
    }

    blockers.sort();
    blockers.dedup();
    Ok(blockers)
}

fn parse_blocker_issue_object(
    obj: &serde_json::Map<String, Value>,
) -> PortResult<LinearBlockerRef> {
    let identifier = required_string(obj, "identifier", "issue.blockedBy.identifier")?;
    let state_type = match obj.get("state") {
        None | Some(Value::Null) => None,
        Some(Value::Object(state_obj)) => state_obj
            .get("type")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        Some(Value::String(state_type)) => Some(state_type.clone()),
        Some(_) => {
            return Err(domain(
                "linear_issue_relations",
                "issue.blockedBy.state",
                "Linear blocker state is malformed",
            ));
        }
    };
    Ok(LinearBlockerRef {
        identifier,
        state_type,
    })
}

fn push_field(bytes: &mut Vec<u8>, value: &str) -> PortResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        domain(
            "linear_issue_encoding",
            "issue",
            "Linear issue field exceeds canonical encoding bound",
        )
    })?;
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(value.as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::tests::sample_policy;
    use kiln_core::implementation::{Eligibility, Enrollment, WorkLedger};

    #[allow(clippy::too_many_arguments)]
    fn graphql_issue(
        id: &str,
        identifier: &str,
        title: &str,
        priority: u8,
        state_name: &str,
        state_type: &str,
        team_key: &str,
        labels: &[&str],
        updated_at: &str,
    ) -> Value {
        json!({
            "id": id,
            "identifier": identifier,
            "title": title,
            "description": "Bounded issue description",
            "priority": priority,
            "url": format!("https://linear.app/onix/issue/{identifier}"),
            "branchName": format!("eng/{}", identifier.to_ascii_lowercase()),
            "updatedAt": updated_at,
            "team": { "id": format!("team-{team_key}"), "key": team_key },
            "state": { "name": state_name, "type": state_type },
            "labels": {
                "nodes": labels.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>()
            },
            "relations": { "nodes": [] },
            "inverseRelations": { "nodes": [] }
        })
    }

    #[test]
    fn snapshot_admission_projects_work_maps_priority_filters_team_state_labels_and_dedups() {
        let mut policy = sample_policy();
        policy.labels = BTreeSet::from(["kiln".to_owned()]);
        policy.exclude_labels = BTreeSet::from(["wontfix".to_owned()]);
        policy.state_types = BTreeSet::from(["unstarted".to_owned(), "started".to_owned()]);

        let snapshot = json!({
            "schema": LINEAR_SNAPSHOT_SCHEMA,
            "issues": [
                graphql_issue("id-1", "ENG-101", "Urgent task", 1, "Todo", "unstarted", "ENG", &["kiln"], "2026-12-02T10:00:00.000Z"),
                graphql_issue("id-2", "ENG-102", "Low task", 4, "In Progress", "started", "ENG", &["kiln", "backend"], "2026-12-02T10:01:00.000Z"),
                graphql_issue("id-3", "ENG-103", "Missing label", 2, "Todo", "unstarted", "ENG", &["other"], "2026-12-02T10:02:00.000Z"),
                graphql_issue("id-4", "ENG-104", "Excluded label", 2, "Todo", "unstarted", "ENG", &["kiln", "wontfix"], "2026-12-02T10:03:00.000Z"),
                graphql_issue("id-5", "ENG-105", "Wrong state", 2, "Backlog", "backlog", "ENG", &["kiln"], "2026-12-02T10:04:00.000Z"),
                graphql_issue("id-6", "OPS-106", "Wrong team", 1, "Todo", "unstarted", "OPS", &["kiln"], "2026-12-02T10:05:00.000Z"),
                graphql_issue("id-7", "ENG-107", "Done issue", 1, "Done", "completed", "ENG", &["kiln"], "2026-12-02T10:06:00.000Z"),
            ]
        });
        let bytes = serde_json::to_vec(&snapshot).unwrap_or_else(|_| unreachable!());
        let admission = admit_linear_snapshot(&policy, 7, &bytes)
            .unwrap_or_else(|error| unreachable!("{error:?}"));

        let works: Vec<&ImplementationWork> = admission
            .admissions
            .iter()
            .filter_map(|item| match item {
                LinearIssueAdmission::Work(w) => Some(w.as_ref()),
                _ => None,
            })
            .collect();
        let closed_count = admission
            .admissions
            .iter()
            .filter(|item| matches!(item, LinearIssueAdmission::Closed { .. }))
            .count();
        let unselected_count = admission
            .admissions
            .iter()
            .filter(|item| matches!(item, LinearIssueAdmission::Unselected { .. }))
            .count();

        assert_eq!(works.len(), 2);
        assert_eq!(closed_count, 1);
        assert_eq!(unselected_count, 4);

        let first = works.first().unwrap_or_else(|| unreachable!());
        let second = works.get(1).unwrap_or_else(|| unreachable!());
        assert_eq!(first.title, "ENG-101: Urgent task");
        assert_eq!(first.priority, 100);
        assert_eq!(second.title, "ENG-102: Low task");
        assert_eq!(second.priority, 25);

        let alias = first.aliases.first().unwrap_or_else(|| unreachable!());
        assert_eq!(alias.kind, WorkSourceKind::LinearIssue);
        assert_eq!(alias.native_id, "ENG-101");
        assert_eq!(alias.source.provider_namespace.as_str(), "linear");
        assert_eq!(alias.source.native_kind.as_str(), "issue");
        assert_eq!(alias.source.native_id.as_str(), "ENG-101");

        // Idempotent ledger admission + ranking by mapped priority.
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let mut ledger = WorkLedger::default();
        for work in &works {
            assert!(matches!(
                ledger.admit(work, None, &enrollment),
                Ok(AdmissionDecision::Admitted {
                    eligibility: Eligibility::Ready,
                    ..
                })
            ));
            assert!(matches!(
                ledger.admit(work, None, &enrollment),
                Ok(AdmissionDecision::Duplicate { .. })
            ));
        }
        let ranked = ledger.ranked();
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked.first().map(|r| r.priority), Some(100));
        assert_eq!(ranked.get(1).map(|r| r.priority), Some(25));
    }

    #[test]
    fn blocked_by_relations_block_work_until_blocker_completes() {
        let policy = sample_policy();
        let mut blocked_issue = graphql_issue(
            "id-10",
            "ENG-200",
            "Dependent issue",
            2,
            "Todo",
            "unstarted",
            "ENG",
            &[],
            "2026-12-02T11:00:00.000Z",
        );
        blocked_issue
            .as_object_mut()
            .unwrap_or_else(|| unreachable!())
            .insert(
                "inverseRelations".to_owned(),
                json!({
                    "nodes": [{
                        "type": "blocks",
                        "issue": {
                            "id": "id-9",
                            "identifier": "ENG-199",
                            "state": { "type": "started" }
                        }
                    }]
                }),
            );
        let bytes = serde_json::to_vec(&json!({
            "data": { "issues": { "nodes": [blocked_issue], "pageInfo": { "hasNextPage": false, "endCursor": null } } }
        }))
        .unwrap_or_else(|_| unreachable!());
        let first = admit_linear_snapshot(&policy, 1, &bytes).unwrap_or_else(|_| unreachable!());
        let LinearIssueAdmission::Work(work_v1) =
            first.admissions.first().unwrap_or_else(|| unreachable!())
        else {
            unreachable!("expected Work");
        };
        assert_eq!(work_v1.dependencies.len(), 1);

        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let mut ledger = WorkLedger::default();
        assert!(matches!(
            ledger.admit(work_v1, None, &enrollment),
            Ok(AdmissionDecision::Admitted {
                eligibility: Eligibility::Blocked { .. },
                ..
            })
        ));

        // Once blocker ENG-199 transitions to completed, ENG-200 supersedes to Ready.
        let mut unblocked_issue = graphql_issue(
            "id-10",
            "ENG-200",
            "Dependent issue",
            2,
            "Todo",
            "unstarted",
            "ENG",
            &[],
            "2026-12-02T12:00:00.000Z",
        );
        unblocked_issue
            .as_object_mut()
            .unwrap_or_else(|| unreachable!())
            .insert(
                "inverseRelations".to_owned(),
                json!({
                    "nodes": [{
                        "type": "blocks",
                        "issue": {
                            "id": "id-9",
                            "identifier": "ENG-199",
                            "state": { "type": "completed" }
                        }
                    }]
                }),
            );
        let bytes_v2 = serde_json::to_vec(&json!({
            "data": { "issues": { "nodes": [unblocked_issue], "pageInfo": { "hasNextPage": false, "endCursor": null } } }
        }))
        .unwrap_or_else(|_| unreachable!());
        let second =
            admit_linear_snapshot(&policy, 2, &bytes_v2).unwrap_or_else(|_| unreachable!());
        let LinearIssueAdmission::Work(work_v2) =
            second.admissions.first().unwrap_or_else(|| unreachable!())
        else {
            unreachable!("expected Work");
        };
        assert!(work_v2.dependencies.is_empty());
        assert!(matches!(
            ledger.admit(work_v2, None, &enrollment),
            Ok(AdmissionDecision::Superseded { .. })
        ));
        assert_eq!(ledger.ranked().len(), 1);
    }

    #[test]
    fn refuses_graphql_errors_malformed_json_oversized_fields_and_http_error_classes() {
        let policy = sample_policy();
        assert!(admit_linear_snapshot(&policy, 1, b"not json").is_err());
        assert!(admit_linear_snapshot(&policy, 1, b"").is_err());
        let gql_err = br#"{"errors":[{"message":"Authentication required"}]}"#;
        assert!(matches!(
            parse_graphql_issues_page(gql_err, 50),
            Err(PortFailure::Domain(diag)) if diag.code == "linear_graphql_error"
        ));

        let oversized_title = "x".repeat(MAX_ISSUE_TITLE_BYTES + 1);
        let bad = json!({
            "schema": LINEAR_SNAPSHOT_SCHEMA,
            "issues": [graphql_issue("id-1", "ENG-1", &oversized_title, 1, "Todo", "unstarted", "ENG", &[], "2026-12-02T10:00:00Z")]
        });
        assert!(
            admit_linear_snapshot(
                &policy,
                1,
                &serde_json::to_vec(&bad).unwrap_or_else(|_| unreachable!())
            )
            .is_err()
        );

        assert!(matches!(
            classify_http_status(401),
            PortFailure::Domain(diag) if diag.code == "linear_unauthorized"
        ));
        assert!(matches!(
            classify_http_status(403),
            PortFailure::Domain(diag) if diag.code == "linear_unauthorized"
        ));
        assert!(matches!(
            classify_http_status(429),
            PortFailure::Unknown(err) if err.code == "linear_rate_limited"
        ));
        assert!(matches!(
            classify_http_status(503),
            PortFailure::Infrastructure(err) if err.code == "linear_server_error"
        ));
    }
}
