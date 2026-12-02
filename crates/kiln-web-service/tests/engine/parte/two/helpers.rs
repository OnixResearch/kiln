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
    connection
        .query_row(
            "SELECT profile,state FROM service_state WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(crate::support::err)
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
