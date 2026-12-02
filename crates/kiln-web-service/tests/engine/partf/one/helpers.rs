pub struct SlotCounts {
    pub enrolled: usize,
    pub active: usize,
    pub free: usize,
    pub queued: usize,
}

pub fn inventory(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<serde_json::Value> {
    let response = crate::support::client::get(
        engine,
        "/api/workers",
        kiln_web_service::engine::Role::Viewer,
    )?;
    assert_eq!(response.status, 200);
    crate::support::client::value(&response)
}

pub fn worker_list(
    snapshot: &serde_json::Value,
) -> crate::support::TestResult<&[serde_json::Value]> {
    crate::support::client::field(snapshot, "workers")?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "workers array missing".to_owned())
}

pub fn only_worker(snapshot: &serde_json::Value) -> crate::support::TestResult<&serde_json::Value> {
    let items = worker_list(snapshot)?;
    assert_eq!(items.len(), 1);
    items
        .first()
        .ok_or_else(|| "worker entry missing".to_owned())
}

pub fn run_id(run: &serde_json::Value) -> crate::support::TestResult<&str> {
    crate::support::client::str_field(run, "id")
}

pub fn assert_capacity(
    snapshot: &serde_json::Value,
    counts: SlotCounts,
) -> crate::support::TestResult {
    assert_eq!(
        crate::support::client::field(only_worker(snapshot)?, "capacity")?,
        &serde_json::json!({
            "configured_slots": 1,
            "enrolled_slots": counts.enrolled,
            "active": counts.active,
            "free_slots": counts.free,
            "queued": counts.queued,
        })
    );
    assert_eq!(
        crate::support::client::field(snapshot, "summary")?,
        &serde_json::json!({
            "targets": 1,
            "configured_slots": 1,
            "enrolled_slots": counts.enrolled,
            "active": counts.active,
            "free_slots": counts.free,
            "queued": counts.queued,
        })
    );
    Ok(())
}

pub fn open_projects(
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult<kiln_web_service::engine::Engine> {
    let ports = profile
        .projects
        .iter()
        .map(|project| {
            let capability = project
                .execution_capabilities(profile.bounds.max_runs)
                .map_err(crate::support::err)?;
            let port: Box<dyn kiln_provider_api::WorkflowPort + Send> =
                Box::new(crate::support::stub::Port {
                    profile: capability,
                    backend: backend.clone(),
                });
            Ok((project.id.clone(), port))
        })
        .collect::<crate::support::TestResult<
            std::collections::BTreeMap<String, Box<dyn kiln_provider_api::WorkflowPort + Send>>,
        >>()?;
    kiln_web_service::engine::Engine::open_with_ports(profile, ports)
}

pub fn stored_state(
    profile: &kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<Vec<u8>> {
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    connection
        .query_row("SELECT state FROM service_state WHERE id=1", [], |row| {
            row.get(0)
        })
        .map_err(crate::support::err)
}

pub fn install_reject_trigger(
    profile: &kiln_web_service::profile::ServiceProfile,
    reason: &str,
) -> crate::support::TestResult {
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let statement = format!(
        "CREATE TRIGGER reject_state BEFORE UPDATE ON service_state BEGIN SELECT RAISE(ABORT, '{reason}'); END;"
    );
    connection
        .execute_batch(&statement)
        .map_err(crate::support::err)
}
