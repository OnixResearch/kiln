//! Shared fixed-origin GitHub HTTP client builder and loopback fixture validation.

use std::time::Duration;

use kiln_provider_api::PortResult;

use crate::domain;
use crate::secret::ResolvedSecret;
use crate::status::BoundedGithubResolver;

pub(crate) const GITHUB_API_ORIGIN: &str = "https://api.github.com";

/// Diagnostic labels for constructing one GitHub HTTP client.
pub(crate) struct HttpClientSpec {
    pub timeout_code: &'static str,
    pub timeout_field: &'static str,
    pub timeout_message: &'static str,
    pub max_timeout_ms: Option<u64>,
    pub validate_token_header_bytes: bool,
    pub token_code: &'static str,
}

/// Diagnostic labels for loopback HTTP fixture endpoints.
#[cfg(any(test, feature = "protocol-fixtures"))]
pub(crate) struct FixtureEndpointSpec {
    pub code: &'static str,
    pub field: &'static str,
    pub missing_port_message: &'static str,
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

    #[cfg(any(test, feature = "protocol-fixtures"))]
    pub(crate) fn new_fixture(
        token: ResolvedSecret,
        timeout_ms: u64,
        endpoint: &str,
        spec: &HttpClientSpec,
        fixture: &FixtureEndpointSpec,
    ) -> PortResult<Self> {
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
