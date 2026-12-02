pub fn run_id(run: &serde_json::Value) -> crate::support::TestResult<&str> {
    crate::support::client::str_field(run, "id")
}

pub fn ptr<'a>(
    value: &'a serde_json::Value,
    pointer: &str,
) -> crate::support::TestResult<&'a serde_json::Value> {
    value
        .pointer(pointer)
        .ok_or_else(|| format!("fixture pointer {pointer} missing"))
}

pub fn ptr_str<'a>(
    value: &'a serde_json::Value,
    pointer: &str,
) -> crate::support::TestResult<&'a str> {
    ptr(value, pointer)?
        .as_str()
        .ok_or_else(|| format!("fixture pointer {pointer} is not a string"))
}

pub fn finish(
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

pub fn rerun(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    key: &str,
    mode: &str,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    crate::support::client::call(
        engine,
        "POST",
        &format!("/api/runs/{}/rerun", run_id(run)?),
        serde_json::json!({"request_id": key, "mode": mode}),
        kiln_web_service::engine::Role::Operator,
    )
}

pub fn configure_dag(
    profile: &mut kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult {
    let project = profile
        .projects
        .first_mut()
        .ok_or_else(|| "fixture project missing".to_owned())?;
    let original = project
        .workflow
        .nodes
        .first()
        .ok_or_else(|| "fixture node missing".to_owned())?
        .clone();
    project.workflow.nodes = ["build", "publish", "test"]
        .iter()
        .map(|name| {
            let mut node = original.clone();
            node.id = (*name).into();
            node
        })
        .collect();
    project.workflow.edges = serde_json::from_value(serde_json::json!([
        {"source": "build", "target": "test"},
        {"source": "test", "target": "publish"}
    ]))
    .map_err(crate::support::err)?;
    Ok(())
}

pub(crate) fn set_retry_failed(
    profile: &mut kiln_web_service::profile::ServiceProfile,
    count: usize,
) -> crate::support::TestResult {
    profile
        .projects
        .first_mut()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .retry_failed = count;
    Ok(())
}

pub fn list_runs(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<Vec<serde_json::Value>> {
    let response = crate::support::client::get(
        engine,
        "/api/runs",
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200);
    let body = crate::support::client::value(&response)?;
    Ok(ptr(&body, "/runs")?
        .as_array()
        .ok_or_else(|| "runs array missing".to_owned())?
        .clone())
}

pub fn open_state_json(
    profile: &kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<(rusqlite::Connection, serde_json::Value)> {
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let bytes: Vec<u8> = connection
        .query_row("SELECT state FROM service_state WHERE id=1", [], |row| {
            row.get(0)
        })
        .map_err(crate::support::err)?;
    let state: serde_json::Value = serde_json::from_slice(&bytes).map_err(crate::support::err)?;
    Ok((connection, state))
}

pub fn write_state_json(
    connection: &rusqlite::Connection,
    state: &serde_json::Value,
) -> crate::support::TestResult {
    let encoded = serde_json::to_vec(state).map_err(crate::support::err)?;
    connection
        .execute("UPDATE service_state SET state=?1 WHERE id=1", [encoded])
        .map_err(crate::support::err)?;
    Ok(())
}
