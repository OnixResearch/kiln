pub fn appended(
    previous: &kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<kiln_web_service::profile::ServiceProfile> {
    let mut next = previous.clone();
    let mut project = next
        .projects
        .first()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .clone();
    project.id = "additional".into();
    project.label = "Additional project".into();
    next.projects.push(project);
    next.bounds.max_projects += 1;
    Ok(next)
}

pub fn stored(
    profile: &kiln_web_service::profile::ServiceProfile,
) -> crate::support::TestResult<(String, Vec<u8>)> {
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let (binding, meta_snapshot): (String, String) = connection
        .query_row(
            "SELECT profile, version || '|' || COALESCE(access_policy_identity, '') || '|' || \
             COALESCE(automation_policy_identity, '') || '|' || automation_next_registration || '|' || \
             automation_settings_json || '|' || automation_sources_json || '|' || \
             automation_requests_json || '|' || automation_heads_json || '|' || snapshots_json \
             FROM service_meta WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(crate::support::err)?;
    let mut snapshot = Vec::new();
    snapshot.extend_from_slice(meta_snapshot.as_bytes());
    for sql in [
        "SELECT project_id FROM enrolled_projects ORDER BY project_id",
        "SELECT run_id || ':' || phase || ':' || events_json FROM runs ORDER BY run_id",
        "SELECT run_id || ':' || chunk_id || ':' || seq FROM run_logs ORDER BY run_id, seq",
        "SELECT run_id || ':' || artifact_id || ':' || seq FROM artifacts ORDER BY run_id, seq",
        "SELECT kind || ':' || id || ':' || status FROM notifications ORDER BY kind, id",
        "SELECT feed_id || ':' || url FROM feeds ORDER BY feed_id",
        "SELECT request_id || ':' || status || ':' || COALESCE(response_json, '') FROM requests ORDER BY request_id",
        "SELECT fanout_id || ':' || payload_json FROM fanouts ORDER BY fanout_id",
        "SELECT ordinal || ':' || decision FROM audit_events ORDER BY ordinal",
    ] {
        snapshot.push(b'\n');
        let mut stmt = connection.prepare(sql).map_err(crate::support::err)?;
        let mut rows = stmt.query([]).map_err(crate::support::err)?;
        while let Some(row) = rows.next().map_err(crate::support::err)? {
            let line: String = row.get(0).map_err(crate::support::err)?;
            snapshot.extend_from_slice(line.as_bytes());
            snapshot.push(b';');
        }
    }
    Ok((binding, snapshot))
}

pub fn open_registry(
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult<kiln_web_service::engine::Engine> {
    let ports: std::collections::BTreeMap<String, Box<dyn kiln_provider_api::WorkflowPort + Send>> =
        profile
            .projects
            .iter()
            .map(|project| {
                let lattice = project
                    .lattice(profile.bounds.max_runs)
                    .map_err(crate::support::err)?;
                let port: Box<dyn kiln_provider_api::WorkflowPort + Send> =
                    Box::new(crate::support::stub::Port {
                        profile: lattice.provider,
                        backend: backend.clone(),
                    });
                Ok((project.id.clone(), port))
            })
            .collect::<crate::support::TestResult<_>>()?;
    kiln_web_service::engine::Engine::open_with_ports(profile, ports)
}
