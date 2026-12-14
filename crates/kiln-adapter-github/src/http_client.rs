//! Shared fixed-origin GitHub HTTP client builder, bounded GET/JSON decoding,
//! Link-header pagination, percent-encoding, RFC 3339 formatting, and loopback
//! fixture validation.

use std::io::Read;
use std::time::Duration;

use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use serde::de::DeserializeOwned;

use crate::secret::ResolvedSecret;
use crate::status::BoundedGithubResolver;
use crate::{domain, infrastructure};

pub(crate) const GITHUB_API_ORIGIN: &str = "https://api.github.com";

/// Diagnostic labels for constructing one GitHub HTTP client.
pub(crate) struct HttpClientSpec {
    pub timeout_code: &'static str,
    pub timeout_field: &'static str,
    pub timeout_message: &'static str,
    pub max_timeout_ms: Option<u64>,
    pub validate_token_header_bytes: bool,
    pub token_code: &'static str,
    #[cfg(any(test, feature = "protocol-fixtures"))]
    pub fixture: FixtureEndpointSpec,
}

/// Diagnostic labels for loopback HTTP fixture endpoints.
#[cfg(any(test, feature = "protocol-fixtures"))]
pub(crate) struct FixtureEndpointSpec {
    pub code: &'static str,
    pub field: &'static str,
    pub missing_port_message: &'static str,
}

/// Diagnostic labels for a bounded GitHub API `GET` request.
pub(crate) struct HttpGetSpec {
    pub unauthorized_code: &'static str,
    pub http_field: &'static str,
    pub unauthorized_message: &'static str,
    pub not_found_code: &'static str,
    pub not_found_message: &'static str,
    pub rate_limited: Option<(&'static str, &'static str)>,
    pub status_code: &'static str,
    pub status_prefix: &'static str,
    pub transport_code: &'static str,
    pub transport_message: &'static str,
}

/// Diagnostic labels for bounded JSON response decoding.
pub(crate) struct HttpDecodeSpec {
    pub body_code: &'static str,
    pub body_message: &'static str,
    pub bound_code: &'static str,
    pub response_field: &'static str,
    pub bound_message: &'static str,
    pub payload_code: &'static str,
    pub payload_message: &'static str,
}

/// Shared HTTP client transport holding redacted credentials, origin, and bounded `ureq` agent.
pub(crate) struct GithubHttpClient {
    pub(crate) token: ResolvedSecret,
    pub(crate) endpoint: String,
    pub(crate) agent: ureq::Agent,
}

impl GithubHttpClient {
    pub(crate) fn new(
        token: ResolvedSecret,
        timeout_ms: u64,
        spec: &HttpClientSpec,
    ) -> PortResult<Self> {
        Self::build(token, timeout_ms, GITHUB_API_ORIGIN.to_string(), true, spec)
    }

    pub(crate) fn new_or_fixture_env(
        token: ResolvedSecret,
        timeout_ms: u64,
        spec: &HttpClientSpec,
        fixture_env_var: &str,
    ) -> PortResult<Self> {
        // Default builds never read this qualification-only transport override.
        #[cfg(feature = "protocol-fixtures")]
        if let Some(endpoint) = std::env::var_os(fixture_env_var) {
            let endpoint = endpoint.into_string().map_err(|_| {
                domain(
                    spec.fixture.code,
                    spec.fixture.field,
                    "fixture endpoint must be a UTF-8 loopback HTTP origin",
                )
            })?;
            return Self::new_fixture(token, timeout_ms, &endpoint, spec);
        }
        #[cfg(not(feature = "protocol-fixtures"))]
        let _ = fixture_env_var;
        Self::new(token, timeout_ms, spec)
    }

    #[cfg(any(test, feature = "protocol-fixtures"))]
    pub(crate) fn new_fixture(
        token: ResolvedSecret,
        timeout_ms: u64,
        endpoint: &str,
        spec: &HttpClientSpec,
    ) -> PortResult<Self> {
        let fixture = &spec.fixture;
        let authority = endpoint.strip_prefix("http://").ok_or_else(|| {
            domain(
                fixture.code,
                fixture.field,
                "fixture endpoint must be a loopback HTTP origin",
            )
        })?;
        let (host, port) = authority
            .rsplit_once(':')
            .ok_or_else(|| domain(fixture.code, fixture.field, fixture.missing_port_message))?;
        if !matches!(host, "127.0.0.1" | "[::1]")
            || port.parse::<u16>().ok().is_none_or(|port| port == 0)
        {
            return Err(domain(
                fixture.code,
                fixture.field,
                "fixture endpoint must be a loopback HTTP origin",
            ));
        }
        Self::build(token, timeout_ms, endpoint.to_string(), false, spec)
    }

    pub(crate) fn get_response(
        &self,
        url: &str,
        api_version: &str,
        spec: &HttpGetSpec,
    ) -> PortResult<ureq::Response> {
        let token = self.token.as_str()?;
        match self
            .agent
            .get(url)
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", api_version)
            .set("User-Agent", "kiln")
            .call()
        {
            Ok(response) => Ok(response),
            Err(ureq::Error::Status(401 | 403, _)) => Err(domain(
                spec.unauthorized_code,
                spec.http_field,
                spec.unauthorized_message,
            )),
            Err(ureq::Error::Status(404, _)) => Err(domain(
                spec.not_found_code,
                spec.http_field,
                spec.not_found_message,
            )),
            Err(ureq::Error::Status(429, _)) if spec.rate_limited.is_some() => {
                let (code, message) = spec.rate_limited.unwrap_or(("", ""));
                Err(PortFailure::Unknown(InfrastructureFailure {
                    code: code.to_string(),
                    message: message.to_string(),
                }))
            }
            Err(ureq::Error::Status(status, _)) => Err(infrastructure(
                spec.status_code,
                &format!("{} {status}", spec.status_prefix),
            )),
            Err(_) => Err(infrastructure(spec.transport_code, spec.transport_message)),
        }
    }

    pub(crate) fn decode_json<T: DeserializeOwned>(
        response: ureq::Response,
        max_bytes: usize,
        spec: &HttpDecodeSpec,
    ) -> PortResult<T> {
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(u64::try_from(max_bytes.saturating_add(1)).unwrap_or(u64::MAX))
            .read_to_end(&mut bytes)
            .map_err(|_| infrastructure(spec.body_code, spec.body_message))?;
        if bytes.len() > max_bytes {
            return Err(domain(
                spec.bound_code,
                spec.response_field,
                spec.bound_message,
            ));
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| domain(spec.payload_code, spec.response_field, spec.payload_message))
    }

    fn build(
        token: ResolvedSecret,
        timeout_ms: u64,
        endpoint: String,
        https: bool,
        spec: &HttpClientSpec,
    ) -> PortResult<Self> {
        if timeout_ms == 0 || spec.max_timeout_ms.is_some_and(|max| timeout_ms > max) {
            return Err(domain(
                spec.timeout_code,
                spec.timeout_field,
                spec.timeout_message,
            ));
        }
        if spec.validate_token_header_bytes
            && !token.as_bytes().iter().all(|b| (b'!'..=b'~').contains(b))
        {
            return Err(domain(
                spec.token_code,
                "secret",
                "GitHub token is not valid header material",
            ));
        }
        let timeout = Duration::from_millis(timeout_ms);
        let mut builder = ureq::AgentBuilder::new()
            .https_only(https)
            .redirects(0)
            .try_proxy_from_env(false)
            .max_idle_connections(0)
            .timeout(timeout)
            .timeout_connect(timeout);
        if https {
            let resolver = BoundedGithubResolver::current_executable(timeout_ms)?;
            builder = builder.resolver(move |netloc: &str| resolver.resolve(netloc));
        }
        Ok(Self {
            token,
            endpoint,
            agent: builder.build(),
        })
    }
}

pub(crate) fn has_next_link(
    link: Option<&str>,
    code: &str,
    field: &str,
    message: &str,
) -> PortResult<bool> {
    let Some(link) = link else {
        return Ok(false);
    };
    if link.len() > 2048
        || link.chars().any(char::is_control)
        || !link.split(',').all(|part| {
            let part = part.trim();
            part.starts_with('<')
                && part.contains(">; rel=\"")
                && [
                    "rel=\"next\"",
                    "rel=\"prev\"",
                    "rel=\"first\"",
                    "rel=\"last\"",
                ]
                .iter()
                .any(|relation| part.ends_with(*relation))
        })
    {
        return Err(domain(code, field, message));
    }
    Ok(link.contains("rel=\"next\""))
}

pub(crate) fn percent_encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

pub(crate) fn format_rfc3339_utc(ms: u64, code: &str, field: &str) -> PortResult<String> {
    let seconds = i64::try_from(ms / 1_000)
        .map_err(|_| domain(code, field, "poll timestamp exceeds its supported range"))?;
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days, admitted for 1970..9999.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    if !(1970..=9999).contains(&year) {
        return Err(domain(
            code,
            field,
            "poll timestamp is outside the supported range",
        ));
    }
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
}
