pub(crate) const DEFAULT_PROJECT_ID: &str = "local-repo";
const MAX_PROJECT_ID_BYTES: usize = 100;
const MAX_LABEL_BYTES: usize = 256;
const MAX_REFERENCE_BYTES: usize = 1024;

/// Reject empty, non-UTF-8, or control-character paths before any filesystem effect.
pub(crate) fn validate_path_text(path: &std::path::Path, flag: &str) -> Result<String, String> {
    let text = path
        .to_str()
        .ok_or_else(|| format!("{flag} path must be valid UTF-8"))?;
    if text.is_empty() {
        return Err(format!("{flag} path cannot be empty"));
    }
    if text.chars().any(char::is_control) {
        return Err(format!("{flag} path must not contain control characters"));
    }
    Ok(text.to_owned())
}

/// Validate a Kiln project identifier (`[A-Za-z0-9_.-]+`, 1..=100 bytes, not `.` or `..`).
pub(crate) fn validate_project_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_PROJECT_ID_BYTES {
        return Err(format!(
            "invalid --project identifier: must be 1..={MAX_PROJECT_ID_BYTES} ASCII characters"
        ));
    }
    if matches!(id, "." | "..") {
        return Err("invalid --project identifier: '.' and '..' are not allowed".to_owned());
    }
    if !id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(
            "invalid --project identifier: only ASCII alphanumeric, '-', '_', and '.' are allowed"
                .to_owned(),
        );
    }
    Ok(())
}

/// Derive a safe project identifier from a repository directory name.
pub(crate) fn derive_project_id(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches(|ch| ch == '-' || ch == '.');
    if trimmed.is_empty() {
        return DEFAULT_PROJECT_ID.to_owned();
    }
    let clipped: String = trimmed.chars().take(MAX_PROJECT_ID_BYTES).collect();
    if matches!(clipped.as_str(), "." | "..") || clipped.is_empty() {
        DEFAULT_PROJECT_ID.to_owned()
    } else {
        clipped
    }
}

/// Validate a clean label (1..=256 chars, no control characters).
pub(crate) fn validate_label(label: &str) -> Result<(), String> {
    if label.is_empty() || label.len() > MAX_LABEL_BYTES || label.chars().any(char::is_control) {
        return Err("project label must be 1..=256 characters without control bytes".to_owned());
    }
    Ok(())
}

/// Validate a clean Git reference string compatible with `ServiceProfile`.
pub(crate) fn validate_reference(reference: &str) -> Result<(), String> {
    if reference.is_empty()
        || reference.len() > MAX_REFERENCE_BYTES
        || reference.starts_with('-')
        || reference
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err("repository reference is invalid".to_owned());
    }
    Ok(())
}

pub(crate) fn is_clean_absolute(path: &std::path::Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| {
            matches!(
                part,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
}
