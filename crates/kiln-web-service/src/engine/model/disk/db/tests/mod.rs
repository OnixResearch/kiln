use base64::Engine as _;

mod batch_commit;
mod media_and_verify;
mod migration;

struct ActivePort {
    profile: kiln_ci_core::provider::CapabilityProfile,
    sequence: std::sync::Arc<std::sync::atomic::AtomicU64>,
    last_plan: std::sync::Mutex<Option<kiln_ci_core::workflow::WorkflowEffectPlan>>,
}

impl ActivePort {
    fn build_obs(
        &self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let seq = self.sequence.load(std::sync::atomic::Ordering::Acquire);
        let workflow =
            kiln_types::ExternalRef::new("lattice", "workflow", "test").map_err(|e| {
                kiln_provider_api::PortFailure::Infrastructure(
                    kiln_provider_api::InfrastructureFailure {
                        code: "ref".into(),
                        message: format!("{e:?}"),
                    },
                )
            })?;
        let execution =
            kiln_types::ExternalRef::new("lattice", "execution", "exec-1").map_err(|e| {
                kiln_provider_api::PortFailure::Infrastructure(
                    kiln_provider_api::InfrastructureFailure {
                        code: "ref".into(),
                        message: format!("{e:?}"),
                    },
                )
            })?;
        let adapter =
            kiln_types::ExternalRef::new("lattice", "adapter", "local").map_err(|e| {
                kiln_provider_api::PortFailure::Infrastructure(
                    kiln_provider_api::InfrastructureFailure {
                        code: "ref".into(),
                        message: format!("{e:?}"),
                    },
                )
            })?;
        let nodes = plan
            .nodes
            .iter()
            .map(|node| kiln_ci_core::workflow::WorkflowNodeObservation {
                node_id: node.id.clone(),
                state: kiln_ci_core::workflow::WorkflowNodeState::Running,
                terminal: false,
                successful: false,
                adapter: adapter.clone(),
                receipt: None,
            })
            .collect();
        Ok(kiln_ci_core::workflow::WorkflowObservation {
            effect_id: plan.effect_id.clone(),
            attempt_id: plan.attempt_id.clone(),
            candidate_id: plan.candidate_id.clone(),
            pipeline_revision_id: plan.pipeline_revision_id.clone(),
            workflow_policy_id: plan.workflow_policy_id.clone(),
            provider_profile: plan.provider_profile.clone(),
            idempotency_key: plan.idempotency_key.clone(),
            workflow,
            execution,
            sequence: seq,
            state: kiln_ci_core::workflow::WorkflowState::Running,
            terminal: false,
            successful: false,
            outcome: kiln_ci_core::domain::Outcome::Pending,
            nodes,
            logs: Vec::new(),
            receipt: None,
        })
    }
}

impl kiln_provider_api::WorkflowPort for ActivePort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        if let Ok(mut guard) = self.last_plan.lock() {
            *guard = Some(plan.clone());
        }
        self.build_obs(plan)
    }

    fn recover_dispatch(
        &mut self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        if let Ok(mut guard) = self.last_plan.lock() {
            *guard = Some(plan.clone());
        }
        self.build_obs(plan)
    }

    fn observe(
        &mut self,
        _id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        let plan = self
            .last_plan
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or_else(|| {
                kiln_provider_api::PortFailure::Infrastructure(
                    kiln_provider_api::InfrastructureFailure {
                        code: "unused".into(),
                        message: "missing plan".into(),
                    },
                )
            })?;
        self.build_obs(&plan)
    }

    fn control(
        &mut self,
        _request: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(kiln_provider_api::PortFailure::Infrastructure(
            kiln_provider_api::InfrastructureFailure {
                code: "unused".into(),
                message: "not expected".into(),
            },
        ))
    }

    fn read_log(
        &mut self,
        _request: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        Err(kiln_provider_api::PortFailure::Infrastructure(
            kiln_provider_api::InfrastructureFailure {
                code: "unused".into(),
                message: "not expected".into(),
            },
        ))
    }

    fn reconcile(
        &mut self,
        _id: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(kiln_provider_api::PortFailure::Infrastructure(
            kiln_provider_api::InfrastructureFailure {
                code: "unused".into(),
                message: "not expected".into(),
            },
        ))
    }
}

fn init_git_repo(path: &std::path::Path) -> Result<(), String> {
    let repo = git2::Repository::init(path).map_err(|e| e.to_string())?;
    let blob = repo.blob(b"source\n").map_err(|e| e.to_string())?;
    let mut builder = repo.treebuilder(None).map_err(|e| e.to_string())?;
    builder
        .insert("source.txt", blob, 0o100644)
        .map_err(|e| e.to_string())?;
    let tree_id = builder.write().map_err(|e| e.to_string())?;
    let tree = repo.find_tree(tree_id).map_err(|e| e.to_string())?;
    let sig = git2::Signature::new("test", "test@example.invalid", &git2::Time::new(0, 0))
        .map_err(|e| e.to_string())?;
    repo.commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn open_engine_fixture(
    root: &std::path::Path,
    existing_profile: Option<crate::profile::ServiceProfile>,
) -> Result<(crate::profile::ServiceProfile, crate::engine::Engine), String> {
    let profile = match existing_profile {
        Some(p) => p,
        None => {
            use std::os::unix::fs::PermissionsExt as _;
            let repo_path = root.join("repo");
            init_git_repo(&repo_path)?;
            let op_path = root.join("operator.token");
            let wk_path = root.join("worker.token");
            for (path, ch) in [(&op_path, "a"), (&wk_path, "b")] {
                std::fs::write(path, ch.repeat(64)).map_err(|e| e.to_string())?;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))
                    .map_err(|e| e.to_string())?;
            }
            let operation = "a".repeat(64);
            serde_json::from_value(serde_json::json!({
                "schema": "kiln.web-service.v1",
                "service_id": "disk-db-tests",
                "listen_address": "127.0.0.1:9443",
                "origin": "https://localhost:9443",
                "tls": {
                    "certificate_path": root.join("cert.pem"),
                    "private_key_path": root.join("key.pem"),
                    "min_version": "TLS1.3"
                },
                "operator_token_file": op_path,
                "worker_token_file": wk_path,
                "state_directory": root.join("state"),
                "projects": [{
                    "id": "fixture",
                    "label": "Fixture",
                    "repository_path": repo_path,
                    "reference": "refs/heads/main",
                    "source_limits": {
                        "max_entries": 32,
                        "max_path_bytes": 1024,
                        "max_file_bytes": 4096,
                        "max_total_bytes": 16384
                    },
                    "workflow": {
                        "socket_path": root.join("lattice.sock"),
                        "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                        "transport_limits": {
                            "maximum_frame_bytes": 1_048_576,
                            "maximum_log_bytes": 65_536,
                            "maximum_connections": 4,
                            "read_deadline_milliseconds": 1000,
                            "write_deadline_milliseconds": 1000
                        },
                        "adapter_limits": {
                            "maximum_request_bytes": 1_048_576,
                            "maximum_response_bytes": 1_048_576
                        },
                        "policy_id": "reviewed-policy",
                        "provider_profile_id": "reviewed-lattice",
                        "platform": "linux-x86_64",
                        "nodes": [{
                            "id": "job",
                            "kind": "test",
                            "effect_class": "test",
                            "adapter_kind": "local",
                            "operation_identity": operation
                        }],
                        "edges": [],
                        "controls": { "cancel": true, "pause": false, "resume": false },
                        "bounds": {
                            "max_nodes": 8,
                            "max_edges": 16,
                            "max_log_references": 32,
                            "max_log_read_bytes": 4096,
                            "max_total_log_bytes": 65_536
                        }
                    }
                }],
                "bounds": {
                    "max_request_bytes": 16_384,
                    "max_response_bytes": 1_048_576,
                    "max_header_bytes": 4096,
                    "max_connections": 4,
                    "timeout_seconds": 2,
                    "poll_interval_ms": 10,
                    "max_projects": 2,
                    "max_runs": 4,
                    "max_artifact_bytes": 1024,
                    "max_artifacts": 4,
                    "max_run_artifact_bytes": 2048,
                    "max_total_artifact_bytes": 4096,
                    "max_log_read_bytes": 4096,
                    "max_requests": 32,
                    "max_events_per_run": 8,
                    "max_state_bytes": 1_048_576
                }
            }))
            .map_err(|e| e.to_string())?
        }
    };
    let mut ports: std::collections::BTreeMap<
        String,
        Box<dyn kiln_provider_api::WorkflowPort + Send>,
    > = std::collections::BTreeMap::new();
    for project in &profile.projects {
        let cap = project.execution_capabilities(profile.bounds.max_runs)?;
        ports.insert(
            project.id.clone(),
            Box::new(ActivePort {
                profile: cap,
                sequence: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
                last_plan: std::sync::Mutex::new(None),
            }),
        );
    }
    let engine = crate::engine::Engine::open_with_ports(profile.clone(), ports)?;
    Ok((profile, engine))
}

fn start_enrolled_run(
    engine: &mut crate::engine::Engine,
    request_id: &str,
) -> Result<serde_json::Value, String> {
    let enroll_body = serde_json::to_vec(&serde_json::json!({
        "project_id": "fixture",
        "request_id": format!("enroll-{request_id}")
    }))
    .map_err(|e| e.to_string())?;
    let enroll_resp = engine.api(
        "POST",
        "/api/projects",
        &enroll_body,
        crate::engine::Role::Operator,
    )?;
    assert!(matches!(enroll_resp.status, 200 | 201));
    let start_body = serde_json::to_vec(&serde_json::json!({
        "project_id": "fixture",
        "request_id": request_id
    }))
    .map_err(|e| e.to_string())?;
    let start_resp = engine.api(
        "POST",
        "/api/runs",
        &start_body,
        crate::engine::Role::Operator,
    )?;
    assert_eq!(start_resp.status, 201);
    serde_json::from_slice(&start_resp.body).map_err(|e| e.to_string())
}

fn log_upload_bytes(
    run: &serde_json::Value,
    stream: &str,
    cursor: u64,
    bytes: &[u8],
) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&serde_json::json!({
        "attempt_id": run.get("attempt_id"),
        "execution": run.get("execution"),
        "source_revision": run.get("source_revision"),
        "node_id": "job",
        "stream": stream,
        "cursor": cursor,
        "body_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        "blake3": blake3::hash(bytes).to_hex().as_str(),
        "truncated": false
    }))
    .map_err(|e| e.to_string())
}

fn count_rows(conn: &rusqlite::Connection, sql: &str) -> Result<i64, String> {
    conn.query_row(sql, [], |r| r.get(0))
        .map_err(|e| e.to_string())
}
