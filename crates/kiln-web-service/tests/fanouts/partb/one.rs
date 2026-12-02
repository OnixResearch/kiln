fn make_mono_runbook(
    id: &str,
    display_name: &str,
    description: &str,
    project_id: &str,
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
) -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: id.into(),
        display_name: display_name.into(),
        description: description.into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: None,
            bundle_identity: "d".repeat(64),
            workflow_name: id.into(),
            workflow_revision: "e".repeat(64),
            nodes,
            edges: vec![],
        },
        params: vec![],
        allowed_targets: vec![kiln_web_service::runbooks::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: project_id.into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: false,
        }],
        fanout: None,
    }
}

fn monorepo_registry() -> kiln_web_service::runbooks::RunbookRegistry {
    let nodes = crate::kit::three::default_nodes();
    kiln_web_service::runbooks::RunbookRegistry {
        schema: kiln_web_service::runbooks::RUNBOOK_REGISTRY_SCHEMA.into(),
        runbooks: vec![
            make_mono_runbook(
                "mut-core",
                "Mut Core",
                "Mutating core",
                "kiln-core",
                nodes.clone(),
            ),
            make_mono_runbook(
                "mut-web",
                "Mut Web",
                "Mutating web",
                "kiln-web",
                nodes.clone(),
            ),
            make_mono_runbook("mut-root", "Mut Root", "Mutating root", "kiln-root", nodes),
        ],
        grants: vec![kiln_web_service::runbooks::RunbookGrant {
            principal: "op:granted".into(),
            runbooks: vec!["mut-core".into(), "mut-web".into(), "mut-root".into()],
            not_after_ms: None,
        }],
        notifications: Vec::new(),
    }
}

fn assert_monorepo_dispatches(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &crate::kit::two::BackendMap,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let fo_core = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-core/fanout",
        serde_json::json!({ "request_id": "mono-core", "targets": ["kiln-core"] }),
        op,
    )?;
    assert_eq!(fo_core.status, 202);
    assert_eq!(
        crate::kit::three::json_body(&fo_core)?.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(1))
    );

    let fo_web = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-web/fanout",
        serde_json::json!({ "request_id": "mono-web", "targets": ["kiln-web"] }),
        op,
    )?;
    assert_eq!(fo_web.status, 202);
    assert_eq!(
        crate::kit::three::json_body(&fo_web)?.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(1))
    );

    let fo_root = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-root/fanout",
        serde_json::json!({ "request_id": "mono-root", "targets": ["kiln-root"] }),
        op,
    )?;
    assert_eq!(fo_root.status, 202);
    let root_body = crate::kit::three::json_body(&fo_root)?;
    let root_id = root_body
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("missing fanout_id"))?
        .to_owned();
    assert_eq!(
        root_body.pointer("/fanout/counts/pending"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        root_body.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(0))
    );

    for id in ["kiln-core", "kiln-web"] {
        if let Some(b) = backends.get(id) {
            b.lock().mode = crate::kit::one::PortMode::Success;
        }
    }
    engine.poll().map_err(|err| format!("poll: {err}"))?;
    let root_after = crate::kit::three::json_body(&crate::kit::three::get(
        engine,
        &format!("/api/runbooks/fanouts/{root_id}"),
        op,
    )?)?;
    assert_eq!(
        root_after.pointer("/counts/active"),
        Some(&serde_json::json!(1))
    );
    Ok(())
}

#[test]
fn internal_monorepo_sibling_scopes_serialize_when_overlapping_and_run_concurrently_when_disjoint()
-> crate::kit::one::TestResult {
    let specs = [
        crate::kit::two::ProjectSpec {
            id: "kiln-core",
            repo_slug: "onixresearch/kiln",
            scope_root: Some("crates/kiln-core"),
        },
        crate::kit::two::ProjectSpec {
            id: "kiln-web",
            repo_slug: "onixresearch/kiln",
            scope_root: Some("crates/kiln-web-service"),
        },
        crate::kit::two::ProjectSpec {
            id: "kiln-root",
            repo_slug: "onixresearch/kiln",
            scope_root: None,
        },
    ];
    let (_root, profile, _paths, _revs) = crate::kit::two::multi_fixture(&specs)?;
    let (mut engine, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    engine
        .configure_runbooks(monorepo_registry())
        .map_err(|err| format!("configure runbooks: {err}"))?;
    let op = crate::kit::three::operator("op:granted");
    crate::kit::three::enroll(&mut engine, &["kiln-core", "kiln-web", "kiln-root"], &op)?;
    assert_monorepo_dispatches(&mut engine, &backends, &op)
}
