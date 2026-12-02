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

pub mod http;
pub mod intake;
pub mod mirror;
pub mod policy;
pub mod secret;

use kiln_core::types::Diagnostic;
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};

/// Default Linear GraphQL API endpoint.
pub const DEFAULT_LINEAR_ENDPOINT: &str = "https://api.linear.app/graphql";
/// Maximum endpoint URL byte length (`2 KiB`).
pub const MAX_ENDPOINT_BYTES: usize = 2_048;
/// Maximum Linear team key byte length (e.g., `ENG`, `ONIX`).
pub const MAX_TEAM_KEY_BYTES: usize = 16;
/// Maximum Linear identifier byte length (e.g., `ENG-123456`).
pub const MAX_IDENTIFIER_BYTES: usize = 32;

pub(crate) fn domain(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(code, field, message))
}

pub(crate) fn infrastructure(code: &str, message: &str) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

pub(crate) fn unknown(code: &str, message: &str) -> PortFailure {
    PortFailure::Unknown(InfrastructureFailure {
        code: code.to_owned(),
        message: message.to_owned(),
    })
}

pub(crate) fn timed_out(code: &str, message: &str) -> PortFailure {
    PortFailure::TimedOut(InfrastructureFailure {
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
pub fn validate_endpoint_url(endpoint: &str) -> PortResult<bool> {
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

/// Parse strict RFC 3339 / ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS(.f+)?Z`) into Unix milliseconds.
#[must_use]
pub fn parse_iso8601_millis(value: &str) -> Option<u64> {
    let stripped = value.strip_suffix('Z')?;
    let (main, frac) = match stripped.split_once('.') {
        Some((main, frac)) => (main, Some(frac)),
        None => (stripped, None),
    };
    let bytes = main.as_bytes();
    if bytes.len() != 19
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let parse_two = |start: usize| -> Option<i64> {
        let slice = bytes.get(start..start + 2)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        core::str::from_utf8(slice).ok()?.parse::<i64>().ok()
    };
    let year = {
        let slice = bytes.get(0..4)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        core::str::from_utf8(slice).ok()?.parse::<i64>().ok()?
    };
    let month = parse_two(5)?;
    let day = parse_two(8)?;
    let hour = parse_two(11)?;
    let minute = parse_two(14)?;
    let second = parse_two(17)?;
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let max_day = days_in_month(year, month)?;
    if day > max_day {
        return None;
    }
    let subsec_ms: u64 = match frac {
        None => 0,
        Some(digits) => {
            if digits.is_empty()
                || digits.len() > 9
                || !digits.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            let b = digits.as_bytes();
            let d0 = u64::from(b.first().copied().unwrap_or(b'0') - b'0');
            let d1 = u64::from(b.get(1).copied().unwrap_or(b'0') - b'0');
            let d2 = u64::from(b.get(2).copied().unwrap_or(b'0') - b'0');
            d0 * 100 + d1 * 10 + d2
        }
    };
    // Howard Hinnant's days-from-civil algorithm, valid for 1970..=9999.
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    let base_ms = u64::try_from(seconds).ok()?.checked_mul(1_000)?;
    base_ms.checked_add(subsec_ms)
}

fn days_in_month(year: i64, month: i64) -> Option<i64> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            Some(if leap { 29 } else { 28 })
        }
        _ => None,
    }
}

/// Format Unix milliseconds as strict RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_rfc3339_utc(ms: u64) -> PortResult<String> {
    let seconds = i64::try_from(ms / 1_000).map_err(|_| {
        domain(
            "linear_timestamp",
            "timestamp",
            "timestamp exceeds supported range",
        )
    })?;
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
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
            "linear_timestamp",
            "timestamp",
            "timestamp is outside supported 1970..=9999 range",
        ));
    }
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_and_team_validation_accepts_valid_and_rejects_malformed() {
        assert!(valid_team_key("ENG"));
        assert!(valid_team_key("A1"));
        assert!(!valid_team_key(""));
        assert!(!valid_team_key("eng"));
        assert!(!valid_team_key("1ENG"));
        assert!(!valid_team_key("ENG-1"));

        assert!(valid_linear_identifier("ENG-123"));
        assert!(valid_linear_identifier("ONIX2-1"));
        assert_eq!(identifier_team_key("ENG-42"), Some("ENG"));
        assert!(!valid_linear_identifier("ENG-0"));
        assert!(!valid_linear_identifier("eng-1"));
        assert!(!valid_linear_identifier("ENG"));
        assert!(!valid_linear_identifier("ENG-123-4"));
        assert!(!valid_linear_identifier("ENG-12a"));
    }

    #[test]
    fn endpoint_validation_allows_https_and_loopback_only() {
        assert_eq!(validate_endpoint_url(DEFAULT_LINEAR_ENDPOINT), Ok(true));
        assert_eq!(
            validate_endpoint_url("http://127.0.0.1:18080/graphql"),
            Ok(false)
        );
        assert_eq!(validate_endpoint_url("http://[::1]:8080"), Ok(false));
        assert!(validate_endpoint_url("http://api.linear.app/graphql").is_err());
        assert!(validate_endpoint_url("http://127.0.0.1:0/graphql").is_err());
        assert!(validate_endpoint_url("https://").is_err());
        assert!(validate_endpoint_url("https://api.linear.app/bad path").is_err());
        assert!(validate_endpoint_url("").is_err());
    }

    #[test]
    fn iso8601_millis_and_rfc3339_roundtrip_and_reject_invalid() {
        let ms = parse_iso8601_millis("2026-12-02T14:30:05.123Z")
            .unwrap_or_else(|| unreachable!("valid ISO-8601 timestamp"));
        assert_eq!(ms % 1_000, 123);
        assert_eq!(
            format_rfc3339_utc(ms).unwrap_or_else(|_| unreachable!()),
            "2026-12-02T14:30:05Z"
        );
        let no_frac = parse_iso8601_millis("2026-12-02T14:30:05Z")
            .unwrap_or_else(|| unreachable!("valid ISO-8601 timestamp"));
        assert_eq!(ms - no_frac, 123);
        assert!(parse_iso8601_millis("2026-02-29T00:00:00Z").is_none());
        assert!(parse_iso8601_millis("2024-02-29T00:00:00Z").is_some());
        assert!(parse_iso8601_millis("not-a-timestamp").is_none());
    }
}
