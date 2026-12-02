//! Thin imperative HTTP shell for Linear GraphQL requests.
//!
//! Performs bounded `POST` calls with redacted credentials, zero redirects,
//! explicit timeouts, and bounded response reads. All schema validation and
//! error classification live in pure core functions.

use std::io::Read;
use std::time::Duration;

use kiln_core::types::ExternalRef;
use kiln_provider_api::PortResult;
use kiln_provider_api::issue_tracker::{
    IssueComment, IssueCommentReceipt, IssuePage, IssueQuery, IssueStateTransition,
    IssueTrackerCapabilities, IssueTrackerPort, IssueTransitionReceipt, admit_issue_comment,
    admit_issue_query, admit_issue_transition,
};
use serde_json::Value;

use crate::intake::{
    LinearPollPage, LinearPollRequest, LinearPollTransport, MAX_POLL_PAGE_SIZE, MAX_RESPONSE_BYTES,
    build_issues_query_request, classify_http_status, linear_issue_to_tracked,
    parse_graphql_issues_page,
};
use crate::mirror::{
    LinearMirrorTransport, build_comment_create_request, build_issue_lookup_request,
    build_issue_update_request, parse_comment_create_response, parse_issue_lookup_response,
    parse_issue_update_response, resolve_workflow_state_id,
};
use crate::secret::ResolvedSecret;
use crate::{domain, infrastructure, timed_out, validate_endpoint_url};

/// Maximum HTTP timeout accepted by [`LinearGraphQlClient`] (`5 minutes`).
pub const MAX_CLIENT_TIMEOUT_MS: u64 = 300_000;
/// Default HTTP timeout (`30s`).
pub const DEFAULT_CLIENT_TIMEOUT_MS: u64 = 30_000;

/// Thin, bounded Linear GraphQL HTTP client.
pub struct LinearGraphQlClient {
    api_key: ResolvedSecret,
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
    pub fn new(api_key: ResolvedSecret, endpoint: &str, timeout_ms: u64) -> PortResult<Self> {
        let https_only = validate_endpoint_url(endpoint)?;
        if timeout_ms == 0 || timeout_ms > MAX_CLIENT_TIMEOUT_MS {
            return Err(domain(
                "linear_timeout",
                "timeout_ms",
                "Linear HTTP timeout must be in 1..=300000 ms",
            ));
        }
        let timeout = Duration::from_millis(timeout_ms);
        let agent = ureq::AgentBuilder::new()
            .https_only(https_only)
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
    pub fn execute_graphql(&self, payload: &Value) -> PortResult<Vec<u8>> {
        let token = self.api_key.as_str()?;
        let body = serde_json::to_vec(payload).map_err(|_| {
            domain(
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
            Err(ureq::Error::Status(status, _)) => return Err(classify_http_status(status)),
            Err(ureq::Error::Transport(transport)) => {
                if matches!(transport.kind(), ureq::ErrorKind::Io)
                    && transport
                        .message()
                        .is_some_and(|msg| msg.to_ascii_lowercase().contains("timed out"))
                {
                    return Err(timed_out(
                        "linear_transport_timeout",
                        "Linear GraphQL request timed out",
                    ));
                }
                return Err(infrastructure(
                    "linear_transport",
                    "Linear GraphQL transport failed",
                ));
            }
        };

        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(u64::try_from(MAX_RESPONSE_BYTES + 1).unwrap_or(u64::MAX))
            .read_to_end(&mut bytes)
            .map_err(|_| {
                infrastructure(
                    "linear_response_read",
                    "Linear GraphQL response body could not be read",
                )
            })?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(domain(
                "linear_response_bound",
                "response",
                "Linear GraphQL response exceeds its byte bound",
            ));
        }
        Ok(bytes)
    }
}

impl LinearPollTransport for LinearGraphQlClient {
    fn fetch_issues_page(&mut self, request: &LinearPollRequest) -> PortResult<LinearPollPage> {
        let payload = build_issues_query_request(request)?;
        let bytes = self.execute_graphql(&payload)?;
        parse_graphql_issues_page(&bytes, request.first)
    }
}

impl LinearMirrorTransport for LinearGraphQlClient {
    fn post_graphql(&self, payload: &Value) -> PortResult<Vec<u8>> {
        self.execute_graphql(payload)
    }
}

impl IssueTrackerPort for LinearGraphQlClient {
    fn capabilities(&self) -> IssueTrackerCapabilities {
        IssueTrackerCapabilities {
            supports_state_transitions: true,
            supports_comments: true,
            supports_labels: true,
            supports_dependencies: true,
            supports_cursor_pagination: true,
        }
    }

    fn list_issues(&mut self, query: &IssueQuery) -> PortResult<IssuePage> {
        admit_issue_query(&self.capabilities(), query)?;
        let first = u8::try_from(query.limit)
            .unwrap_or(MAX_POLL_PAGE_SIZE)
            .min(MAX_POLL_PAGE_SIZE);
        let request = LinearPollRequest {
            team_key: query.scope_key.clone(),
            team_id: query.scope_id.clone(),
            state_types: query.state_kinds.clone(),
            first,
            after: query.cursor.clone(),
        };
        let page = self.fetch_issues_page(&request)?;
        let mut issues = Vec::with_capacity(page.issues.len());
        for issue in &page.issues {
            issues.push(linear_issue_to_tracked(issue)?);
        }
        Ok(IssuePage {
            issues,
            has_next_page: page.has_next_page,
            next_cursor: page.end_cursor,
        })
    }

    fn transition_issue(
        &mut self,
        issue_id: &ExternalRef,
        transition: &IssueStateTransition,
    ) -> PortResult<IssueTransitionReceipt> {
        admit_issue_transition(&self.capabilities(), issue_id, transition)?;
        if issue_id.provider_namespace.as_str() != "linear" {
            return Err(domain(
                "linear_provider_mismatch",
                "issue_id.provider_namespace",
                "Linear IssueTrackerPort only accepts provider_namespace=linear",
            ));
        }
        let lookup_bytes =
            self.execute_graphql(&build_issue_lookup_request(issue_id.native_id.as_str()))?;
        let lookup = parse_issue_lookup_response(&lookup_bytes)?;
        let state_id = resolve_workflow_state_id(&transition.target_state, &lookup.team_states)?;
        let labels = if transition.add_labels.is_empty() {
            None
        } else {
            let mut merged = lookup.label_ids.clone();
            for label in &transition.add_labels {
                if !merged.iter().any(|existing| existing == label) {
                    merged.push(label.clone());
                }
            }
            Some(merged)
        };
        let update_bytes = self.execute_graphql(&build_issue_update_request(
            &lookup.id,
            Some(&state_id),
            labels.as_deref(),
        ))?;
        parse_issue_update_response(&update_bytes)?;
        Ok(IssueTransitionReceipt {
            issue_ref: issue_id.clone(),
            state_updated: true,
        })
    }

    fn post_comment(
        &mut self,
        issue_id: &ExternalRef,
        comment: &IssueComment,
    ) -> PortResult<IssueCommentReceipt> {
        admit_issue_comment(&self.capabilities(), issue_id, comment)?;
        if issue_id.provider_namespace.as_str() != "linear" {
            return Err(domain(
                "linear_provider_mismatch",
                "issue_id.provider_namespace",
                "Linear IssueTrackerPort only accepts provider_namespace=linear",
            ));
        }
        let lookup_bytes =
            self.execute_graphql(&build_issue_lookup_request(issue_id.native_id.as_str()))?;
        let lookup = parse_issue_lookup_response(&lookup_bytes)?;
        let comment_bytes =
            self.execute_graphql(&build_comment_create_request(&lookup.id, &comment.body))?;
        let comment_id = parse_comment_create_response(&comment_bytes)?;
        Ok(IssueCommentReceipt {
            issue_ref: issue_id.clone(),
            comment_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intake::{LinearIssueAdmission, poll_linear_issues};
    use crate::policy::tests::sample_policy;
    use kiln_provider_api::PortFailure;
    use serde_json::json;
    use std::io::Write as _;
    use std::net::TcpListener;

    fn mock_server(
        responses: Vec<(&'static str, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
        let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
        let handle = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap_or_else(|_| unreachable!());
                let mut raw = Vec::new();
                let mut buf = [0u8; 2048];
                let mut header_end = None;
                let mut content_length = 0usize;
                loop {
                    let read = stream.read(&mut buf).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    raw.extend_from_slice(buf.get(..read).unwrap_or(&[]));
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(raw.get(..pos).unwrap_or(&[]));
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_length
                    {
                        break;
                    }
                }
                captured.push(String::from_utf8_lossy(&raw).into_owned());
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(resp.as_bytes())
                    .unwrap_or_else(|_| unreachable!());
            }
            captured
        });
        (format!("http://{addr}/graphql"), handle)
    }

    fn key() -> ResolvedSecret {
        ResolvedSecret::from_bytes(b"lin_api_fixture_secret".to_vec())
            .unwrap_or_else(|_| unreachable!())
    }

    #[test]
    fn paginated_graphql_poll_works_against_local_mock_and_redacts_secret_in_debug() {
        let page1 = serde_json::to_string(&json!({
            "data": {
                "issues": {
                    "nodes": [{
                        "id": "uuid-1",
                        "identifier": "ENG-10",
                        "title": "First page issue",
                        "description": "page 1",
                        "priority": 1,
                        "url": "https://linear.app/onix/issue/ENG-10",
                        "updatedAt": "2026-12-02T10:00:00.000Z",
                        "team": { "id": "t-1", "key": "ENG" },
                        "state": { "name": "Todo", "type": "unstarted" },
                        "labels": { "nodes": [] },
                        "relations": { "nodes": [] },
                        "inverseRelations": { "nodes": [] }
                    }],
                    "pageInfo": { "hasNextPage": true, "endCursor": "cursor-page-2" }
                }
            }
        }))
        .unwrap_or_else(|_| unreachable!());
        let page2 = serde_json::to_string(&json!({
            "data": {
                "issues": {
                    "nodes": [{
                        "id": "uuid-2",
                        "identifier": "ENG-11",
                        "title": "Second page issue",
                        "description": "page 2",
                        "priority": 3,
                        "url": "https://linear.app/onix/issue/ENG-11",
                        "updatedAt": "2026-12-02T10:05:00.000Z",
                        "team": { "id": "t-1", "key": "ENG" },
                        "state": { "name": "In Progress", "type": "started" },
                        "labels": { "nodes": [] },
                        "relations": { "nodes": [] },
                        "inverseRelations": { "nodes": [] }
                    }],
                    "pageInfo": { "hasNextPage": false, "endCursor": null }
                }
            }
        }))
        .unwrap_or_else(|_| unreachable!());

        let (endpoint, handle) = mock_server(vec![("200 OK", page1), ("200 OK", page2)]);
        let mut client =
            LinearGraphQlClient::new(key(), &endpoint, 5_000).unwrap_or_else(|_| unreachable!());
        assert!(!format!("{client:?}").contains("lin_api_fixture_secret"));

        let admissions = poll_linear_issues(&sample_policy(), &mut client, 5, None)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(admissions.len(), 2);
        assert!(matches!(
            admissions.first(),
            Some(LinearIssueAdmission::Work(w)) if w.title == "ENG-10: First page issue" && w.priority == 100
        ));
        assert!(matches!(
            admissions.get(1),
            Some(LinearIssueAdmission::Work(w)) if w.title == "ENG-11: Second page issue" && w.priority == 50
        ));

        let requests = handle.join().unwrap_or_else(|_| unreachable!());
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .first()
                .is_some_and(|r| r.contains("Authorization: lin_api_fixture_secret"))
        );
        assert!(
            requests
                .get(1)
                .is_some_and(|r| r.contains("\"after\":\"cursor-page-2\""))
        );
    }

    #[test]
    fn http_401_429_500_and_graphql_errors_classify_cleanly() {
        let cases = [
            ("401 Unauthorized", "{}", "linear_unauthorized"),
            ("429 Too Many Requests", "{}", "linear_rate_limited"),
            ("500 Internal Server Error", "{}", "linear_server_error"),
            (
                "200 OK",
                r#"{"errors":[{"message":"Invalid query"}]}"#,
                "linear_graphql_error",
            ),
        ];
        for (status, body, expected_code) in cases {
            let (endpoint, handle) = mock_server(vec![(status, body.to_owned())]);
            let mut client = LinearGraphQlClient::new(key(), &endpoint, 5_000)
                .unwrap_or_else(|_| unreachable!());
            let err = poll_linear_issues(&sample_policy(), &mut client, 2, None)
                .err()
                .unwrap_or_else(|| unreachable!("expected error for {status}"));
            let actual_code = match err {
                PortFailure::Domain(d) => d.code,
                PortFailure::Infrastructure(i)
                | PortFailure::Retryable(i)
                | PortFailure::TimedOut(i)
                | PortFailure::Cancelled(i)
                | PortFailure::Unknown(i) => i.code,
            };
            assert_eq!(actual_code, expected_code);
            let _ = handle.join();
        }
    }

    #[test]
    fn linear_client_implements_generic_issue_tracker_port_for_intake_and_mirroring() {
        use crate::intake::poll_via_issue_tracker;
        use crate::mirror::{
            LinearClaimMirrorEvent, LinearMirrorConfig, LinearMirrorOutcome, mirror_claim_via_port,
        };
        use std::collections::BTreeSet;
        use std::path::PathBuf;

        let poll_page = serde_json::to_string(&json!({
            "data": {
                "issues": {
                    "nodes": [{
                        "id": "uuid-99",
                        "identifier": "ENG-99",
                        "title": "Port-based Linear issue",
                        "description": "via IssueTrackerPort",
                        "priority": 2,
                        "url": "https://linear.app/onix/issue/ENG-99",
                        "updatedAt": "2026-12-02T14:00:00.000Z",
                        "team": { "id": "t-1", "key": "ENG" },
                        "state": { "name": "Todo", "type": "unstarted" },
                        "labels": { "nodes": [] },
                        "relations": { "nodes": [] },
                        "inverseRelations": { "nodes": [] }
                    }],
                    "pageInfo": { "hasNextPage": false, "endCursor": null }
                }
            }
        }))
        .unwrap_or_else(|_| unreachable!());
        let lookup = serde_json::to_string(&json!({
            "data": {
                "issue": {
                    "id": "uuid-99",
                    "identifier": "ENG-99",
                    "labelIds": [],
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
        .unwrap_or_else(|_| unreachable!());
        let update_ok = serde_json::to_string(&json!({
            "data": { "issueUpdate": { "success": true, "issue": { "id": "uuid-99", "identifier": "ENG-99" } } }
        }))
        .unwrap_or_else(|_| unreachable!());
        let comment_ok = serde_json::to_string(&json!({
            "data": { "commentCreate": { "success": true, "comment": { "id": "c-port-1" } } }
        }))
        .unwrap_or_else(|_| unreachable!());

        let (endpoint, handle) = mock_server(vec![
            ("200 OK", poll_page),
            ("200 OK", lookup.clone()),
            ("200 OK", update_ok),
            ("200 OK", lookup),
            ("200 OK", comment_ok),
        ]);
        let mut client =
            LinearGraphQlClient::new(key(), &endpoint, 5_000).unwrap_or_else(|_| unreachable!());

        // 1. Intake via generic IssueTrackerPort
        let admissions = poll_via_issue_tracker(&sample_policy(), &mut client, 2, None)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(admissions.len(), 1);
        assert!(matches!(
            admissions.first(),
            Some(LinearIssueAdmission::Work(w)) if w.title == "ENG-99: Port-based Linear issue" && w.priority == 75
        ));

        // 2. Live Claim Mirror via generic IssueTrackerPort
        let mirror_cfg = LinearMirrorConfig {
            enabled: true,
            endpoint: Some(endpoint),
            secret_file: Some(PathBuf::from("/run/secrets/linear-api-key")),
            timeout_ms: 5_000,
            in_progress_state: Some("In Progress".to_owned()),
            in_review_state: Some("In Review".to_owned()),
            todo_state: Some("Todo".to_owned()),
            claim_label_id: Some("lbl-1".to_owned()),
            team_keys: BTreeSet::from(["ENG".to_owned()]),
        };
        let mirrored = mirror_claim_via_port(
            &mirror_cfg,
            &LinearClaimMirrorEvent::Grant {
                issue_identifier: "ENG-99".to_owned(),
                holder: "agent@host/s1".to_owned(),
                scope: "onixresearch/kiln crates".to_owned(),
                fence: 5,
                expires_ms: 1_796_226_000_000,
                purpose: "ENG-99 port test".to_owned(),
            },
            &mut client,
        )
        .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(
            mirrored,
            LinearMirrorOutcome::Mirrored {
                issue_id: "ENG-99".to_owned(),
                state_updated: true,
                comment_id: "c-port-1".to_owned(),
            }
        );

        // 3. Negative: non-linear ExternalRef fails closed before HTTP call.
        let wrong_ref =
            ExternalRef::new("github", "issue", "owner/repo#1").unwrap_or_else(|_| unreachable!());
        assert!(
            client
                .post_comment(
                    &wrong_ref,
                    &IssueComment {
                        body: "nope".to_owned()
                    }
                )
                .is_err()
        );

        let sent = handle.join().unwrap_or_else(|_| unreachable!());
        assert_eq!(sent.len(), 5);
    }
}
