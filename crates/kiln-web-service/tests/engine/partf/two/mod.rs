use base64::Engine as _;

mod a;
mod b;
mod c;

struct ReportInput<'a> {
    name: &'a str,
    kind: &'a str,
    bytes: &'a [u8],
}

fn report_body(
    run: &serde_json::Value,
    input: ReportInput<'_>,
) -> crate::support::TestResult<serde_json::Value> {
    Ok(serde_json::json!({
        "run_id": ptr_or_null(run, "/id"),
        "source_revision": ptr_or_null(run, "/source_revision"),
        "attempt_id": ptr_or_null(run, "/attempt_id"),
        "execution": ptr_or_null(run, "/execution"),
        "node_id": "job",
        "kind": input.kind,
        "name": input.name,
        "body_base64": base64::engine::general_purpose::STANDARD.encode(input.bytes),
        "blake3": blake3::hash(input.bytes).to_hex().as_str(),
    }))
}

fn report_path(run: &serde_json::Value) -> crate::support::TestResult<String> {
    let id = ptr_or_null(run, "/id")
        .as_str()
        .ok_or_else(|| "run id missing".to_owned())?;
    Ok(format!("/api/runs/{id}/reports"))
}

fn post_report(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    crate::support::client::call(
        engine,
        "POST",
        path,
        body,
        kiln_web_service::engine::Role::Worker,
    )
}

fn get_viewer(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    crate::support::client::get(engine, path, kiln_web_service::engine::Role::Viewer)
}

fn finish(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult {
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    crate::support::env::poll(engine)
}

fn ptr_or_null<'a>(value: &'a serde_json::Value, pointer: &str) -> &'a serde_json::Value {
    match value.pointer(pointer) {
        Some(found) => found,
        None => &serde_json::Value::Null,
    }
}
