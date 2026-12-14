//! Authenticated bounded GitHub issue polling over HTTPS.
//!
//! The transport performs one bounded GET per page against a fixed API origin,
//! validates the token and response headers, rejects pull requests from the
//! issues feed, and derives the next page from a bounded `Link` header. It does
//! not retry, schedule, admit or dispatch; callers use `poll_implementation_issues`.

use std::io::Read;
#[cfg(test)]
use std::time::Duration;

use kiln_provider_api::PortResult;
use serde::Deserialize;

use crate::http_client::{GithubHttpClient, HttpClientSpec, HttpGetSpec, format_rfc3339_utc};
use crate::implementation::timestamp_millis;
use crate::poll::{IssuePollPage, IssuePollRecord, IssuePollRequest, IssuePollTransport};
use crate::secret::ResolvedSecret;
use crate::{domain, infrastructure};

const API_VERSION: &str = "2022-11-28";
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINK_BYTES: usize = 2048;
const MAX_ACTOR_BYTES: usize = 128;

const HTTP_CLIENT_SPEC: HttpClientSpec = HttpClientSpec {
    timeout_code: "github_poll_timeout",
    timeout_field: "poll.timeout_ms",
    timeout_message: "poll timeout must be positive",
    max_timeout_ms: None,
    validate_token_header_bytes: false,
    token_code: "",
    #[cfg(any(test, feature = "protocol-fixtures"))]
    fixture: crate::http_client::FixtureEndpointSpec {
        code: "github_poll_endpoint",
        field: "poll.endpoint",
        missing_port_message: "fixture endpoint must declare a loopback port",
    },
};

const HTTP_GET_SPEC: HttpGetSpec = HttpGetSpec {
    unauthorized_code: "github_poll_unauthorized",
    http_field: "poll.http",
    unauthorized_message: "GitHub polling credentials were refused",
    not_found_code: "github_poll_not_found",
    not_found_message: "GitHub repository was not found for polling",
    rate_limited: Some((
        "github_poll_rate_limited",
        "GitHub polling was rate limited; outcome is unknown",
    )),
    status_code: "github_poll_status",
    status_prefix: "GitHub polling returned HTTP",
    transport_code: "github_poll_transport",
    transport_message: "GitHub polling transport failed",
};

/// Fixed-origin GitHub issue polling transport.
pub struct GithubIssuePollClient {
    http: GithubHttpClient,
}

impl std::fmt::Debug for GithubIssuePollClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GithubIssuePollClient")
            .field("endpoint", &self.http.endpoint)
            .finish_non_exhaustive()
    }
}

impl GithubIssuePollClient {
    pub fn new(token: ResolvedSecret, timeout_ms: u64) -> PortResult<Self> {
        Ok(Self {
            http: GithubHttpClient::new(token, timeout_ms, &HTTP_CLIENT_SPEC)?,
        })
    }

    #[cfg(test)]
    fn new_fixture(token: ResolvedSecret, timeout_ms: u64, endpoint: &str) -> PortResult<Self> {
        Ok(Self {
            http: GithubHttpClient::new_fixture(token, timeout_ms, endpoint, &HTTP_CLIENT_SPEC)?,
        })
    }

    fn url(&self, request: &IssuePollRequest) -> PortResult<String> {
        if !identifier(&request.owner)
            || !identifier(&request.repository)
            || request.page == 0
            || request.per_page == 0
            || request.per_page > 100
        {
            return Err(domain(
                "github_poll_request",
                "poll.request",
                "poll request owner, repository, page or page size is invalid",
            ));
        }
        let mut url = format!(
            "{}/repos/{}/{}/issues?state=all&sort=updated&direction=asc&per_page={}&page={}",
            self.http.endpoint, request.owner, request.repository, request.per_page, request.page
        );
        if request.since_ms != 0 {
            url.push_str("&since=");
            url.push_str(&rfc3339(request.since_ms)?);
        }
        Ok(url)
    }

    fn get(&self, url: &str) -> PortResult<ureq::Response> {
        self.http.get_response(url, API_VERSION, &HTTP_GET_SPEC)
    }
}

impl IssuePollTransport for GithubIssuePollClient {
    // r[impl kiln.implementation.polling] r[impl kiln.github.poll.transport] r[impl kiln.github.poll.transport.scenario.refused]
    fn list_issues(&mut self, request: &IssuePollRequest) -> PortResult<IssuePollPage> {
        let url = self.url(request)?;
        let response = self.get(&url)?;
        let next_page = next_page(response.header("link"), request.page)?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(u64::try_from(MAX_RESPONSE_BYTES + 1).unwrap_or(u64::MAX))
            .read_to_end(&mut bytes)
            .map_err(|_| {
                infrastructure(
                    "github_poll_body",
                    "GitHub polling response body could not be read",
                )
            })?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(domain(
                "github_poll_response_bound",
                "poll.response",
                "GitHub polling response exceeds its byte bound",
            ));
        }
        let raw: Vec<RawIssue> = serde_json::from_slice(&bytes).map_err(|_| {
            domain(
                "github_poll_payload",
                "poll.response",
                "GitHub polling response is not an issue array",
            )
        })?;
        if raw.len() > usize::from(request.per_page) {
            return Err(domain(
                "github_poll_page_bound",
                "poll.response",
                "GitHub polling page exceeds its requested size",
            ));
        }
        let mut records = Vec::with_capacity(raw.len());
        for issue in raw {
            if issue.pull_request.is_some() {
                continue;
            }
            let actor = issue.user.login;
            if issue.number == 0
                || actor.is_empty()
                || actor.len() > MAX_ACTOR_BYTES
                || actor.chars().any(char::is_control)
                || !matches!(issue.state.as_str(), "open" | "closed")
            {
                return Err(domain(
                    "github_poll_record",
                    "poll.record",
                    "GitHub polling record is malformed",
                ));
            }
            let updated_at_ms = timestamp_millis(&issue.updated_at).ok_or_else(|| {
                domain(
                    "github_poll_timestamp",
                    "poll.record.updated_at",
                    "GitHub polling record has an invalid timestamp",
                )
            })?;
            records.push(IssuePollRecord {
                number: issue.number,
                title: issue.title,
                body: issue.body,
                state: issue.state,
                updated_at_ms,
                actor,
                labels: issue.labels.into_iter().map(|label| label.name).collect(),
            });
        }
        Ok(IssuePollPage { records, next_page })
    }
}

#[derive(Deserialize)]
struct RawIssue {
    number: u64,
    title: String,
    #[serde(default)]
    body: Option<String>,
    state: String,
    updated_at: String,
    user: RawUser,
    #[serde(default)]
    pull_request: Option<serde_json::Value>,
    #[serde(default)]
    labels: Vec<RawLabel>,
}

#[derive(Deserialize)]
struct RawLabel {
    name: String,
}

#[derive(Deserialize)]
struct RawUser {
    login: String,
}

fn identifier(value: &str) -> bool {
    kiln_types::is_valid_safe_id(value, 128)
}

pub(crate) fn next_page(link: Option<&str>, current: u32) -> PortResult<Option<u32>> {
    let Some(link) = link else {
        return Ok(None);
    };
    if link.len() > MAX_LINK_BYTES || link.chars().any(char::is_control) {
        return Err(domain(
            "github_poll_link",
            "poll.link",
            "GitHub polling Link header is malformed or oversized",
        ));
    }
    for part in link.split(',') {
        let part = part.trim();
        if !part.contains("rel=\"next\"") {
            continue;
        }
        let start = part
            .find("?page=")
            .map(|index| index + "?page=".len())
            .or_else(|| part.find("&page=").map(|index| index + "&page=".len()))
            .ok_or_else(|| {
                domain(
                    "github_poll_link",
                    "poll.link",
                    "GitHub polling next link has no page",
                )
            })?;
        let digits: String = part[start..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let page = digits.parse::<u32>().map_err(|_| {
            domain(
                "github_poll_link",
                "poll.link",
                "GitHub polling next page is invalid",
            )
        })?;
        if page <= current {
            return Err(domain(
                "github_poll_link",
                "poll.link",
                "GitHub polling next page does not advance",
            ));
        }
        return Ok(Some(page));
    }
    Ok(None)
}

fn rfc3339(ms: u64) -> PortResult<String> {
    format_rfc3339_utc(ms, "github_poll_timestamp", "poll.since")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::net::TcpListener;

    fn respond(
        status: &str,
        link: Option<&str>,
        body: &str,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
        listener
            .set_nonblocking(false)
            .unwrap_or_else(|_| unreachable!());
        let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
        let response = body.to_string();
        let status = status.to_string();
        let link = link.map(str::to_string);
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap_or_else(|_| unreachable!());
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).unwrap_or_else(|_| unreachable!());
                if read == 0 {
                    break;
                }
                request.extend_from_slice(buffer.get(..read).unwrap_or(&[]));
            }
            let mut head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                response.len()
            );
            if let Some(link) = link {
                head.push_str(&format!("Link: {link}\r\n"));
            }
            head.push_str("\r\n");
            head.push_str(&response);
            stream
                .write_all(head.as_bytes())
                .unwrap_or_else(|_| unreachable!());
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{address}"), handle)
    }

    fn token() -> ResolvedSecret {
        ResolvedSecret::from_bytes(b"fixture-token".to_vec()).unwrap_or_else(|_| unreachable!())
    }

    fn request() -> IssuePollRequest {
        IssuePollRequest {
            owner: "octocat".to_string(),
            repository: "hello-world".to_string(),
            since_ms: 0,
            page: 1,
            per_page: 100,
        }
    }

    #[test]
    fn rfc3339_matches_the_github_timestamp_parser() {
        assert_eq!(
            rfc3339(0).unwrap_or_else(|_| unreachable!()),
            "1970-01-01T00:00:00Z"
        );
        let millis = timestamp_millis("2026-11-11T13:51:08Z").unwrap_or_else(|| unreachable!());
        assert_eq!(
            rfc3339(millis).unwrap_or_else(|_| unreachable!()),
            "2026-11-11T13:51:08Z"
        );
    }

    #[test]
    // r[verify kiln.github.poll.transport] r[verify kiln.github.poll.transport.scenario.pages]
    fn authenticated_polling_filters_pull_requests_and_reads_next_page() {
        let body = r#"[
            {"number":1,"title":"issue","body":"body","state":"open","updated_at":"2026-11-11T10:00:00Z","user":{"login":"operator"},"labels":[{"id":7,"name":"kiln-pilot","color":"ffffff"}]},
            {"number":2,"title":"pr","state":"open","updated_at":"2026-11-11T10:01:00Z","user":{"login":"operator"},"pull_request":{}}
        ]"#;
        let (endpoint, handle) = respond(
            "200 OK",
            Some(
                "<https://api.github.com/repositories/1/issues?per_page=100&page=2>; rel=\"next\"",
            ),
            body,
        );
        let mut client = GithubIssuePollClient::new_fixture(token(), 5_000, &endpoint)
            .unwrap_or_else(|_| unreachable!());
        let page = client
            .list_issues(&request())
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert_eq!(page.next_page, Some(2));
        assert_eq!(page.records.len(), 1);
        let record = page.records.first().unwrap_or_else(|| unreachable!());
        assert_eq!(record.number, 1);
        assert_eq!(record.actor, "operator");
        assert_eq!(record.state, "open");
        assert_eq!(record.labels, vec!["kiln-pilot".to_string()]);
        let request = handle.join().unwrap_or_else(|_| unreachable!());
        assert!(request.starts_with("GET /repos/octocat/hello-world/issues?"));
        assert!(request.contains("Authorization: Bearer fixture-token"));
        assert!(request.contains("per_page=100"));
        assert!(request.contains("page=1"));
    }

    #[test]
    // r[verify kiln.github.poll.transport.scenario.refused]
    fn refused_credentials_and_malformed_pages_fail() {
        let (endpoint, handle) = respond("401 Unauthorized", None, "{}");
        let mut client = GithubIssuePollClient::new_fixture(token(), 5_000, &endpoint)
            .unwrap_or_else(|_| unreachable!());
        assert!(client.list_issues(&request()).is_err());
        let _ = handle.join();

        let (endpoint, handle) = respond("200 OK", None, "not json");
        let mut client = GithubIssuePollClient::new_fixture(token(), 5_000, &endpoint)
            .unwrap_or_else(|_| unreachable!());
        assert!(client.list_issues(&request()).is_err());
        let _ = handle.join();
    }

    // r[verify kiln.github.poll.transport.scenario.bounds]
    #[test]
    fn next_page_rejects_regression_and_malformed_links() {
        assert_eq!(
            next_page(Some("<https://api.github.com/x?page=2>; rel=\"next\""), 1)
                .unwrap_or_else(|_| unreachable!()),
            Some(2)
        );
        assert!(next_page(Some("<https://api.github.com/x?page=1>; rel=\"next\""), 1).is_err());
        assert!(next_page(Some("<https://api.github.com/x>; rel=\"next\""), 1).is_err());
        assert!(next_page(Some(&"x".repeat(MAX_LINK_BYTES + 1)), 1).is_err());
    }
}
