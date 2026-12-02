//! Pure input validators for Cairn change identifiers, artifacts, requests, and domains.

/// Validate a Cairn `change_id`: `[a-z0-9][a-z0-9-]{0,95}`, no `/`, no `..`, no control chars.
///
/// # Errors
/// Returns a diagnostic when `raw` violates naming or length bounds.
pub fn validate_change_id(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > super::model::MAX_CAIRN_CHANGE_ID_BYTES {
        return Err(format!(
            "change_id must be 1..={} bytes",
            super::model::MAX_CAIRN_CHANGE_ID_BYTES
        ));
    }
    if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
        return Err("change_id must not contain path separators or `..`".to_owned());
    }
    let is_first_valid = raw
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    let is_rest_valid = raw
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !is_first_valid || !is_rest_valid {
        return Err("change_id must match `[a-z0-9][a-z0-9-]{0,95}`".to_owned());
    }
    Ok(raw.to_owned())
}

/// Validate markdown artifact body content (bounded to 256 KiB and free of NUL).
///
/// # Errors
/// Returns a diagnostic when `content` exceeds [`super::MAX_CAIRN_ARTIFACT_BYTES`] or contains NUL.
pub fn validate_artifact_content(content: &str) -> Result<(), String> {
    if content.len() > super::model::MAX_CAIRN_ARTIFACT_BYTES {
        return Err(format!(
            "artifact content exceeds {} bytes",
            super::model::MAX_CAIRN_ARTIFACT_BYTES
        ));
    }
    if content.contains('\0') {
        return Err("artifact content must not contain NUL bytes".to_owned());
    }
    Ok(())
}

/// Validate change request text for scaffolding.
///
/// # Errors
/// Returns a diagnostic when `request` is empty, oversized, or contains NUL/control bytes.
pub fn validate_change_request(request: &str) -> Result<String, String> {
    let trimmed = request.trim();
    if trimmed.is_empty() || trimmed.len() > super::model::MAX_CAIRN_REQUEST_BYTES {
        return Err(format!(
            "request must be non-empty and at most {} bytes",
            super::model::MAX_CAIRN_REQUEST_BYTES
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err("request must not contain control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Validate an optional domain label for `cairn scaffold change`.
///
/// # Errors
/// Returns a diagnostic when `domain` is empty, oversized, or unsafe.
pub fn validate_domain(domain: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = domain else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > super::model::MAX_CAIRN_DOMAIN_BYTES {
        return Err(format!(
            "domain must be 1..={} bytes",
            super::model::MAX_CAIRN_DOMAIN_BYTES
        ));
    }
    if !trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        || trimmed.contains("..")
    {
        return Err("domain must contain only `[A-Za-z0-9._-]` without `..`".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}
