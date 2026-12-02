mod a;
mod b;

fn telemetry_payload(
    run: &serde_json::Value,
    sequence: u64,
    index: u32,
) -> crate::support::TestResult<serde_json::Value> {
    Ok(serde_json::json!({
        "binding": {
            "run_id": crate::support::client::field(run, "id")?,
            "source_revision": crate::support::client::field(run, "source_revision")?,
            "attempt_id": crate::support::client::field(run, "attempt_id")?,
            "execution": crate::support::client::field(run, "execution")?,
            "node_id": "job",
        },
        "sequence": sequence,
        "step": {
            "step_index": index,
            "started_at_ms": 1000,
            "completed_at_ms": 1010,
            "duration_ms": 9,
            "exit_code": 0,
            "cpu_time_us": 1234,
            "peak_memory_bytes": 8192,
        },
    }))
}

fn telemetry_path(run: &serde_json::Value) -> crate::support::TestResult<String> {
    let id = crate::support::client::str_field(run, "id")?;
    Ok(format!("/api/runs/{id}/telemetry"))
}

fn post_worker(
    engine: &mut kiln_web_service::engine::Engine,
    target: &str,
    body: serde_json::Value,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    crate::support::client::call(
        engine,
        "POST",
        target,
        body,
        kiln_web_service::engine::Role::Worker,
    )
}

fn set_pointer(
    target: &mut serde_json::Value,
    pointer: &str,
    replacement: serde_json::Value,
) -> crate::support::TestResult {
    let slot = target
        .pointer_mut(pointer)
        .ok_or_else(|| format!("telemetry field {pointer} missing"))?;
    *slot = replacement;
    Ok(())
}
