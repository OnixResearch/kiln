//! CI workspace seeding and simulated run lifecycle setup.

mod catalog;

const NODE_IDS: [&str; 3] = ["build", "package", "test"];
const PROJECTS: [(&str, &str); 5] = [
    ("checks", "Core checks · simulated"),
    ("release", "Release evidence · simulated"),
    ("docs", "Documentation · simulated"),
    ("labs", "Unenrolled sandbox · simulated"),
    ("regression", "Failing integration checks · simulated"),
];

pub(crate) struct Bundle {
    pub(crate) engine: kiln_web_service::engine::Engine,
    pub(crate) runs: std::collections::BTreeMap<String, String>,
    pub(crate) examples: Vec<crate::app::cases::Example>,
    heartbeats: crate::pipeline::hb::Heartbeats,
}

impl Bundle {
    pub(crate) fn poll(&mut self) -> crate::app::Result {
        self.heartbeats.refresh(&mut self.engine)?;
        // Reservations remain visible and intentionally undelivered. No notification transport is called.
        let _withheld_notifications = self.engine.poll()?;
        Ok(())
    }
}

fn build_profile(
    root: &std::path::Path,
    port: u16,
) -> crate::app::Result<kiln_web_service::profile::ServiceProfile> {
    let projects: Vec<_> = PROJECTS
        .iter()
        .map(|(id, label)| {
            serde_json::json!({
                "id": id,
                "label": label,
                "repository_path": root.join("ci-source"),
                "reference": "refs/heads/main",
                "source_limits": {"max_entries": 128, "max_path_bytes": 1024, "max_file_bytes": 65536, "max_total_bytes": 262144},
                "workflow": {
                    "socket_path": root.join(format!("{id}-simulator.sock")),
                    "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                    "transport_limits": {"maximum_frame_bytes": 1048576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
                    "adapter_limits": {"maximum_request_bytes": 1048576, "maximum_response_bytes": 1048576},
                    "policy_id": "non-executing-example",
                    "provider_profile_id": format!("example-{id}"),
                    "platform": "linux-x86_64",
                    "nodes": NODE_IDS.iter().map(|node| serde_json::json!({
                        "id": node,
                        "kind": "test",
                        "effect_class": "test",
                        "adapter_kind": "local",
                        "operation_identity": blake3::hash(node.as_bytes()).to_hex().to_string()
                    })).collect::<Vec<_>>(),
                    "edges": [{"source": "build", "target": "test"}, {"source": "test", "target": "package"}],
                    "controls": {"cancel": true, "pause": false, "resume": false},
                    "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 16384, "max_total_log_bytes": 262144}
                }
            })
        })
        .collect();
    let mut profile: kiln_web_service::profile::ServiceProfile = serde_json::from_value(
        serde_json::json!({
            "schema": "kiln.web-service.v1",
            "service_id": "synthetic-website-examples",
            "listen_address": format!("127.0.0.1:{port}"),
            "origin": format!("https://127.0.0.1:{port}"),
            "tls": {"certificate_path": root.join("unused-cert.pem"), "private_key_path": root.join("unused-key.pem"), "min_version": "TLS1.3"},
            "operator_token_file": root.join("unused-operator.token"),
            "worker_token_file": root.join("unused-worker.token"),
            "state_directory": root.join("ci-state"),
            "projects": projects,
            "bounds": {"max_request_bytes": 524288, "max_response_bytes": 4194304, "max_header_bytes": 16384, "max_connections": 4, "timeout_seconds": 3, "poll_interval_ms": 1500, "max_projects": 16, "max_runs": 256, "max_artifact_bytes": 65536, "max_artifacts": 32, "max_run_artifact_bytes": 524288, "max_total_artifact_bytes": 8388608, "max_log_read_bytes": 16384, "max_requests": 4096, "max_events_per_run": 128, "max_state_bytes": 16777216}
        }),
    )?;
    for project in &mut profile.projects {
        project.untrusted_capable = true;
    }
    Ok(profile)
}

fn create_active_and_untrusted_runs(
    repository: &git2::Repository,
    engine: &mut kiln_web_service::engine::Engine,
    runs: &mut std::collections::BTreeMap<String, String>,
) -> crate::app::Result {
    crate::pipeline::upload::advance(repository, 8)?;
    let running = crate::pipeline::upload::call(
        engine,
        "/api/runs",
        serde_json::json!({"project_id": "checks", "request_id": "seed-running"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    runs.insert(
        "running".into(),
        crate::pipeline::upload::exact(&running, "id")?.to_owned(),
    );
    let queued = crate::pipeline::upload::call(
        engine,
        "/api/runs",
        serde_json::json!({"project_id": "checks", "request_id": "seed-queued"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    runs.insert(
        "queued".into(),
        crate::pipeline::upload::exact(&queued, "id")?.to_owned(),
    );
    let untrusted_revision = crate::pipeline::upload::advance(repository, 9)?;
    runs.insert(
        "awaiting-approval".into(),
        crate::pipeline::auto::awaiting_approval(engine, &untrusted_revision)?,
    );
    Ok(())
}

fn create_partial_rerun(
    engine: &mut kiln_web_service::engine::Engine,
    state: &std::sync::Arc<std::sync::Mutex<crate::pipeline::sim::State>>,
    failure_id: &str,
) -> crate::app::Result<String> {
    let partial = crate::pipeline::upload::call(
        engine,
        &format!("/api/runs/{failure_id}/rerun"),
        serde_json::json!({"request_id": "seed-partial", "mode": "failed"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    crate::pipeline::upload::attach_all(engine, &partial, false)?;
    crate::pipeline::sim::set_state(
        state,
        &partial,
        kiln_core::workflow::WorkflowState::Completed,
    )?;
    engine.poll()?;
    Ok(crate::pipeline::upload::exact(&partial, "id")?.to_owned())
}

const RUN_SPECS: [(usize, &str, &str, kiln_core::workflow::WorkflowState); 6] = [
    (
        2,
        "success",
        "checks",
        kiln_core::workflow::WorkflowState::Completed,
    ),
    (
        3,
        "failure",
        "checks",
        kiln_core::workflow::WorkflowState::Failed,
    ),
    (
        4,
        "docs",
        "docs",
        kiln_core::workflow::WorkflowState::Completed,
    ),
    (
        5,
        "cancelled",
        "checks",
        kiln_core::workflow::WorkflowState::Cancelled,
    ),
    (
        6,
        "unknown",
        "release",
        kiln_core::workflow::WorkflowState::Unknown,
    ),
    (
        7,
        "regression",
        "regression",
        kiln_core::workflow::WorkflowState::Failed,
    ),
];

fn create_runs(
    repository: &git2::Repository,
    engine: &mut kiln_web_service::engine::Engine,
    state: &std::sync::Arc<std::sync::Mutex<crate::pipeline::sim::State>>,
) -> crate::app::Result<std::collections::BTreeMap<String, String>> {
    let mut runs = RUN_SPECS
        .into_iter()
        .map(|(number, name, project, target_state)| {
            crate::pipeline::upload::advance(repository, number)?;
            let run = crate::pipeline::upload::call(
                engine,
                "/api/runs",
                serde_json::json!({"project_id": project, "request_id": format!("seed-{name}")}),
                kiln_web_service::engine::Role::Operator,
            )?;
            crate::pipeline::upload::attach_all(
                engine,
                &run,
                target_state == kiln_core::workflow::WorkflowState::Failed,
            )?;
            crate::pipeline::sim::set_state(state, &run, target_state)?;
            engine.poll()?;
            Ok((
                name.to_owned(),
                crate::pipeline::upload::exact(&run, "id")?.to_owned(),
            ))
        })
        .collect::<crate::app::Result<std::collections::BTreeMap<_, _>>>()?;
    let failure_id = runs
        .get("failure")
        .ok_or("Failure scenario missing")?
        .clone();
    let partial_id = create_partial_rerun(engine, state, &failure_id)?;
    runs.insert("partial".into(), partial_id);
    create_active_and_untrusted_runs(repository, engine, &mut runs)?;
    Ok(runs)
}

// r[impl kiln.web.exploration.scenario.coverage] r[impl kiln.web.exploration.scenario.local]
pub(crate) fn run(root: &std::path::Path, port: u16) -> crate::app::Result<Bundle> {
    let repository = git2::Repository::init(root.join("ci-source"))?;
    crate::pipeline::upload::advance(&repository, 1)?;
    let profile = build_profile(root, port)?;
    let sim_state = std::sync::Arc::new(std::sync::Mutex::new(crate::pipeline::sim::State::new()));
    let ports = profile
        .projects
        .iter()
        .map(|project| {
            let port_box: Box<dyn kiln_provider_api::WorkflowPort + Send> =
                Box::new(crate::pipeline::sim::Port {
                    profile: project.execution_capabilities(profile.bounds.max_runs)?,
                    state: std::sync::Arc::clone(&sim_state),
                });
            Ok((project.id.clone(), port_box))
        })
        .collect::<crate::app::Result<std::collections::BTreeMap<_, _>>>()?;
    let mut engine = kiln_web_service::engine::Engine::open_with_ports(profile, ports)?;
    crate::pipeline::auto::configure(root, &mut engine)?;
    for project in ["checks", "release", "docs", "regression"] {
        crate::pipeline::upload::call(
            &mut engine,
            "/api/projects",
            serde_json::json!({"project_id": project, "request_id": format!("enroll-{project}")}),
            kiln_web_service::engine::Role::Operator,
        )?;
    }
    let runs = create_runs(&repository, &mut engine, &sim_state)?;
    let (heartbeats, expired_target) = crate::pipeline::hb::configure(root, &mut engine)?;
    let examples = catalog::build_examples(&runs, &expired_target)?;
    sim_state
        .lock()
        .map_err(|_| "Simulator lock unavailable")?
        .is_interactive = true;
    Ok(Bundle {
        engine,
        runs,
        examples,
        heartbeats,
    })
}
