//! Versioned Linear GraphQL issue intake and opt-in live claim mirror adapter.
//!
//! Keeps a strict pure-functional core / thin imperative shell split:
//! - [`policy`]: typed Linear intake policy, priority mapping (`0..=4` -> Kiln `u8`),
//!   and offline policy preflight (`check_linear_policy`).
//! - [`intake`]: bounded validation of Linear GraphQL issue payloads, deterministic
//!   BLAKE3 source version digests, idempotent projection to `ImplementationWork`
//!   with `ExternalRef("linear", "issue", identifier)`, multi-page aggregation, and
//!   offline snapshot admission.
//! - [`mirror`]: opt-in live claim mirror (`LinearMirrorConfig`, pure mutation
//!   planning and state resolution, and failure-isolated GraphQL execution) keeping
//!   Kiln SQLite as the sole atomic claim authority.
//! - [`secret`]: redacted, zeroized API key loading backed by `kiln-forge-shell`.
//! - [`http`]: thin `ureq` GraphQL transport shell with configurable endpoints,
//!   bounded timeouts, and bounded response sizes.

mod credential;
pub mod http;
pub mod intake;
mod relay;
mod rules;
mod time;

pub use time::{format_rfc3339_utc, parse_iso8601_millis};

/// Opt-in live claim mirror public facade.
pub mod mirror {
    pub use crate::relay::{
        DEFAULT_MIRROR_TIMEOUT_MS, LinearClaimMirror, LinearClaimMirrorEvent, LinearIssueLookup,
        LinearMirrorConfig, LinearMirrorOutcome, LinearMirrorPlan, LinearMirrorTransport,
        LinearWorkflowState, MAX_MIRROR_COMMENT_BYTES, MAX_MIRROR_DETAIL_BYTES,
        MAX_MIRROR_STATE_BYTES, MAX_MIRROR_TIMEOUT_MS, build_comment_create_request,
        build_issue_lookup_request, build_issue_update_request, extract_linear_issue_identifier,
        mirror_claim_via_port, parse_comment_create_response, parse_issue_lookup_response,
        parse_issue_update_response, plan_claim_mirror, resolve_workflow_state_id,
    };
}

/// Typed Linear intake policy and preflight public facade.
pub mod policy {
    pub use crate::rules::{
        ADMISSIBLE_STATE_TYPES, CLOSED_STATE_TYPES, LinearIntakePolicy, LinearPolicyCheck,
        LinearPriorityMap, MAX_FILTER_ENTRIES, MAX_FILTER_VALUE_BYTES, MAX_TEAM_ID_BYTES,
        check_linear_policy, validate_linear_policy,
    };
}

/// Zeroized, redacted Linear API key public facade.
pub mod secret {
    pub use crate::credential::ResolvedSecret;
}

/// Default Linear GraphQL API endpoint.
pub const DEFAULT_LINEAR_ENDPOINT: &str = "https://api.linear.app/graphql";
/// Maximum endpoint URL byte length (`2 KiB`).
pub const MAX_ENDPOINT_BYTES: usize = 2_048;
/// Maximum Linear team key byte length (e.g., `ENG`, `ONIX`).
pub const MAX_TEAM_KEY_BYTES: usize = 16;
/// Maximum Linear identifier byte length (e.g., `ENG-123456`).
pub const MAX_IDENTIFIER_BYTES: usize = 32;

pub(crate) mod defaults {
    pub(crate) const fn false_value() -> bool {
        false
    }

    pub(crate) const fn none<T>() -> Option<T> {
        None
    }

    pub(crate) const fn empty_vec<T>() -> Vec<T> {
        Vec::new()
    }

    pub(crate) fn empty_set<T: Ord>() -> std::collections::BTreeSet<T> {
        std::collections::BTreeSet::new()
    }

    pub(crate) fn empty_work_ledger()
    -> kiln_provider_api::PortResult<kiln_core::implementation::WorkLedger> {
        serde_json::from_str(
            r#"{"current":{},"superseded":[],"plan_review":null,"plan_threads":{}}"#,
        )
        .map_err(|_| {
            crate::domain(
                "linear_ledger_init",
                "ledger",
                "failed to initialize empty WorkLedger",
            )
        })
    }
}

pub(crate) fn domain(code: &str, field: &str, message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Domain(kiln_core::types::Diagnostic::new(code, field, message))
}

pub(crate) fn infrastructure(code: &str, message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

pub(crate) fn unknown(code: &str, message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Unknown(kiln_provider_api::InfrastructureFailure {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

pub(crate) fn timed_out(code: &str, message: &str) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::TimedOut(kiln_provider_api::InfrastructureFailure {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

/// Validate a Linear team key (`[A-Z][A-Z0-9]{0,15}`).
#[must_use]
pub fn valid_team_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_TEAM_KEY_BYTES
        && value.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// Validate a Linear issue identifier (`<TEAM_KEY>-<POSITIVE_INT>`, e.g. `ENG-123`).
#[must_use]
pub fn valid_linear_identifier(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_IDENTIFIER_BYTES {
        return false;
    }
    let Some((team, number)) = value.split_once('-') else {
        return false;
    };
    valid_team_key(team)
        && !number.is_empty()
        && number.len() <= 12
        && number
            .as_bytes()
            .first()
            .is_some_and(|byte| (b'1'..=b'9').contains(byte))
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

/// Extract the uppercase team prefix from a validated Linear identifier (e.g., `"ENG-123"` -> `"ENG"`).
#[must_use]
pub fn identifier_team_key(identifier: &str) -> Option<&str> {
    if !valid_linear_identifier(identifier) {
        return None;
    }
    identifier.split_once('-').map(|(team, _)| team)
}

/// Validate a Linear GraphQL endpoint URL.
///
/// Accepts `https://<host>...` for production endpoints and loopback
/// `http://127.0.0.1:<port>...` / `http://[::1]:<port>...` for local test mocks.
/// Rejects non-loopback plain HTTP, control characters, whitespace, and oversized URLs.
pub fn validate_endpoint_url(endpoint: &str) -> kiln_provider_api::PortResult<bool> {
    if endpoint.is_empty()
        || endpoint.len() > MAX_ENDPOINT_BYTES
        || !endpoint.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
    {
        return Err(domain(
            "linear_endpoint",
            "endpoint",
            "Linear endpoint URL is empty, oversized, or contains invalid characters",
        ));
    }
    if let Some(rest) = endpoint.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() || host.starts_with(':') {
            return Err(domain(
                "linear_endpoint",
                "endpoint",
                "Linear HTTPS endpoint must declare a valid host",
            ));
        }
        return Ok(true);
    }
    if let Some(rest) = endpoint.strip_prefix("http://") {
        let authority = rest.split('/').next().unwrap_or("");
        let (host, port) = authority.rsplit_once(':').ok_or_else(|| {
            domain(
                "linear_endpoint",
                "endpoint",
                "Linear HTTP endpoint must be a loopback origin with an explicit port",
            )
        })?;
        if !matches!(host, "127.0.0.1" | "[::1]")
            || port.parse::<u16>().ok().is_none_or(|port| port == 0)
        {
            return Err(domain(
                "linear_endpoint",
                "endpoint",
                "non-HTTPS Linear endpoint is restricted to loopback origins",
            ));
        }
        return Ok(false);
    }
    Err(domain(
        "linear_endpoint",
        "endpoint",
        "Linear endpoint must use https:// (or loopback http:// for mocks)",
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn identifier_and_team_validation_accepts_valid_and_rejects_malformed() {
        assert!(super::valid_team_key("ENG"));
        assert!(super::valid_team_key("A1"));
        assert!(!super::valid_team_key(""));
        assert!(!super::valid_team_key("eng"));
        assert!(!super::valid_team_key("1ENG"));
        assert!(!super::valid_team_key("ENG-1"));

        assert!(super::valid_linear_identifier("ENG-123"));
        assert!(super::valid_linear_identifier("ONIX2-1"));
        assert_eq!(super::identifier_team_key("ENG-42"), Some("ENG"));
        assert!(!super::valid_linear_identifier("ENG-0"));
        assert!(!super::valid_linear_identifier("eng-1"));
        assert!(!super::valid_linear_identifier("ENG"));
        assert!(!super::valid_linear_identifier("ENG-123-4"));
        assert!(!super::valid_linear_identifier("ENG-12a"));
    }

    #[test]
    fn endpoint_validation_allows_https_and_loopback_only() {
        assert_eq!(
            super::validate_endpoint_url(super::DEFAULT_LINEAR_ENDPOINT),
            Ok(true)
        );
        assert_eq!(
            super::validate_endpoint_url("http://127.0.0.1:18080/graphql"),
            Ok(false)
        );
        assert_eq!(super::validate_endpoint_url("http://[::1]:8080"), Ok(false));
        assert!(super::validate_endpoint_url("http://api.linear.app/graphql").is_err());
        assert!(super::validate_endpoint_url("http://127.0.0.1:0/graphql").is_err());
        assert!(super::validate_endpoint_url("https://").is_err());
        assert!(super::validate_endpoint_url("https://api.linear.app/bad path").is_err());
        assert!(super::validate_endpoint_url("").is_err());
    }
}
