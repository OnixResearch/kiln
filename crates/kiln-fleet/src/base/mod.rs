pub(crate) mod atomic_file;
pub(crate) mod auth;
pub(crate) mod ledger;
pub(crate) mod proc;
pub(crate) mod settings;
pub(crate) mod wire;

/// Lock a mutex-guarded state, project its serializable view, and encode as JSON snapshot bytes.
pub(crate) fn snapshot_locked_json<S, T: serde::Serialize>(
    state: &std::sync::Mutex<S>,
    lock_label: &str,
    snapshot_label: &str,
    project: impl FnOnce(&S) -> &T,
) -> Result<Vec<u8>, String> {
    let guard = state
        .lock()
        .map_err(|_| format!("{lock_label} lock is poisoned"))?;
    serde_json::to_vec(project(&guard))
        .map_err(|err| format!("cannot encode {snapshot_label} snapshot: {err}"))
}

/// Decode a JSON snapshot payload and verify its expected schema version tag.
pub(crate) fn decode_versioned_snapshot<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    label: &str,
    expected_schema: &str,
    actual_schema: impl FnOnce(&T) -> &str,
) -> Result<T, String> {
    let parsed: T = serde_json::from_slice(bytes)
        .map_err(|err| format!("{label} snapshot is malformed: {err}"))?;
    if actual_schema(&parsed) != expected_schema {
        return Err(format!("{label} snapshot schema must be {expected_schema}"));
    }
    Ok(parsed)
}

/// Validate a non-empty UTF-8 root directory path free of control characters and `..` traversal.
pub(crate) fn validate_clean_root_path(
    path: &std::path::Path,
    code_prefix: &str,
    label: &str,
    traversal_suffix: &str,
) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(format!("{code_prefix}: {label} must not be empty"));
    }
    let text = path
        .to_str()
        .ok_or_else(|| format!("{code_prefix}: {label} must be valid UTF-8"))?;
    if text.chars().any(char::is_control) {
        return Err(format!(
            "{code_prefix}: {label} must not contain control characters"
        ));
    }
    for component in path.components() {
        if matches!(component, std::path::Component::ParentDir) {
            return Err(format!("{code_prefix}: {label} {traversal_suffix}"));
        }
    }
    Ok(())
}

/// Check that a CLI argument/token is bounded, non-empty, does not start with `-`, and has no ASCII control or whitespace bytes.
#[must_use]
pub(crate) fn is_safe_cli_token(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && !value.starts_with('-')
        && !value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
}

/// Validate a CLI token against [`is_safe_cli_token`], returning `error()` on rejection.
pub(crate) fn require_safe_cli_token(
    value: &str,
    max_bytes: usize,
    error: impl FnOnce() -> String,
) -> Result<(), String> {
    if is_safe_cli_token(value, max_bytes) {
        Ok(())
    } else {
        Err(error())
    }
}

#[cfg(test)]
pub(crate) fn test_json_at(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
    value
        .pointer(pointer)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

#[cfg(test)]
pub(crate) fn test_wait_for(
    what: &str,
    attempts: usize,
    interval: std::time::Duration,
    mut condition: impl FnMut() -> bool,
) -> Result<(), String> {
    for _ in 0..attempts {
        if condition() {
            return Ok(());
        }
        std::thread::sleep(interval);
    }
    Err(format!("timed out waiting for {what}"))
}

/// Default bounded HTTP limits for the async `kiln-fleet` listener.
pub(crate) fn default_async_limits() -> kiln_http_shell::async_server::AsyncHttpLimits {
    kiln_http_shell::async_server::AsyncHttpLimits {
        max_header_bytes: kiln_http_shell::DEFAULT_MAX_HEADER_BYTES,
        max_headers: kiln_http_shell::DEFAULT_MAX_HEADERS,
        max_body_bytes: kiln_http_shell::DEFAULT_MAX_BODY_BYTES,
        max_connections: kiln_http_shell::async_server::MAX_CONCURRENT_CONNECTIONS,
        header_read_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::HEADER_READ_TIMEOUT_MS,
        ),
        idle_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::IDLE_KEEPALIVE_TIMEOUT_MS,
        ),
        request_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_REQUEST_TIMEOUT_MS,
        ),
        graceful_shutdown_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT_MS,
        ),
    }
}

/// Check whether `path` exists as a non-symlink directory.
#[must_use]
pub(crate) fn is_non_symlink_dir(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}

/// Deserialize a JSON document and validate it with `validate`.
pub(crate) fn parse_validated_json<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    decode_err: impl FnOnce(serde_json::Error) -> String,
    validate: impl FnOnce(&T) -> Result<(), String>,
) -> Result<T, String> {
    let config: T = serde_json::from_slice(bytes).map_err(decode_err)?;
    validate(&config)?;
    Ok(config)
}

#[cfg(test)]
pub(crate) fn test_content_id(ch: char) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64)).map_err(|err| err.message)
}
