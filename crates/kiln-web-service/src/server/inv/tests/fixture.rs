//! Temporary SQLite, ServiceProfile, and Engine builders for HTTP action tests.

use std::os::unix::fs::PermissionsExt as _;

pub(super) struct SeededWorkflowIds {
    pub(super) work_id: kiln_core::types::ContentId,
    pub(super) attempt_id: kiln_core::types::ContentId,
    pub(super) fence: u64,
    pub(super) plan_id: kiln_core::types::ContentId,
}

pub(super) fn seed_workflow_store(
    db_path: &std::path::Path,
) -> Result<SeededWorkflowIds, Box<dyn std::error::Error>> {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["local:operator".to_owned()]),
    };
    let mut implementer = kiln_implementer::Implementer::open_with_local_operator(
        db_path,
        enrollment,
        "local:operator",
    )?;
    let work_item = super::sample_work("onix/kiln", "Work 1", "chg-1/t1", "1")?;
    let work_id = work_item
        .identity()
        .map_err(|err| std::io::Error::other(err.message))?;
    implementer.admit(&work_item, None)?;
    let claim = implementer.claim_next(1_000, 60_000)?.ok_or("claim")?;
    let attempt_id = claim.identity.clone();
    let fence = claim.fence;
    implementer.fail(
        &attempt_id,
        fence,
        2_000,
        kiln_core::implementation::FailureClass::Unknown,
        "ambiguous",
    )?;
    implementer.plan_review(&kiln_core::implementation::PlanReviewCommand::Configure {
        policy: Some(kiln_core::implementation::PlanReviewPolicy {
            schema: kiln_core::implementation::PLAN_REVIEW_POLICY_SCHEMA.to_owned(),
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            reviewers: std::collections::BTreeSet::from(["local:operator".to_owned()]),
        }),
    })?;
    let plan = kiln_core::implementation::ImplementationPlan {
        schema: kiln_core::implementation::PLAN_SCHEMA.to_owned(),
        work_identity: work_id.clone(),
        revision: 1,
        previous: None,
        author: "agent:coder".into(),
        steps: vec![kiln_core::implementation::PlanStep {
            id: "step-1".into(),
            text: "Ship".into(),
        }],
    };
    let plan_id = plan
        .identity()
        .map_err(|err| std::io::Error::other(err.message))?;
    implementer.plan_review(&kiln_core::implementation::PlanReviewCommand::Propose { plan })?;
    let hash_a = super::repeat_hash("a")?;
    let mut store = kiln_implementer::campaign::CampaignStore::open(db_path)?;
    store.start(super::sample_contract("camp-wake", "onix/kiln", &hash_a))?;
    Ok(SeededWorkflowIds {
        work_id,
        attempt_id,
        fence,
        plan_id,
    })
}

pub(super) fn build_test_profile(
    root: &std::path::Path,
) -> Result<crate::profile::ServiceProfile, Box<dyn std::error::Error>> {
    let repo_dir = root.join("repo");
    git2::Repository::init(&repo_dir)?;
    let op_tok = root.join("op.token");
    let wk_tok = root.join("wk.token");
    std::fs::write(&op_tok, "a".repeat(64))?;
    std::fs::write(&wk_tok, "b".repeat(64))?;
    std::fs::set_permissions(&op_tok, std::fs::Permissions::from_mode(0o400))?;
    std::fs::set_permissions(&wk_tok, std::fs::Permissions::from_mode(0o400))?;
    let cert_path = root.join("cert.pem");
    let key_path = root.join("key.pem");
    std::fs::write(&cert_path, "dummy")?;
    std::fs::write(&key_path, "dummy")?;
    let profile: crate::profile::ServiceProfile = serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "inv-test",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {"certificate_path": cert_path, "private_key_path": key_path, "min_version": "TLS1.3"},
        "operator_token_file": op_tok,
        "worker_token_file": wk_tok,
        "state_directory": root.join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": repo_dir,
            "reference": "refs/heads/main",
            "source_limits": {"max_entries": 32, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 16384},
            "workflow": {
                "socket_path": root.join("lattice.sock"),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {"maximum_frame_bytes": 1048576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
                "adapter_limits": {"maximum_request_bytes": 1048576, "maximum_response_bytes": 1048576},
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{"id": "job", "kind": "test", "effect_class": "test", "adapter_kind": "local", "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 4096, "max_total_log_bytes": 65536}
            }
        }],
        "bounds": {
            "max_request_bytes": 16384, "max_response_bytes": 1048576, "max_header_bytes": 4096,
            "max_connections": 4, "timeout_seconds": 2, "poll_interval_ms": 10, "max_projects": 2,
            "max_runs": 4, "max_artifact_bytes": 1024, "max_artifacts": 2, "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096, "max_log_read_bytes": 4096, "max_requests": 32,
            "max_events_per_run": 8, "max_state_bytes": 1048576
        }
    }))?;
    Ok(profile)
}

pub(super) fn build_test_engine(
    profile: &crate::profile::ServiceProfile,
) -> Result<std::sync::Mutex<crate::engine::Engine>, Box<dyn std::error::Error>> {
    let capability = profile
        .projects
        .first()
        .ok_or("missing fixture project")?
        .execution_capabilities(profile.bounds.max_runs)
        .map_err(std::io::Error::other)?;
    let engine = crate::engine::Engine::open_with_ports(
        profile.clone(),
        std::collections::BTreeMap::from([(
            "fixture".to_owned(),
            Box::new(super::DummyWorkflowPort(capability))
                as Box<dyn kiln_provider_api::WorkflowPort + Send>,
        )]),
    )
    .map_err(std::io::Error::other)?;
    Ok(std::sync::Mutex::new(engine))
}

pub(super) fn post_json(target: &str, body: &serde_json::Value) -> crate::server::Request {
    crate::server::Request {
        method: "POST".into(),
        target: target.into(),
        body: serde_json::to_vec(body).unwrap_or_else(|_| Vec::new()),
        headers: std::collections::BTreeMap::new(),
    }
}

pub(super) fn principal(
    id: &str,
    label: &str,
    role: crate::engine::Role,
) -> crate::access::Principal {
    crate::access::Principal {
        id: id.into(),
        label: label.into(),
        role,
        agent: None,
    }
}
