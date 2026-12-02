//! Thin imperative HTTP shell for Linear GraphQL requests.
//!
//! Performs bounded `POST` calls with redacted credentials, zero redirects,
//! explicit timeouts, and bounded response reads. All schema validation and
//! error classification live in pure core functions.

use std::io::Read as _;

use crate::intake::LinearPollTransport as _;

#[cfg(test)]
mod mock;
#[cfg(test)]
mod tests;

/// Maximum HTTP timeout accepted by [`LinearGraphQlClient`] (`5 minutes`).
pub const MAX_CLIENT_TIMEOUT_MS: u64 = 300_000;
/// Default HTTP timeout (`30s`).
pub const DEFAULT_CLIENT_TIMEOUT_MS: u64 = 30_000;

/// Thin, bounded Linear GraphQL HTTP client.
pub struct LinearGraphQlClient {
    api_key: crate::secret::ResolvedSecret,
    endpoint: String,
    agent: ureq::Agent,
}

impl std::fmt::Debug for LinearGraphQlClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LinearGraphQlClient")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl LinearGraphQlClient {
    /// Create a new Linear GraphQL client targeting `endpoint` (HTTPS or loopback HTTP for mocks).
    pub fn new(
        api_key: crate::secret::ResolvedSecret,
        endpoint: &str,
        timeout_ms: u64,
    ) -> kiln_provider_api::PortResult<Self> {
        let is_https_only = crate::validate_endpoint_url(endpoint)?;
        if timeout_ms == 0 || timeout_ms > MAX_CLIENT_TIMEOUT_MS {
            return Err(crate::domain(
                "linear_timeout",
                "timeout_ms",
                "Linear HTTP timeout must be in 1..=300000 ms",
            ));
        }
        let timeout = std::time::Duration::from_millis(timeout_ms);
        let agent = ureq::AgentBuilder::new()
            .https_only(is_https_only)
            .redirects(0)
            .try_proxy_from_env(false)
            .max_idle_connections(0)
            .timeout(timeout)
            .timeout_connect(timeout)
            .build();
        Ok(Self {
            api_key,
            endpoint: endpoint.to_owned(),
            agent,
        })
    }

    /// Execute one bounded GraphQL `POST` request and return raw response bytes.
    pub fn execute_graphql(
        &self,
        payload: &serde_json::Value,
    ) -> kiln_provider_api::PortResult<Vec<u8>> {
        let token = self.api_key.as_str()?;
        let body = serde_json::to_vec(payload).map_err(|_| {
            crate::domain(
                "linear_request_encoding",
                "request",
                "Linear GraphQL request could not be encoded",
            )
        })?;
        let response = match self
            .agent
            .post(&self.endpoint)
            .set("Authorization", token)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .set("User-Agent", "kiln-linear-intake")
            .send_bytes(&body)
        {
            Ok(response) => response,
            Err(ureq::Error::Status(status, _)) => {
                return Err(crate::intake::classify_http_status(status));
            }
            Err(ureq::Error::Transport(transport)) => return Err(classify_transport(transport)),
        };

        let read_limit = u64::try_from(crate::intake::MAX_RESPONSE_BYTES + 1).map_err(|_| {
            crate::domain(
                "linear_response_bound",
                "response",
                "Linear GraphQL response byte bound overflow",
            )
        })?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(read_limit)
            .read_to_end(&mut bytes)
            .map_err(|_| {
                crate::infrastructure(
                    "linear_response_read",
                    "Linear GraphQL response body could not be read",
                )
            })?;
        if bytes.len() > crate::intake::MAX_RESPONSE_BYTES {
            return Err(crate::domain(
                "linear_response_bound",
                "response",
                "Linear GraphQL response exceeds its byte bound",
            ));
        }
        Ok(bytes)
    }
}

fn classify_transport(transport: ureq::Transport) -> kiln_provider_api::PortFailure {
    if matches!(transport.kind(), ureq::ErrorKind::Io)
        && transport
            .message()
            .is_some_and(|msg| msg.to_ascii_lowercase().contains("timed out"))
    {
        return crate::timed_out(
            "linear_transport_timeout",
            "Linear GraphQL request timed out",
        );
    }
    crate::infrastructure("linear_transport", "Linear GraphQL transport failed")
}

impl crate::intake::LinearPollTransport for LinearGraphQlClient {
    fn fetch_issues_page(
        &mut self,
        request: &crate::intake::LinearPollRequest,
    ) -> kiln_provider_api::PortResult<crate::intake::LinearPollPage> {
        let payload = crate::intake::build_issues_query_request(request)?;
        let bytes = self.execute_graphql(&payload)?;
        crate::intake::parse_graphql_issues_page(&bytes, request.first)
    }
}

impl crate::mirror::LinearMirrorTransport for LinearGraphQlClient {
    fn post_graphql(&self, payload: &serde_json::Value) -> kiln_provider_api::PortResult<Vec<u8>> {
        self.execute_graphql(payload)
    }
}

impl kiln_provider_api::issue_tracker::IssueTrackerPort for LinearGraphQlClient {
    fn capabilities(&self) -> kiln_provider_api::issue_tracker::IssueTrackerCapabilities {
        kiln_provider_api::issue_tracker::IssueTrackerCapabilities {
            supports_state_transitions: true,
            supports_comments: true,
            supports_labels: true,
            supports_dependencies: true,
            supports_cursor_pagination: true,
        }
    }

    fn list_issues(
        &mut self,
        query: &kiln_provider_api::issue_tracker::IssueQuery,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::issue_tracker::IssuePage> {
        kiln_provider_api::issue_tracker::admit_issue_query(&self.capabilities(), query)?;
        let first = u8::try_from(query.limit)
            .unwrap_or(crate::intake::MAX_POLL_PAGE_SIZE)
            .min(crate::intake::MAX_POLL_PAGE_SIZE);
        let request = crate::intake::LinearPollRequest {
            team_key: query.scope_key.clone(),
            team_id: query.scope_id.clone(),
            state_types: query.state_kinds.clone(),
            first,
            after: query.cursor.clone(),
        };
        let page = self.fetch_issues_page(&request)?;
        let mut issues = Vec::with_capacity(page.issues.len());
        for issue in &page.issues {
            issues.push(crate::intake::linear_issue_to_tracked(issue)?);
        }
        Ok(kiln_provider_api::issue_tracker::IssuePage {
            issues,
            has_next_page: page.has_next_page,
            next_cursor: page.end_cursor,
        })
    }

    fn transition_issue(
        &mut self,
        issue_id: &kiln_core::types::ExternalRef,
        transition: &kiln_provider_api::issue_tracker::IssueStateTransition,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::issue_tracker::IssueTransitionReceipt>
    {
        kiln_provider_api::issue_tracker::admit_issue_transition(
            &self.capabilities(),
            issue_id,
            transition,
        )?;
        ensure_linear_namespace(issue_id)?;
        let lookup_bytes = self.execute_graphql(&crate::mirror::build_issue_lookup_request(
            issue_id.native_id.as_str(),
        ))?;
        let lookup = crate::mirror::parse_issue_lookup_response(&lookup_bytes)?;
        let state_id = crate::mirror::resolve_workflow_state_id(
            &transition.target_state,
            &lookup.team_states,
        )?;
        let labels = merge_labels(&lookup.label_ids, &transition.add_labels);
        let update_bytes = self.execute_graphql(&crate::mirror::build_issue_update_request(
            &lookup.id,
            Some(&state_id),
            labels.as_deref(),
        ))?;
        crate::mirror::parse_issue_update_response(&update_bytes)?;
        Ok(kiln_provider_api::issue_tracker::IssueTransitionReceipt {
            issue_ref: issue_id.clone(),
            state_updated: true,
        })
    }

    fn post_comment(
        &mut self,
        issue_id: &kiln_core::types::ExternalRef,
        comment: &kiln_provider_api::issue_tracker::IssueComment,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::issue_tracker::IssueCommentReceipt> {
        kiln_provider_api::issue_tracker::admit_issue_comment(
            &self.capabilities(),
            issue_id,
            comment,
        )?;
        ensure_linear_namespace(issue_id)?;
        let lookup_bytes = self.execute_graphql(&crate::mirror::build_issue_lookup_request(
            issue_id.native_id.as_str(),
        ))?;
        let lookup = crate::mirror::parse_issue_lookup_response(&lookup_bytes)?;
        let comment_bytes = self.execute_graphql(&crate::mirror::build_comment_create_request(
            &lookup.id,
            &comment.body,
        ))?;
        let comment_id = crate::mirror::parse_comment_create_response(&comment_bytes)?;
        Ok(kiln_provider_api::issue_tracker::IssueCommentReceipt {
            issue_ref: issue_id.clone(),
            comment_id,
        })
    }
}

fn ensure_linear_namespace(
    issue_id: &kiln_core::types::ExternalRef,
) -> kiln_provider_api::PortResult<()> {
    if issue_id.provider_namespace.as_str() != "linear" {
        return Err(crate::domain(
            "linear_provider_mismatch",
            "issue_id.provider_namespace",
            "Linear IssueTrackerPort only accepts provider_namespace=linear",
        ));
    }
    Ok(())
}

fn merge_labels(existing: &[String], added: &[String]) -> Option<Vec<String>> {
    if added.is_empty() {
        return None;
    }
    let mut merged = Vec::with_capacity(existing.len() + added.len());
    merged.extend(existing.iter().cloned());
    for label in added {
        if !merged.iter().any(|entry| entry == label) {
            merged.push(label.clone());
        }
    }
    Some(merged)
}
