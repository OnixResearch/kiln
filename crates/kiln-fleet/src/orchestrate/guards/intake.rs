//! Pure query-string parsers, operator input validators, and idempotency hashing.

/// Validate an optional operator reason: non-empty after trim, bounded, no
/// control characters.
///
/// # Errors
/// Returns a bounded diagnostic if the reason is empty or malformed.
pub fn validate_reason(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("reason must not be empty".to_owned());
    }
    if trimmed.len() > super::model::MAX_REASON_BYTES {
        return Err(format!(
            "reason exceeds {} bytes",
            super::model::MAX_REASON_BYTES
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("reason must not contain control characters".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

/// Validate an optional idempotency `request_id`: bounded ASCII graphic token.
///
/// # Errors
/// Returns a bounded diagnostic if the token is empty, oversized or contains
/// whitespace/control characters.
pub fn validate_request_id(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.is_empty() || raw.len() > super::model::MAX_REQUEST_ID_BYTES {
        return Err(format!(
            "request_id must be 1..={} bytes",
            super::model::MAX_REQUEST_ID_BYTES
        ));
    }
    if !raw.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("request_id must contain only ASCII graphic characters".to_owned());
    }
    Ok(Some(raw.to_owned()))
}

/// Deterministic BLAKE3 digest of a JSON value for request idempotency checks.
#[must_use]
pub fn payload_hash(value: &serde_json::Value) -> String {
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

/// Parse `?include=foreign,expired` on `GET /v1/claims`.
///
/// # Errors
/// Rejects empty queries, unknown parameters, empty/duplicate tokens, and
/// unknown include values.
pub fn parse_claims_query(
    query: Option<&str>,
) -> Result<super::model::ClaimsInclude, &'static str> {
    let Some(raw) = query else {
        return Ok(super::model::ClaimsInclude::default());
    };
    if raw.is_empty() {
        return Err("query must not be empty");
    }
    let Some((key, value)) = raw.split_once('=') else {
        return Err("malformed query parameter");
    };
    if key != "include" || value.contains('&') {
        return Err("only optional include=foreign,expired is accepted on claims route");
    }
    if value.is_empty() {
        return Err("include must name foreign and/or expired");
    }
    let mut parsed = super::model::ClaimsInclude::default();
    for token in value.split(',') {
        match token {
            "foreign" => {
                if parsed.foreign {
                    return Err("duplicate include token: foreign");
                }
                parsed.foreign = true;
            }
            "expired" => {
                if parsed.expired {
                    return Err("duplicate include token: expired");
                }
                parsed.expired = true;
            }
            _ => return Err("include accepts only foreign and expired"),
        }
    }
    Ok(parsed)
}

/// Parse `?lines=N` on `GET /v1/attempts/{id}/pane`.
///
/// # Errors
/// Rejects malformed queries, unknown parameters, and counts outside
/// `1..=MAX_PANE_LINES`.
pub fn parse_pane_lines_query(query: Option<&str>) -> Result<u32, &'static str> {
    let Some(raw) = query else {
        return Ok(super::model::DEFAULT_PANE_LINES);
    };
    if raw.is_empty() {
        return Err("query must not be empty");
    }
    let Some((key, value)) = raw.split_once('=') else {
        return Err("malformed query parameter");
    };
    if key != "lines" || value.contains('&') {
        return Err("only optional lines=<1..=1000> is accepted on pane route");
    }
    parse_lines_value(value)
}

fn parse_lines_value(value: &str) -> Result<u32, &'static str> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("lines must be a positive integer");
    }
    let lines = value
        .parse::<u32>()
        .map_err(|_| "lines must be within 1..=1000")?;
    if !(1..=super::model::MAX_PANE_LINES).contains(&lines) {
        return Err("lines must be within 1..=1000");
    }
    Ok(lines)
}

/// Parse the window capture query: optional `lines=N`, and optionally
/// `format=text`, or `format=ansi` together with `source=visible`, in any
/// order and each at most once.
///
/// # Errors
/// Rejects malformed, repeated or unknown parameters, counts outside
/// `1..=MAX_PANE_LINES`, and any source without `format=ansi` or the reverse.
pub fn parse_window_capture_query(
    query: Option<&str>,
) -> Result<super::model::WindowCaptureQuery, &'static str> {
    let (parsed, connection) = parse_window_capture_query_with_connection(query)?;
    if connection.is_some() {
        return Err("capture accepts only lines, format and source, each once");
    }
    Ok(parsed)
}

/// Parse the window capture query including optional `connection=<id>`.
///
/// # Errors
/// Rejects malformed, repeated or unknown parameters, invalid `connection` IDs,
/// counts outside `1..=MAX_PANE_LINES`, and any source without `format=ansi` or the reverse.
pub fn parse_window_capture_query_with_connection(
    query: Option<&str>,
) -> Result<(super::model::WindowCaptureQuery, Option<String>), &'static str> {
    let Some(raw) = query else {
        return Ok((
            super::model::WindowCaptureQuery {
                lines: super::model::DEFAULT_PANE_LINES,
                format: super::model::WindowCaptureFormat::Text,
            },
            None,
        ));
    };
    if raw.is_empty() {
        return Err("query must not be empty");
    }
    let (mut lines, mut format, mut is_visible, mut connection) = (None, None, false, None);
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err("malformed query parameter");
        };
        match key {
            "lines" if lines.is_none() => lines = Some(parse_lines_value(value)?),
            "format" if format.is_none() => {
                format = Some(match value {
                    "text" => super::model::WindowCaptureFormat::Text,
                    "ansi" => super::model::WindowCaptureFormat::Ansi,
                    _ => return Err("format must be text or ansi"),
                });
            }
            "source" if !is_visible => {
                if value != "visible" {
                    return Err("source must be visible");
                }
                is_visible = true;
            }
            "connection" if connection.is_none() => {
                let parsed = kiln_fleet_core::wire_types::HcConnectionId::parse(value)
                    .map_err(|_| "connection must be a valid hc connection identifier")?;
                connection = Some(parsed.into_inner());
            }
            _ => {
                return Err("capture accepts only lines, format, source and connection, each once");
            }
        }
    }
    let format = format.unwrap_or(super::model::WindowCaptureFormat::Text);
    if (format == super::model::WindowCaptureFormat::Ansi) != is_visible {
        return Err("format=ansi requires source=visible, and source requires format=ansi");
    }
    Ok((
        super::model::WindowCaptureQuery {
            lines: lines.unwrap_or(super::model::DEFAULT_PANE_LINES),
            format,
        },
        connection,
    ))
}
