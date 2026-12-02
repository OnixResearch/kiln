fn make_scoped_mut_runbook(
    id: &str,
    project_id: &str,
    write_scopes: &[&str],
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
) -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: id.into(),
        display_name: id.into(),
        description: id.into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some(id.into()),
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
        fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
            enabled: true,
            default_max_concurrency: 1,
            max_concurrency_limit: 4,
            default_budget_cap: 4,
            max_budget_cap: 16,
            max_targets: 8,
            write_scopes: write_scopes.iter().map(|s| (*s).to_owned()).collect(),
        }),
    }
}

fn build_write_scope_registry(
    specs: &[crate::kit::two::ProjectSpec<'_>],
) -> kiln_web_service::runbooks::RunbookRegistry {
    let mut reg = crate::kit::three::build_registry(specs);
    for rb in &mut reg.runbooks {
        rb.allowed_targets.retain(|t| t.project_id == "kiln-core");
    }
    let nodes = reg
        .runbooks
        .get(1)
        .map_or_else(Vec::new, |rb| rb.lattice.nodes.clone());
    reg.runbooks.push(make_scoped_mut_runbook(
        "mut-docs-core",
        "kiln-core",
        &["docs"],
        nodes.clone(),
    ));
    reg.runbooks.push(make_scoped_mut_runbook(
        "mut-docs-root",
        "kiln-root",
        &["docs"],
        nodes.clone(),
    ));
    reg.runbooks.push(make_scoped_mut_runbook(
        "mut-multi-root",
        "kiln-root",
        &["docs", "README.md"],
        nodes,
    ));
    if let Some(grant) = reg.grants.get_mut(0) {
        grant.runbooks.extend([
            "mut-docs-core".into(),
            "mut-docs-root".into(),
            "mut-multi-root".into(),
        ]);
    }
    reg
}

fn assert_scope_error(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
    expected_code: &str,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let resp = crate::kit::three::post(engine, path, body, op)?;
    assert_eq!(resp.status, 400);
    assert_eq!(
        crate::kit::three::json_body(&resp)?.get("code"),
        Some(&serde_json::json!(expected_code))
    );
    Ok(())
}

fn assert_scope_accepted(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
    expected_scope: &str,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let resp = crate::kit::three::post(engine, path, body, op)?;
    assert_eq!(resp.status, 202);
    assert_eq!(
        crate::kit::three::json_body(&resp)?.pointer("/fanout/children/0/write_scope"),
        Some(&serde_json::json!(expected_scope))
    );
    Ok(())
}

#[test]
fn derive_write_scope_enforces_write_scopes_and_rejects_readonly_scope_path()
-> crate::kit::one::TestResult {
    let specs = [
        crate::kit::two::ProjectSpec {
            id: "kiln-core",
            repo_slug: "onixresearch/kiln",
            scope_root: Some("crates/kiln-core"),
        },
        crate::kit::two::ProjectSpec {
            id: "kiln-root",
            repo_slug: "onixresearch/kiln",
            scope_root: None,
        },
    ];
    let (_root, profile, _paths, _revs) = crate::kit::two::multi_fixture(&specs)?;
    let (mut engine, _backends) = crate::kit::two::open_engine_with_backends(profile)?;
    engine
        .configure_runbooks(build_write_scope_registry(&specs))
        .map_err(|err| format!("configure runbooks: {err}"))?;
    let op = crate::kit::three::operator("op:granted");
    crate::kit::three::enroll(&mut engine, &["kiln-core", "kiln-root"], &op)?;

    assert_scope_error(
        &mut engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({ "request_id": "ro-scope", "targets": ["kiln-core"], "scope_path": "docs" }),
        "fanout_scope_invalid",
        &op,
    )?;
    assert_scope_error(
        &mut engine,
        "/api/runbooks/mut-docs-core/fanout",
        serde_json::json!({ "request_id": "mut-disjoint", "targets": ["kiln-core"] }),
        "fanout_scope_widening",
        &op,
    )?;
    assert_scope_accepted(
        &mut engine,
        "/api/runbooks/mut-docs-root/fanout",
        serde_json::json!({ "request_id": "mut-narrowed", "targets": ["kiln-root"] }),
        "onixresearch/kiln docs",
        &op,
    )?;
    assert_scope_error(
        &mut engine,
        "/api/runbooks/mut-multi-root/fanout",
        serde_json::json!({ "request_id": "mut-multi-missing", "targets": ["kiln-root"] }),
        "fanout_scope_required",
        &op,
    )?;
    assert_scope_accepted(
        &mut engine,
        "/api/runbooks/mut-multi-root/fanout",
        serde_json::json!({ "request_id": "mut-multi-explicit", "targets": ["kiln-root"], "scope_path": "docs" }),
        "onixresearch/kiln docs",
        &op,
    )?;
    assert_scope_accepted(
        &mut engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({ "request_id": "mut-whole-core", "targets": ["kiln-core"] }),
        "onixresearch/kiln crates/kiln-core",
        &op,
    )
}
