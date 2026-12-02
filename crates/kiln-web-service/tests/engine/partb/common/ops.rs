pub fn new_backend() -> std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>> {
    std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()))
}

pub fn get_run(
    engine: &mut kiln_web_service::engine::Engine,
    id: &str,
) -> crate::support::TestResult<serde_json::Value> {
    let response = crate::support::client::get(
        engine,
        &format!("/api/runs/{id}"),
        kiln_web_service::engine::Role::Operator,
    )?;
    crate::support::client::value(&response)
}

pub fn get_automation(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<serde_json::Value> {
    let response = crate::support::client::get(
        engine,
        "/api/automation",
        kiln_web_service::engine::Role::Operator,
    )?;
    crate::support::client::value(&response)
}

pub fn trigger_push(
    engine: &mut kiln_web_service::engine::Engine,
    delivery: &str,
    revision: &str,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    let body = super::helpers::push(revision)?;
    let headers = super::helpers::signed(delivery, "push", &body)?;
    engine
        .automation_trigger("github", &headers, &body)
        .map_err(crate::support::err)
}

pub fn trigger_fork_pr(
    engine: &mut kiln_web_service::engine::Engine,
    delivery: &str,
    revision: &str,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    let body = super::helpers::fork_pull_request(revision)?;
    let headers = super::helpers::signed(delivery, "pull_request", &body)?;
    engine
        .automation_trigger("github", &headers, &body)
        .map_err(crate::support::err)
}

pub fn find_scheduled_run(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<String> {
    let status = get_automation(engine)?;
    let sources = status
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "sources missing".to_owned())?;
    let scheduled = sources
        .iter()
        .find(|source| super::helpers::at(source, "/kind") == "schedule")
        .ok_or_else(|| "scheduled source missing".to_owned())?;
    super::helpers::at(scheduled, "/run_id")
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "scheduled run missing".to_owned())
}
