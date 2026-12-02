//! Opt-in Linear Live Claim Mirror (pure planning + thin GraphQL shell).
//!
//! Kiln's SQLite ledger remains the sole atomic CAS/fencing/path-overlap/TTL claim
//! authority. When opted in (`enabled: true`), this module mirrors claim lifecycle
//! transitions linked to a Linear issue (`ENG-123`) into Linear via bounded GraphQL
//! mutations. Mirror failures are isolated and never block or corrupt Kiln state.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

use kiln_core::types::ExternalRef;
use kiln_provider_api::PortResult;
use kiln_provider_api::issue_tracker::{
    IssueComment, IssueStateTransition, IssueTrackerPort, checked_post_comment,
    checked_transition_issue,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::intake::{MAX_ISSUE_ID_BYTES, MAX_RESPONSE_BYTES, check_graphql_errors};
use crate::policy::{MAX_FILTER_ENTRIES, MAX_FILTER_VALUE_BYTES, bounded_id, valid_filter_value};
use crate::{
    DEFAULT_LINEAR_ENDPOINT, domain, format_rfc3339_utc, identifier_team_key,
    valid_linear_identifier, valid_team_key, validate_endpoint_url,
};

/// Default per-request HTTP timeout for mirror mutations (`10s`).
pub const DEFAULT_MIRROR_TIMEOUT_MS: u64 = 10_000;
/// Maximum allowed mirror HTTP timeout (`60s`).
pub const MAX_MIRROR_TIMEOUT_MS: u64 = 60_000;
/// Maximum byte length for one mirrored comment body.
pub const MAX_MIRROR_COMMENT_BYTES: usize = 2_048;
/// Maximum byte length for one sanitized purpose/reason line in a mirrored comment.
pub const MAX_MIRROR_DETAIL_BYTES: usize = 512;
/// Maximum byte length for a Linear state ID/name or label ID.
pub const MAX_MIRROR_STATE_BYTES: usize = MAX_FILTER_VALUE_BYTES;
/// Maximum entries kept in the in-memory identical-TTL dedup table.
const MAX_DEDUP_ENTRIES: usize = 1_024;
/// Maximum team workflow states inspected from one issue lookup.
const MAX_TEAM_STATES: usize = 128;

const LINEAR_ISSUE_LOOKUP_QUERY: &str = r#"query KilnLinearIssueLookup($id: String!) {
  issue(id: $id) {
    id
    identifier
    labelIds
    team {
      states {
        nodes {
          id
          name
        }
      }
    }
  }
}"#;

const LINEAR_ISSUE_UPDATE_MUTATION: &str = r#"mutation KilnLinearIssueUpdate($id: String!, $input: IssueUpdateInput!) {
  issueUpdate(id: $id, input: $input) {
    success
    issue {
      id
      identifier
    }
  }
}"#;

const LINEAR_COMMENT_CREATE_MUTATION: &str = r#"mutation KilnLinearCommentCreate($input: CommentCreateInput!) {
  commentCreate(input: $input) {
    success
    comment {
      id
    }
  }
}"#;

const fn default_mirror_timeout_ms() -> u64 {
    DEFAULT_MIRROR_TIMEOUT_MS
}

/// Opt-in configuration for mirroring Kiln claims into Linear.
///
/// Disabled (`enabled: false`) by default.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearMirrorConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Linear GraphQL API endpoint (defaults to `https://api.linear.app/graphql`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Absolute path to the Linear API key file (never logged or serialized into state).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_file: Option<PathBuf>,
    /// HTTP timeout per GraphQL call in milliseconds (`1..=60_000`).
    #[serde(default = "default_mirror_timeout_ms")]
    pub timeout_ms: u64,
    /// Linear workflow state ID or exact state name for claimed issues (e.g., `"In Progress"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_progress_state: Option<String>,
    /// Linear workflow state ID or exact state name for handed-off issues (e.g., `"In Review"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_review_state: Option<String>,
    /// Linear workflow state ID or exact state name when a claim is released/expired without handoff (e.g., `"Todo"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo_state: Option<String>,
    /// Optional Linear label ID (UUID) attached when a claim is granted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_label_id: Option<String>,
    /// Optional uppercase team key allowlist (e.g., `["ENG"]`). Empty mirrors all valid identifiers.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub team_keys: BTreeSet<String>,
}

impl Default for LinearMirrorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: None,
            secret_file: None,
            timeout_ms: DEFAULT_MIRROR_TIMEOUT_MS,
            in_progress_state: None,
            in_review_state: None,
            todo_state: None,
            claim_label_id: None,
            team_keys: BTreeSet::new(),
        }
    }
}

impl LinearMirrorConfig {
    /// Effective endpoint URL (defaults to [`DEFAULT_LINEAR_ENDPOINT`]).
    #[must_use]
    pub fn effective_endpoint(&self) -> &str {
        self.endpoint.as_deref().unwrap_or(DEFAULT_LINEAR_ENDPOINT)
    }

    /// Validate the mirror config. Disabled configs always succeed.
    pub fn validate(&self) -> PortResult<()> {
        if !self.enabled {
            return Ok(());
        }
        let secret_file = self.secret_file.as_ref().ok_or_else(|| {
            domain(
                "linear_mirror_secret_file",
                "linear_mirror.secret_file",
                "enabled Linear claim mirror requires an absolute secret_file path",
            )
        })?;
        if !secret_file.is_absolute()
            || secret_file
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || secret_file.to_string_lossy().chars().any(char::is_control)
        {
            return Err(domain(
                "linear_mirror_secret_file",
                "linear_mirror.secret_file",
                "Linear mirror secret_file must be a clean absolute path",
            ));
        }
        validate_endpoint_url(self.effective_endpoint())?;
        if self.timeout_ms == 0 || self.timeout_ms > MAX_MIRROR_TIMEOUT_MS {
            return Err(domain(
                "linear_mirror_timeout",
                "linear_mirror.timeout_ms",
                "Linear mirror timeout_ms must be in 1..=60000",
            ));
        }
        for (field, value) in [
            ("linear_mirror.in_progress_state", &self.in_progress_state),
            ("linear_mirror.in_review_state", &self.in_review_state),
            ("linear_mirror.todo_state", &self.todo_state),
        ] {
            let Some(state) = value.as_deref() else {
                return Err(domain(
                    "linear_mirror_state_missing",
                    field,
                    &format!("enabled Linear claim mirror requires {field}"),
                ));
            };
            if !valid_filter_value(state) || state.len() > MAX_MIRROR_STATE_BYTES {
                return Err(domain(
                    "linear_mirror_state_invalid",
                    field,
                    &format!("{field} is empty, oversized, or malformed"),
                ));
            }
        }
        if let Some(label_id) = &self.claim_label_id
            && !bounded_id(label_id, MAX_MIRROR_STATE_BYTES)
        {
            return Err(domain(
                "linear_mirror_label_id",
                "linear_mirror.claim_label_id",
                "Linear mirror claim_label_id is empty, oversized, or malformed",
            ));
        }
        if self.team_keys.len() > MAX_FILTER_ENTRIES
            || self.team_keys.iter().any(|key| !valid_team_key(key))
        {
            return Err(domain(
                "linear_mirror_team_keys",
                "linear_mirror.team_keys",
                "Linear mirror team_keys contains malformed entries or exceeds bound",
            ));
        }
        Ok(())
    }
}

/// Lifecycle event emitted after Kiln SQLite commits a claim or handoff transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinearClaimMirrorEvent {
    Grant {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        expires_ms: u64,
        purpose: String,
    },
    Renew {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        previous_expires_ms: u64,
        expires_ms: u64,
    },
    Release {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        reason: String,
        expired: bool,
    },
    Handoff {
        issue_identifier: String,
        holder: String,
        scope: String,
        fence: u64,
        commit: String,
        attempt: String,
    },
}

impl LinearClaimMirrorEvent {
    #[must_use]
    pub fn issue_identifier(&self) -> &str {
        match self {
            Self::Grant {
                issue_identifier, ..
            }
            | Self::Renew {
                issue_identifier, ..
            }
            | Self::Release {
                issue_identifier, ..
            }
            | Self::Handoff {
                issue_identifier, ..
            } => issue_identifier,
        }
    }
}

/// Pure, deterministic mutation plan derived from a [`LinearClaimMirrorEvent`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearMirrorPlan {
    pub issue_identifier: String,
    /// Target state ID or name to transition the issue to (`None` for renewals).
    pub target_state: Option<String>,
    /// Optional Linear label ID to attach on grant.
    pub attach_label_id: Option<String>,
    /// Structured bounded comment posted to the issue.
    pub comment_body: String,
}

/// One Linear workflow state entry returned by an issue lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearWorkflowState {
    pub id: String,
    pub name: String,
}

/// Result of resolving a Linear issue identifier (`ENG-123`) before applying mutations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearIssueLookup {
    pub id: String,
    pub identifier: String,
    pub label_ids: Vec<String>,
    pub team_states: Vec<LinearWorkflowState>,
}

/// Result of executing one mirror event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinearMirrorOutcome {
    /// Event was skipped (mirror disabled, team filtered out, or identical-TTL renewal).
    Skipped,
    /// Issue state/labels and comment were mirrored cleanly to Linear.
    Mirrored {
        issue_id: String,
        state_updated: bool,
        comment_id: String,
    },
}

/// Extract the first valid Linear issue identifier (e.g., `ENG-123`) from free-form text
/// such as a claim purpose (`"ENG-123: implement intake"` or `"[ENG-123] fix"`).
///
/// When `allowed_teams` is non-empty, only identifiers whose team prefix appears in
/// `allowed_teams` are returned.
#[must_use]
pub fn extract_linear_issue_identifier(
    text: &str,
    allowed_teams: &BTreeSet<String>,
) -> Option<String> {
    if text.len() > 4_096 {
        return None;
    }
    for token in text.split(|ch: char| {
        ch.is_ascii_whitespace()
            || matches!(
                ch,
                '[' | ']' | '(' | ')' | '{' | '}' | ':' | ',' | ';' | '/' | '#' | '"' | '\''
            )
    }) {
        let candidate = token.trim_matches('.');
        if !valid_linear_identifier(candidate) {
            continue;
        }
        if !allowed_teams.is_empty()
            && identifier_team_key(candidate).is_none_or(|team| !allowed_teams.contains(team))
        {
            continue;
        }
        return Some(candidate.to_owned());
    }
    None
}

/// Pure planner: turn one committed Kiln claim/handoff lifecycle event into a
/// deterministic [`LinearMirrorPlan`] (or `None` if disabled, team-filtered, or
/// an identical-TTL renewal).
pub fn plan_claim_mirror(
    config: &LinearMirrorConfig,
    event: &LinearClaimMirrorEvent,
) -> PortResult<Option<LinearMirrorPlan>> {
    if !config.enabled {
        return Ok(None);
    }
    config.validate()?;
    let identifier = event.issue_identifier();
    if !valid_linear_identifier(identifier) {
        return Err(domain(
            "linear_mirror_identifier",
            "issue_identifier",
            "Linear mirror issue identifier must match <TEAM>-<N>",
        ));
    }
    if !config.team_keys.is_empty()
        && identifier_team_key(identifier).is_none_or(|team| !config.team_keys.contains(team))
    {
        return Ok(None);
    }

    match event {
        LinearClaimMirrorEvent::Grant {
            issue_identifier,
            holder,
            scope,
            fence,
            expires_ms,
            purpose,
        } => {
            let eta = format_rfc3339_utc(*expires_ms)?;
            let holder = sanitize_inline(holder, 128);
            let scope = sanitize_inline(scope, 256);
            let purpose = sanitize_inline(purpose, MAX_MIRROR_DETAIL_BYTES);
            let mut comment_body =
                format!("CLAIM holder={holder} scope={scope} fence={fence} eta={eta}");
            if !purpose.is_empty() {
                comment_body.push_str("\npurpose: ");
                comment_body.push_str(&purpose);
            }
            if comment_body.len() > MAX_MIRROR_COMMENT_BYTES {
                return Err(domain(
                    "linear_mirror_comment_bound",
                    "comment",
                    "mirrored claim comment exceeds byte bound",
                ));
            }
            Ok(Some(LinearMirrorPlan {
                issue_identifier: issue_identifier.clone(),
                target_state: config.in_progress_state.clone(),
                attach_label_id: config.claim_label_id.clone(),
                comment_body,
            }))
        }
        LinearClaimMirrorEvent::Renew {
            issue_identifier,
            holder,
            scope,
            fence,
            previous_expires_ms,
            expires_ms,
        } => {
            // Suppress spam on identical TTL renewals.
            if *expires_ms == *previous_expires_ms {
                return Ok(None);
            }
            let eta = format_rfc3339_utc(*expires_ms)?;
            let holder = sanitize_inline(holder, 128);
            let scope = sanitize_inline(scope, 256);
            let comment_body =
                format!("RENEW holder={holder} scope={scope} fence={fence} eta={eta}");
            Ok(Some(LinearMirrorPlan {
                issue_identifier: issue_identifier.clone(),
                target_state: None,
                attach_label_id: None,
                comment_body,
            }))
        }
        LinearClaimMirrorEvent::Release {
            issue_identifier,
            holder,
            scope,
            fence,
            reason,
            expired,
        } => {
            let holder = sanitize_inline(holder, 128);
            let scope = sanitize_inline(scope, 256);
            let clean_reason = sanitize_inline(reason, MAX_MIRROR_DETAIL_BYTES);
            let effective_reason = if clean_reason.is_empty() {
                if *expired {
                    "lease expired"
                } else {
                    "released"
                }
            } else {
                clean_reason.as_str()
            };
            let verb = if *expired { "EXPIRED" } else { "RELEASE" };
            let comment_body = format!(
                "{verb} holder={holder} scope={scope} fence={fence} reason={effective_reason}"
            );
            Ok(Some(LinearMirrorPlan {
                issue_identifier: issue_identifier.clone(),
                target_state: config.todo_state.clone(),
                attach_label_id: None,
                comment_body,
            }))
        }
        LinearClaimMirrorEvent::Handoff {
            issue_identifier,
            holder,
            scope,
            fence,
            commit,
            attempt,
        } => {
            let holder = sanitize_inline(holder, 128);
            let scope = sanitize_inline(scope, 256);
            let commit = sanitize_inline(commit, 64);
            let attempt = sanitize_inline(attempt, 64);
            let comment_body = format!(
                "HANDOFF holder={holder} scope={scope} fence={fence} attempt={attempt} commit={commit}"
            );
            Ok(Some(LinearMirrorPlan {
                issue_identifier: issue_identifier.clone(),
                target_state: config.in_review_state.clone(),
                attach_label_id: None,
                comment_body,
            }))
        }
    }
}

/// Resolve a configured Linear state ID or name against the issue team's workflow states.
pub fn resolve_workflow_state_id(
    configured: &str,
    team_states: &[LinearWorkflowState],
) -> PortResult<String> {
    if let Some(exact_id) = team_states.iter().find(|state| state.id == configured) {
        return Ok(exact_id.id.clone());
    }
    if let Some(by_name) = team_states
        .iter()
        .find(|state| state.name.eq_ignore_ascii_case(configured))
    {
        return Ok(by_name.id.clone());
    }
    Err(domain(
        "linear_mirror_state_not_found",
        "linear_mirror.state",
        "configured Linear workflow state does not exist on the issue team",
    ))
}

/// Build the GraphQL payload to look up one issue by identifier (`ENG-123`).
#[must_use]
pub fn build_issue_lookup_request(identifier: &str) -> Value {
    json!({
        "query": LINEAR_ISSUE_LOOKUP_QUERY,
        "variables": { "id": identifier },
    })
}

/// Parse one Linear issue lookup GraphQL response.
pub fn parse_issue_lookup_response(bytes: &[u8]) -> PortResult<LinearIssueLookup> {
    if bytes.is_empty() || bytes.len() > MAX_RESPONSE_BYTES {
        return Err(domain(
            "linear_mirror_response_bound",
            "response",
            "Linear mirror lookup response is empty or exceeds bound",
        ));
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| {
        domain(
            "linear_mirror_response_json",
            "response",
            "Linear mirror lookup response is not valid JSON",
        )
    })?;
    let obj = root.as_object().ok_or_else(|| {
        domain(
            "linear_mirror_response_shape",
            "response",
            "Linear mirror lookup response must be a JSON object",
        )
    })?;
    check_graphql_errors(obj)?;
    let issue = obj
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("issue"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            domain(
                "linear_mirror_issue_not_found",
                "response.data.issue",
                "Linear issue was not found",
            )
        })?;
    let id = issue
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| bounded_id(s, MAX_ISSUE_ID_BYTES))
        .ok_or_else(|| {
            domain(
                "linear_mirror_issue_id",
                "response.data.issue.id",
                "Linear issue lookup returned missing or malformed id",
            )
        })?
        .to_owned();
    let identifier = issue
        .get("identifier")
        .and_then(Value::as_str)
        .filter(|s| valid_linear_identifier(s))
        .ok_or_else(|| {
            domain(
                "linear_mirror_identifier",
                "response.data.issue.identifier",
                "Linear issue lookup returned missing or malformed identifier",
            )
        })?
        .to_owned();
    let mut label_ids = Vec::new();
    if let Some(arr) = issue.get("labelIds").and_then(Value::as_array) {
        for item in arr.iter().take(100) {
            if let Some(label_id) = item
                .as_str()
                .filter(|s| bounded_id(s, MAX_MIRROR_STATE_BYTES))
            {
                label_ids.push(label_id.to_owned());
            }
        }
    }
    let mut team_states = Vec::new();
    if let Some(nodes) = issue
        .get("team")
        .and_then(Value::as_object)
        .and_then(|t| t.get("states"))
        .and_then(Value::as_object)
        .and_then(|s| s.get("nodes"))
        .and_then(Value::as_array)
    {
        for node in nodes.iter().take(MAX_TEAM_STATES) {
            if let (Some(state_id), Some(state_name)) = (
                node.get("id")
                    .and_then(Value::as_str)
                    .filter(|s| bounded_id(s, MAX_MIRROR_STATE_BYTES)),
                node.get("name")
                    .and_then(Value::as_str)
                    .filter(|s| valid_filter_value(s)),
            ) {
                team_states.push(LinearWorkflowState {
                    id: state_id.to_owned(),
                    name: state_name.to_owned(),
                });
            }
        }
    }
    Ok(LinearIssueLookup {
        id,
        identifier,
        label_ids,
        team_states,
    })
}

/// Build the GraphQL payload for `issueUpdate`.
#[must_use]
pub fn build_issue_update_request(
    issue_id: &str,
    state_id: Option<&str>,
    label_ids: Option<&[String]>,
) -> Value {
    let mut input = serde_json::Map::new();
    if let Some(state_id) = state_id {
        input.insert("stateId".to_owned(), json!(state_id));
    }
    if let Some(label_ids) = label_ids {
        input.insert("labelIds".to_owned(), json!(label_ids));
    }
    json!({
        "query": LINEAR_ISSUE_UPDATE_MUTATION,
        "variables": {
            "id": issue_id,
            "input": Value::Object(input),
        },
    })
}

/// Parse one `issueUpdate` GraphQL response.
pub fn parse_issue_update_response(bytes: &[u8]) -> PortResult<()> {
    if bytes.is_empty() || bytes.len() > MAX_RESPONSE_BYTES {
        return Err(domain(
            "linear_mirror_response_bound",
            "response",
            "Linear issueUpdate response is empty or exceeds bound",
        ));
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| {
        domain(
            "linear_mirror_response_json",
            "response",
            "Linear issueUpdate response is not valid JSON",
        )
    })?;
    let obj = root.as_object().ok_or_else(|| {
        domain(
            "linear_mirror_response_shape",
            "response",
            "Linear issueUpdate response must be a JSON object",
        )
    })?;
    check_graphql_errors(obj)?;
    let success = obj
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("issueUpdate"))
        .and_then(Value::as_object)
        .and_then(|u| u.get("success"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !success {
        return Err(domain(
            "linear_mirror_update_failed",
            "response.data.issueUpdate.success",
            "Linear issueUpdate mutation did not succeed",
        ));
    }
    Ok(())
}

/// Build the GraphQL payload for `commentCreate`.
#[must_use]
pub fn build_comment_create_request(issue_id: &str, body: &str) -> Value {
    json!({
        "query": LINEAR_COMMENT_CREATE_MUTATION,
        "variables": {
            "input": {
                "issueId": issue_id,
                "body": body,
            },
        },
    })
}

/// Parse one `commentCreate` GraphQL response and return the created comment ID.
pub fn parse_comment_create_response(bytes: &[u8]) -> PortResult<String> {
    if bytes.is_empty() || bytes.len() > MAX_RESPONSE_BYTES {
        return Err(domain(
            "linear_mirror_response_bound",
            "response",
            "Linear commentCreate response is empty or exceeds bound",
        ));
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| {
        domain(
            "linear_mirror_response_json",
            "response",
            "Linear commentCreate response is not valid JSON",
        )
    })?;
    let obj = root.as_object().ok_or_else(|| {
        domain(
            "linear_mirror_response_shape",
            "response",
            "Linear commentCreate response must be a JSON object",
        )
    })?;
    check_graphql_errors(obj)?;
    let comment_create = obj
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("commentCreate"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            domain(
                "linear_mirror_comment_failed",
                "response.data.commentCreate",
                "Linear commentCreate payload is missing",
            )
        })?;
    if comment_create.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(domain(
            "linear_mirror_comment_failed",
            "response.data.commentCreate.success",
            "Linear commentCreate mutation did not succeed",
        ));
    }
    let comment_id = comment_create
        .get("comment")
        .and_then(Value::as_object)
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
        .filter(|s| bounded_id(s, MAX_ISSUE_ID_BYTES))
        .unwrap_or("comment-created")
        .to_owned();
    Ok(comment_id)
}

/// Execute one [`LinearClaimMirrorEvent`] through the provider-neutral [`IssueTrackerPort`].
///
/// Enforces capability guards before any external effects and uses the same pure
/// [`plan_claim_mirror`] planner as [`LinearClaimMirror`].
pub fn mirror_claim_via_port(
    config: &LinearMirrorConfig,
    event: &LinearClaimMirrorEvent,
    port: &mut (impl IssueTrackerPort + ?Sized),
) -> PortResult<LinearMirrorOutcome> {
    let Some(plan) = plan_claim_mirror(config, event)? else {
        return Ok(LinearMirrorOutcome::Skipped);
    };
    let issue_ref = ExternalRef::new("linear", "issue", &plan.issue_identifier).map_err(|_| {
        domain(
            "linear_mirror_identifier",
            "issue_identifier",
            "Linear issue identifier could not be encoded as ExternalRef",
        )
    })?;
    let mut state_updated = false;
    if let Some(target_state) = plan.target_state {
        let transition = IssueStateTransition {
            target_state,
            add_labels: plan.attach_label_id.into_iter().collect(),
        };
        let receipt = checked_transition_issue(port, &issue_ref, &transition)?;
        state_updated = receipt.state_updated;
    }
    let comment_receipt = checked_post_comment(
        port,
        &issue_ref,
        &IssueComment {
            body: plan.comment_body,
        },
    )?;
    Ok(LinearMirrorOutcome::Mirrored {
        issue_id: plan.issue_identifier,
        state_updated,
        comment_id: comment_receipt.comment_id,
    })
}

/// Transport port for executing raw Linear GraphQL POST calls.
pub trait LinearMirrorTransport: Send + Sync {
    fn post_graphql(&self, payload: &Value) -> PortResult<Vec<u8>>;
}

/// Thin imperative executor for Linear live claim mirroring.
pub struct LinearClaimMirror {
    config: LinearMirrorConfig,
    transport: Box<dyn LinearMirrorTransport>,
    /// Bounded in-memory deduplication of `(issue_identifier -> (fence, expires_ms))`
    /// to prevent identical-TTL renewal spam across callers.
    last_renew_ttl: Mutex<BTreeMap<String, (u64, u64)>>,
}

impl std::fmt::Debug for LinearClaimMirror {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LinearClaimMirror")
            .field("enabled", &self.config.enabled)
            .field("endpoint", &self.config.effective_endpoint())
            .finish_non_exhaustive()
    }
}

impl LinearClaimMirror {
    /// Construct a mirror from a validated [`LinearMirrorConfig`] using the live HTTP client.
    pub fn from_config(config: LinearMirrorConfig) -> PortResult<Self> {
        config.validate()?;
        let secret_path = config.secret_file.as_ref().ok_or_else(|| {
            domain(
                "linear_mirror_secret_file",
                "linear_mirror.secret_file",
                "Linear mirror secret_file is required",
            )
        })?;
        let secret = crate::secret::ResolvedSecret::load_from_file(secret_path)?;
        let client = crate::http::LinearGraphQlClient::new(
            secret,
            config.effective_endpoint(),
            config.timeout_ms,
        )?;
        Ok(Self::with_transport(config, Box::new(client)))
    }

    /// Construct a mirror with an injected transport (used by unit and integration tests).
    #[must_use]
    pub fn with_transport(
        config: LinearMirrorConfig,
        transport: Box<dyn LinearMirrorTransport>,
    ) -> Self {
        Self {
            config,
            transport,
            last_renew_ttl: Mutex::new(BTreeMap::new()),
        }
    }

    #[must_use]
    pub fn config(&self) -> &LinearMirrorConfig {
        &self.config
    }

    /// Execute one mirror event against Linear.
    ///
    /// Callers must invoke this ONLY after Kiln SQLite commits the authoritative
    /// transition and treat any `Err` as non-fatal (log & continue).
    pub fn mirror_event(&self, event: &LinearClaimMirrorEvent) -> PortResult<LinearMirrorOutcome> {
        let Some(plan) = plan_claim_mirror(&self.config, event)? else {
            return Ok(LinearMirrorOutcome::Skipped);
        };

        // Extra identical-TTL dedup guard for Renew events.
        if let LinearClaimMirrorEvent::Renew {
            issue_identifier,
            expires_ms,
            ..
        } = event
            && let Ok(guard) = self.last_renew_ttl.lock()
            && guard
                .get(issue_identifier)
                .is_some_and(|(_, last_exp)| *last_exp == *expires_ms)
        {
            return Ok(LinearMirrorOutcome::Skipped);
        }

        let lookup_bytes = self
            .transport
            .post_graphql(&build_issue_lookup_request(&plan.issue_identifier))?;
        let lookup = parse_issue_lookup_response(&lookup_bytes)?;

        let mut state_updated = false;
        let resolved_state_id = match &plan.target_state {
            Some(configured) => Some(resolve_workflow_state_id(configured, &lookup.team_states)?),
            None => None,
        };
        let next_label_ids = plan.attach_label_id.as_ref().map(|label_id| {
            let mut ids = lookup.label_ids.clone();
            if !ids.iter().any(|existing| existing == label_id) {
                ids.push(label_id.clone());
            }
            ids
        });

        if resolved_state_id.is_some() || next_label_ids.is_some() {
            let update_payload = build_issue_update_request(
                &lookup.id,
                resolved_state_id.as_deref(),
                next_label_ids.as_deref(),
            );
            let update_bytes = self.transport.post_graphql(&update_payload)?;
            parse_issue_update_response(&update_bytes)?;
            state_updated = resolved_state_id.is_some();
        }

        let comment_payload = build_comment_create_request(&lookup.id, &plan.comment_body);
        let comment_bytes = self.transport.post_graphql(&comment_payload)?;
        let comment_id = parse_comment_create_response(&comment_bytes)?;

        if let Ok(mut guard) = self.last_renew_ttl.lock() {
            match event {
                LinearClaimMirrorEvent::Grant {
                    issue_identifier,
                    fence,
                    expires_ms,
                    ..
                }
                | LinearClaimMirrorEvent::Renew {
                    issue_identifier,
                    fence,
                    expires_ms,
                    ..
                } => {
                    if guard.len() >= MAX_DEDUP_ENTRIES
                        && !guard.contains_key(issue_identifier)
                        && let Some(first_key) = guard.keys().next().cloned()
                    {
                        guard.remove(&first_key);
                    }
                    guard.insert(issue_identifier.clone(), (*fence, *expires_ms));
                }
                LinearClaimMirrorEvent::Release {
                    issue_identifier, ..
                }
                | LinearClaimMirrorEvent::Handoff {
                    issue_identifier, ..
                } => {
                    guard.remove(issue_identifier);
                }
            }
        }

        Ok(LinearMirrorOutcome::Mirrored {
            issue_id: lookup.id,
            state_updated,
            comment_id,
        })
    }
}

fn sanitize_inline(value: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in value.trim().chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if out.len() + safe.len_utf8() > max_bytes {
            break;
        }
        out.push(safe);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn enabled_config() -> LinearMirrorConfig {
        LinearMirrorConfig {
            enabled: true,
            endpoint: Some("http://127.0.0.1:18080/graphql".to_owned()),
            secret_file: Some(PathBuf::from("/run/secrets/linear-api-key")),
            timeout_ms: 5_000,
            in_progress_state: Some("In Progress".to_owned()),
            in_review_state: Some("In Review".to_owned()),
            todo_state: Some("Todo".to_owned()),
            claim_label_id: Some("label-claimed".to_owned()),
            team_keys: BTreeSet::from(["ENG".to_owned()]),
        }
    }

    struct MockTransport {
        responses: Mutex<Vec<PortResult<Vec<u8>>>>,
        requests: Arc<Mutex<Vec<Value>>>,
    }

    impl LinearMirrorTransport for MockTransport {
        fn post_graphql(&self, payload: &Value) -> PortResult<Vec<u8>> {
            if let Ok(mut reqs) = self.requests.lock() {
                reqs.push(payload.clone());
            }
            let mut guard = self.responses.lock().unwrap_or_else(|_| unreachable!());
            if guard.is_empty() {
                return Err(crate::infrastructure("mock_empty", "no scripted response"));
            }
            guard.remove(0)
        }
    }

    fn lookup_ok() -> PortResult<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "data": {
                "issue": {
                    "id": "uuid-eng-123",
                    "identifier": "ENG-123",
                    "labelIds": ["label-existing"],
                    "team": {
                        "states": {
                            "nodes": [
                                { "id": "st-todo", "name": "Todo" },
                                { "id": "st-prog", "name": "In Progress" },
                                { "id": "st-rev", "name": "In Review" }
                            ]
                        }
                    }
                }
            }
        }))
        .unwrap_or_else(|_| unreachable!()))
    }

    fn update_ok() -> PortResult<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "data": { "issueUpdate": { "success": true, "issue": { "id": "uuid-eng-123", "identifier": "ENG-123" } } }
        }))
        .unwrap_or_else(|_| unreachable!()))
    }

    fn comment_ok(id: &str) -> PortResult<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "data": { "commentCreate": { "success": true, "comment": { "id": id } } }
        }))
        .unwrap_or_else(|_| unreachable!()))
    }

    #[test]
    fn extracts_linear_issue_identifiers_safely() {
        let empty = BTreeSet::new();
        assert_eq!(
            extract_linear_issue_identifier("ENG-123: implement intake", &empty),
            Some("ENG-123".to_owned())
        );
        assert_eq!(
            extract_linear_issue_identifier("work on [ONIX-42] claim mirror", &empty),
            Some("ONIX-42".to_owned())
        );
        assert_eq!(
            extract_linear_issue_identifier("no issue here foo-123", &empty),
            None
        );
        let eng_only = BTreeSet::from(["ENG".to_owned()]);
        assert_eq!(
            extract_linear_issue_identifier("OPS-99 deploy", &eng_only),
            None
        );
        assert_eq!(
            extract_linear_issue_identifier("linear:ENG-77 fix", &eng_only),
            Some("ENG-77".to_owned())
        );
    }

    #[test]
    fn disabled_by_default_and_rejects_missing_state_mappings_when_enabled() {
        let default_cfg = LinearMirrorConfig::default();
        assert!(!default_cfg.enabled);
        assert!(default_cfg.validate().is_ok());

        let mut missing_state = enabled_config();
        missing_state.in_review_state = None;
        assert!(missing_state.validate().is_err());

        let mut missing_secret = enabled_config();
        missing_secret.secret_file = None;
        assert!(missing_secret.validate().is_err());
    }

    #[test]
    fn grant_renew_handoff_and_release_mirror_cleanly_and_suppress_identical_ttl_renew() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let transport = MockTransport {
            responses: Mutex::new(vec![
                // Grant: lookup + update + comment
                lookup_ok(),
                update_ok(),
                comment_ok("c-1"),
                // Renew (new TTL): lookup + comment (no state update)
                lookup_ok(),
                comment_ok("c-2"),
                // Handoff: lookup + update (In Review) + comment
                lookup_ok(),
                update_ok(),
                comment_ok("c-3"),
                // Release: lookup + update (Todo) + comment
                lookup_ok(),
                update_ok(),
                comment_ok("c-4"),
            ]),
            requests: Arc::clone(&requests),
        };
        let mirror = LinearClaimMirror::with_transport(enabled_config(), Box::new(transport));

        // 1. Grant
        let grant_res = mirror
            .mirror_event(&LinearClaimMirrorEvent::Grant {
                issue_identifier: "ENG-123".to_owned(),
                holder: "antigravity@desktop/s1".to_owned(),
                scope: "onixresearch/kiln crates/kiln-adapter-linear".to_owned(),
                fence: 10,
                expires_ms: 1_796_226_000_000,
                purpose: "ENG-123 implement linear intake".to_owned(),
            })
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(
            grant_res,
            LinearMirrorOutcome::Mirrored {
                issue_id: "uuid-eng-123".to_owned(),
                state_updated: true,
                comment_id: "c-1".to_owned(),
            }
        );

        // 2. Identical-TTL Renew -> Skipped (zero HTTP calls!)
        let noop_renew = mirror
            .mirror_event(&LinearClaimMirrorEvent::Renew {
                issue_identifier: "ENG-123".to_owned(),
                holder: "antigravity@desktop/s1".to_owned(),
                scope: "onixresearch/kiln crates/kiln-adapter-linear".to_owned(),
                fence: 11,
                previous_expires_ms: 1_796_226_000_000,
                expires_ms: 1_796_226_000_000,
            })
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(noop_renew, LinearMirrorOutcome::Skipped);

        // 3. Extended-TTL Renew -> Mirrored (comment only, no state transition)
        let renew_res = mirror
            .mirror_event(&LinearClaimMirrorEvent::Renew {
                issue_identifier: "ENG-123".to_owned(),
                holder: "antigravity@desktop/s1".to_owned(),
                scope: "onixresearch/kiln crates/kiln-adapter-linear".to_owned(),
                fence: 12,
                previous_expires_ms: 1_796_226_000_000,
                expires_ms: 1_796_229_600_000,
            })
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(
            renew_res,
            LinearMirrorOutcome::Mirrored {
                issue_id: "uuid-eng-123".to_owned(),
                state_updated: false,
                comment_id: "c-2".to_owned(),
            }
        );

        // 4. Handoff -> transitions to In Review
        let handoff_res = mirror
            .mirror_event(&LinearClaimMirrorEvent::Handoff {
                issue_identifier: "ENG-123".to_owned(),
                holder: "antigravity@desktop/s1".to_owned(),
                scope: "onixresearch/kiln crates/kiln-adapter-linear".to_owned(),
                fence: 12,
                commit: "a".repeat(40),
                attempt: "b".repeat(64),
            })
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(
            handoff_res,
            LinearMirrorOutcome::Mirrored {
                issue_id: "uuid-eng-123".to_owned(),
                state_updated: true,
                comment_id: "c-3".to_owned(),
            }
        );

        // 5. Release -> transitions back to Todo
        let release_res = mirror
            .mirror_event(&LinearClaimMirrorEvent::Release {
                issue_identifier: "ENG-123".to_owned(),
                holder: "antigravity@desktop/s1".to_owned(),
                scope: "onixresearch/kiln crates/kiln-adapter-linear".to_owned(),
                fence: 13,
                reason: "operator released".to_owned(),
                expired: false,
            })
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(
            release_res,
            LinearMirrorOutcome::Mirrored {
                issue_id: "uuid-eng-123".to_owned(),
                state_updated: true,
                comment_id: "c-4".to_owned(),
            }
        );

        let sent = requests.lock().unwrap_or_else(|_| unreachable!());
        assert_eq!(sent.len(), 11);
        // Verify Grant sent In Progress stateId + preserved existing label + attached claim_label_id.
        let grant_update = sent.get(1).unwrap_or_else(|| unreachable!());
        assert_eq!(
            grant_update.pointer("/variables/input/stateId"),
            Some(&json!("st-prog"))
        );
        assert_eq!(
            grant_update.pointer("/variables/input/labelIds"),
            Some(&json!(["label-existing", "label-claimed"]))
        );
        let grant_comment = sent
            .get(2)
            .and_then(|v| v.pointer("/variables/input/body"))
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(grant_comment.starts_with("CLAIM holder=antigravity@desktop/s1 scope=onixresearch/kiln crates/kiln-adapter-linear fence=10 eta="));
        // Verify Handoff transitioned to In Review (`st-rev`).
        let handoff_update = sent.get(6).unwrap_or_else(|| unreachable!());
        assert_eq!(
            handoff_update.pointer("/variables/input/stateId"),
            Some(&json!("st-rev"))
        );
        // Verify Release transitioned to Todo (`st-todo`).
        let release_update = sent.get(9).unwrap_or_else(|| unreachable!());
        assert_eq!(
            release_update.pointer("/variables/input/stateId"),
            Some(&json!("st-todo"))
        );
    }

    #[test]
    fn mirror_fails_closed_on_missing_team_state_and_graphql_errors() {
        let mut bad_state_cfg = enabled_config();
        bad_state_cfg.in_progress_state = Some("Nonexistent State".to_owned());
        let transport = MockTransport {
            responses: Mutex::new(vec![lookup_ok()]),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let mirror = LinearClaimMirror::with_transport(bad_state_cfg, Box::new(transport));
        let err = mirror.mirror_event(&LinearClaimMirrorEvent::Grant {
            issue_identifier: "ENG-123".to_owned(),
            holder: "agent".to_owned(),
            scope: "onixresearch/kiln .".to_owned(),
            fence: 1,
            expires_ms: 1_796_226_000_000,
            purpose: "ENG-123".to_owned(),
        });
        assert!(err.is_err());

        let gql_err_transport = MockTransport {
            responses: Mutex::new(vec![Ok(
                br#"{"errors":[{"message":"Issue not found"}]}"#.to_vec()
            )]),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let mirror =
            LinearClaimMirror::with_transport(enabled_config(), Box::new(gql_err_transport));
        let err = mirror.mirror_event(&LinearClaimMirrorEvent::Grant {
            issue_identifier: "ENG-999".to_owned(),
            holder: "agent".to_owned(),
            scope: "onixresearch/kiln .".to_owned(),
            fence: 1,
            expires_ms: 1_796_226_000_000,
            purpose: "ENG-999".to_owned(),
        });
        assert!(err.is_err());
    }
}
