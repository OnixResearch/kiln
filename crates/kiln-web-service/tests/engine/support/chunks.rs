use base64::Engine as _;

pub fn log_upload(
    run: &serde_json::Value,
    stream: &str,
    cursor: u64,
    bytes: &[u8],
    is_truncated: bool,
) -> crate::support::TestResult<serde_json::Value> {
    Ok(serde_json::json!({
        "attempt_id": crate::support::client::field(run, "attempt_id")?,
        "execution": crate::support::client::field(run, "execution")?,
        "source_revision": crate::support::client::field(run, "source_revision")?,
        "node_id": "job",
        "stream": stream,
        "cursor": cursor,
        "body_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        "blake3": blake3::hash(bytes).to_hex().as_str(),
        "truncated": is_truncated,
    }))
}

pub fn log_path(run: &serde_json::Value) -> crate::support::TestResult<String> {
    let id = crate::support::client::str_field(run, "id")?;
    Ok(format!("/api/runs/{id}/logs"))
}

pub(crate) fn read_capture(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    stream: &str,
    cursor: u64,
    max: usize,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    crate::support::client::get(
        engine,
        &format!("{path}?node_id=job&stream={stream}&cursor={cursor}&max_bytes={max}"),
        kiln_web_service::engine::Role::Operator,
    )
}

pub fn stored_log(
    profile: &kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<std::path::PathBuf> {
    let mut entries =
        std::fs::read_dir(profile.state_directory.join("logs")).map_err(crate::support::err)?;
    let entry = entries
        .next()
        .ok_or_else(|| "retained log missing".to_owned())?
        .map_err(crate::support::err)?;
    Ok(entry.path())
}
