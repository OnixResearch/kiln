//! Shared bounded HTTP response classification and body reading for Gitea API clients.

use std::io::Read;

use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use zeroize::Zeroizing;

use crate::secret::ResolvedSecret;
use crate::status::error_chain_timeout;
use crate::{domain, infrastructure};

pub(crate) struct GiteaHttpTransport {
    pub(crate) endpoint: String,
    pub(crate) token: ResolvedSecret,
    agent: ureq::Agent,
    max_response_bytes: usize,
    diagnostics: &'static HttpClientDiagnostics,
}

impl GiteaHttpTransport {
    pub(crate) fn new(
        endpoint: String,
        token: ResolvedSecret,
        agent: ureq::Agent,
        max_response_bytes: usize,
        diagnostics: &'static HttpClientDiagnostics,
    ) -> Self {
        Self {
            endpoint,
            token,
            agent,
            max_response_bytes,
            diagnostics,
        }
    }

    pub(crate) fn request(&self, method: &str, path: &str) -> PortResult<ureq::Request> {
        let authorization = Zeroizing::new(format!("token {}", self.token.as_str()?));
        Ok(self
            .agent
            .request(method, &format!("{}{path}", self.endpoint))
            .set("Authorization", &authorization)
            .set("Accept", "application/json")
            .set("User-Agent", "kiln-gitea-adapter"))
    }

    pub(crate) fn response(
        &self,
        result: Result<ureq::Response, ureq::Error>,
        mutation: bool,
        expected: u16,
    ) -> PortResult<ureq::Response> {
        classify_response(result, mutation, expected, self.diagnostics)
    }

    pub(crate) fn body(&self, response: ureq::Response, mutation: bool) -> PortResult<Vec<u8>> {
        read_bounded_body(
            response,
            self.max_response_bytes,
            mutation,
            self.diagnostics,
        )
    }
}

/// Diagnostic labels for one Gitea HTTP client surface (`status` or `merge_train`).
pub(crate) struct HttpClientDiagnostics {
    pub field: &'static str,
    pub timeout_unknown_code: &'static str,
    pub transport_unknown_code: &'static str,
    pub write_unknown_message: &'static str,
    pub timeout_code: &'static str,
    pub timeout_message: &'static str,
    pub transport_code: &'static str,
    pub transport_message: &'static str,
    pub rate_limit_code: &'static str,
    pub rate_limit_message: &'static str,
    pub denied_code: &'static str,
    pub denied_message: &'static str,
    pub conflict_error: Option<(&'static str, &'static str)>,
    pub response_unknown_code: &'static str,
    pub response_unknown_message: &'static str,
    pub server_code: &'static str,
    pub server_message: &'static str,
    pub rejected_code: &'static str,
    pub rejected_message: &'static str,
    pub body_unknown_code: &'static str,
    pub body_unknown_message: &'static str,
    pub body_read_unknown_code: &'static str,
    pub body_read_unknown_message: &'static str,
    pub body_bound_code: &'static str,
    pub body_bound_message: &'static str,
    pub body_would_block_is_timeout: bool,
}

fn failure(code: &str, message: &str) -> InfrastructureFailure {
    InfrastructureFailure {
        code: code.into(),
        message: message.into(),
    }
}

fn unknown(code: &str, message: &str) -> PortFailure {
    PortFailure::Unknown(failure(code, message))
}

pub(crate) fn classify_response(
    result: Result<ureq::Response, ureq::Error>,
    mutation: bool,
    expected: u16,
    diag: &HttpClientDiagnostics,
) -> PortResult<ureq::Response> {
    let response = match result {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(error)) => {
            let timed_out = error_chain_timeout(&error);
            return Err(if mutation {
                unknown(
                    if timed_out {
                        diag.timeout_unknown_code
                    } else {
                        diag.transport_unknown_code
                    },
                    diag.write_unknown_message,
                )
            } else if timed_out {
                PortFailure::TimedOut(failure(diag.timeout_code, diag.timeout_message))
            } else {
                infrastructure(diag.transport_code, diag.transport_message)
            });
        }
    };
    let code = response.status();
    if code == expected {
        return Ok(response);
    }
    if code == 429
        || (code == 403
            && (response.header("X-RateLimit-Remaining") == Some("0")
                || response.header("Retry-After").is_some()))
    {
        return Err(PortFailure::Retryable(failure(
            diag.rate_limit_code,
            diag.rate_limit_message,
        )));
    }
    if matches!(code, 401 | 403 | 404) {
        return Err(domain(diag.denied_code, diag.field, diag.denied_message));
    }
    if let Some((conflict_code, conflict_message)) = diag.conflict_error
        && matches!(code, 405 | 409 | 422)
    {
        return Err(domain(conflict_code, diag.field, conflict_message));
    }
    if mutation && (code >= 500 || code == 408 || (200..300).contains(&code)) {
        return Err(unknown(
            diag.response_unknown_code,
            diag.response_unknown_message,
        ));
    }
    if code == 408 {
        return Err(PortFailure::TimedOut(failure(
            diag.timeout_code,
            diag.timeout_message,
        )));
    }
    if code >= 500 {
        return Err(PortFailure::Retryable(failure(
            diag.server_code,
            diag.server_message,
        )));
    }
    Err(domain(
        diag.rejected_code,
        diag.field,
        diag.rejected_message,
    ))
}

pub(crate) fn read_bounded_body(
    response: ureq::Response,
    maximum_response_bytes: usize,
    mutation: bool,
    diag: &HttpClientDiagnostics,
) -> PortResult<Vec<u8>> {
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(maximum_response_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            let is_timeout = error.kind() == std::io::ErrorKind::TimedOut
                || (diag.body_would_block_is_timeout
                    && error.kind() == std::io::ErrorKind::WouldBlock);
            if mutation {
                unknown(diag.body_unknown_code, diag.body_unknown_message)
            } else if is_timeout {
                PortFailure::TimedOut(failure(diag.timeout_code, diag.timeout_message))
            } else {
                unknown(diag.body_read_unknown_code, diag.body_read_unknown_message)
            }
        })?;
    if bytes.len() > maximum_response_bytes {
        return Err(unknown(diag.body_bound_code, diag.body_bound_message));
    }
    Ok(bytes)
}
