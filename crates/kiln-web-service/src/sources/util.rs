//! Shared parsing, response formatting, snippet search, and timestamp helpers.

pub(super) struct Request<'a> {
    pub(super) method: &'a str,
    pub(super) target: &'a str,
    pub(super) body: &'a [u8],
    pub(super) role: crate::engine::Role,
}

pub(super) fn public_unavailable() -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status: 404,
        content_type: "application/json",
        body: br#"{"error":"unavailable"}"#.to_vec(),
        download_name: None,
        headers: Vec::new(),
    }
}

pub(super) fn parse_query_map(
    target: &str,
) -> Result<(&str, std::collections::BTreeMap<String, String>), ()> {
    let (path, parameters) = crate::engine::api::query(target)?;
    let mut values = std::collections::BTreeMap::new();
    for (key, value) in parameters {
        if values.len() >= super::MAX_QUERY_PARAMS {
            return Err(());
        }
        match crate::engine::api::decoded(value) {
            Ok(decoded_value)
                if decoded_value.len() <= super::MAX_QUERY_BYTES
                    && !decoded_value.chars().any(char::is_control) =>
            {
                values.insert(key.to_owned(), decoded_value);
            }
            _ => return Err(()),
        }
    }
    Ok((path, values))
}

pub(super) fn parse_highlight(
    values: &std::collections::BTreeMap<String, String>,
) -> Result<bool, ()> {
    match values.get("highlight").map(String::as_str) {
        None => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(()),
    }
}

pub(super) fn parse_bounded_usize(
    raw: Option<&str>,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, ()> {
    match raw {
        None => Ok(default),
        Some(value) => match value.parse::<usize>() {
            Ok(parsed) if (min..=max).contains(&parsed) => Ok(parsed),
            Ok(_) | Err(_) => Err(()),
        },
    }
}

pub(super) fn is_revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn components(path: &str) -> Result<Vec<&str>, ()> {
    if path.len() > super::MAX_PATH_BYTES || path.chars().any(char::is_control) {
        return Err(());
    }
    if path.is_empty() {
        return Ok(Vec::new());
    }
    let estimated = path
        .bytes()
        .filter(|byte| *byte == b'/')
        .count()
        .saturating_add(1);
    let mut result = Vec::with_capacity(estimated);
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return Err(());
        }
        result.push(part);
    }
    Ok(result)
}

pub(super) fn brief(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

/// Encode a read, adding a requested `highlight` object after the bounded
/// read so the other fields are never altered. A highlight that would push
/// the response past its byte bound becomes an explicit `too_large` skip.
pub(super) fn respond(
    mut response: serde_json::Value,
    highlight: Option<kiln_highlight::Highlight>,
) -> Result<crate::engine::ApiResponse, String> {
    let Some(highlight) = highlight else {
        return crate::engine::api::json_response(200, response);
    };
    let language = highlight.language();
    let encoded = serde_json::to_value(highlight).map_err(|err| err.to_string())?;
    if let Some(object) = response.as_object_mut() {
        object.insert("highlight".into(), encoded);
    }
    let answer = crate::engine::api::json_response(200, &response)?;
    if answer.body.len() <= super::MAX_RESPONSE_BYTES {
        return Ok(answer);
    }
    let skipped = kiln_highlight::Highlight::skipped(language, kiln_highlight::Reason::TooLarge);
    let encoded = serde_json::to_value(skipped).map_err(|err| err.to_string())?;
    if let Some(object) = response.as_object_mut() {
        object.insert("highlight".into(), encoded);
    }
    crate::engine::api::json_response(200, response)
}

pub(super) fn raw_download_response(
    display_path: &str,
    bytes: Vec<u8>,
) -> crate::engine::ApiResponse {
    let basename = display_path
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .unwrap_or("source.bin");
    let safe_name: String = basename
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect();
    crate::engine::ApiResponse {
        status: 200,
        content_type: "application/octet-stream",
        body: bytes,
        download_name: Some(safe_name),
        headers: vec![("X-Content-Type-Options", "nosniff".into())],
    }
}

pub(super) fn search_snippets(bytes: &[u8], needle_lower: &str) -> Vec<serde_json::Value> {
    if bytes.contains(&0) {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Vec::new();
    };
    let mut snippets = Vec::with_capacity(super::MAX_SNIPPETS_PER_FILE);
    for (idx, line) in text.lines().enumerate() {
        if line.to_lowercase().contains(needle_lower) {
            let trimmed: String = line.chars().take(super::MAX_SNIPPET_CHARS).collect();
            snippets.push(serde_json::json!({
                "line": idx + 1,
                "text": trimmed,
            }));
            if snippets.len() >= super::MAX_SNIPPETS_PER_FILE {
                break;
            }
        }
    }
    snippets
}

/// Parse one UTC RFC 3339 timestamp into milliseconds since the Unix epoch.
///
/// Fractional seconds and a `Z` designator are accepted; offsets, non-UTC
/// designs and malformed values yield `None` rather than a guessed instant.
pub(super) fn parse_rfc3339_ms(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 || bytes.get(10) != Some(&b'T') {
        return None;
    }
    let number = |start: usize, end: usize| -> Option<i64> {
        let text = value.get(start..end)?;
        if !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        text.parse::<i64>().ok()
    };
    let year = number(0, 4)?;
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    if !has_valid_rfc3339_suffix(value.get(19..)?) {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    Some(
        days.saturating_mul(86_400)
            .saturating_add(hour * 3_600)
            .saturating_add(minute * 60)
            .saturating_add(second)
            .saturating_mul(1_000),
    )
}

fn has_valid_rfc3339_suffix(suffix: &str) -> bool {
    if let Some(rest) = suffix.strip_prefix('.') {
        let digits = rest
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(rest.len());
        return digits > 0 && rest.get(digits..) == Some("Z");
    }
    suffix == "Z"
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}
