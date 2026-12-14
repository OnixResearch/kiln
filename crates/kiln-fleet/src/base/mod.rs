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
