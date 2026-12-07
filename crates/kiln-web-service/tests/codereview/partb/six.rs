fn project_state(
    rows: &[serde_json::Value],
    id: &str,
) -> Option<(Option<serde_json::Value>, Option<serde_json::Value>)> {
    rows.iter()
        .find(|row| row.get("project_id") == Some(&serde_json::json!(id)))
        .map(|row| (row.get("outcome").cloned(), row.get("state").cloned()))
}

fn project_scope(
    service: &kiln_web_service::profile::ServiceProfile,
    id: &str,
) -> crate::codereview::env::TestResult<String> {
    Ok(service
        .projects
        .iter()
        .find(|p| p.id == id)
        .ok_or("project")?
        .admitted_scope()?
        .ok_or("scope")?
        .identity()
        .as_str()
        .to_owned())
}

fn project_ci(
    fixture: &crate::codereview::env::Fixture,
    project: &str,
    ordinal: u64,
    scope_id: Option<String>,
    is_success: bool,
) -> kiln_review_core::change_review::CiFact {
    kiln_review_core::change_review::CiFact {
        project: project.into(),
        run_id: format!("{project}-{ordinal}"),
        scope_identity: scope_id,
        terminal: is_success,
        checks: Vec::new(),
        ..fixture.ci(&fixture.first, ordinal, is_success)
    }
}

fn assert_initial_monorepo_state(
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let before =
        crate::codereview::rpc::detail(workspace, change, crate::codereview::env::ALICE, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&before, "/checklist/ready")?,
        false
    );
    let rows = crate::codereview::env::ci_projects(&before)?;
    assert_eq!(rows.len(), 3);
    assert_eq!(
        project_state(&rows, "project"),
        Some((
            Some(serde_json::json!("affected")),
            Some(serde_json::json!("missing"))
        ))
    );
    assert_eq!(
        project_state(&rows, "docs"),
        Some((
            Some(serde_json::json!("affected")),
            Some(serde_json::json!("missing"))
        ))
    );
    let lib = rows
        .iter()
        .find(|row| row.get("project_id") == Some(&serde_json::json!("lib")))
        .ok_or("lib")?;
    assert_eq!(lib.get("outcome"), Some(&serde_json::json!("skipped")));
    assert_eq!(
        lib.get("reason"),
        Some(&serde_json::json!("no_changes_in_scope"))
    );
    assert_eq!(lib.get("state"), Some(&serde_json::Value::Null));
    let docs_reason = rows
        .iter()
        .find(|row| row.get("project_id") == Some(&serde_json::json!("docs")))
        .ok_or("docs")?;
    assert_eq!(
        docs_reason.pointer("/reasons/0/kind"),
        Some(&serde_json::json!("declared"))
    );
    Ok(())
}

fn assert_docs_state(
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    ci: &[kiln_review_core::change_review::CiFact],
    expected_state: &str,
) -> crate::codereview::env::TestResult<serde_json::Value> {
    let detail =
        crate::codereview::rpc::detail(workspace, change, crate::codereview::env::ALICE, ci)?;
    let rows = crate::codereview::env::ci_projects(&detail)?;
    assert_eq!(
        project_state(&rows, "docs"),
        Some((
            Some(serde_json::json!("affected")),
            Some(serde_json::json!(expected_state))
        ))
    );
    Ok(detail)
}

fn assert_docs_ci_transitions(
    fixture: &crate::codereview::env::Fixture,
    service: &kiln_web_service::profile::ServiceProfile,
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    mut ci: Vec<kiln_review_core::change_review::CiFact>,
) -> crate::codereview::env::TestResult {
    let docs_scope = project_scope(service, "docs")?;
    ci.push(project_ci(
        fixture,
        "docs",
        4,
        Some(docs_scope.clone()),
        false,
    ));
    assert_docs_state(workspace, change, &ci, "pending")?;
    let mut failed = project_ci(fixture, "docs", 5, Some(docs_scope.clone()), false);
    failed.terminal = true;
    ci.push(failed);
    assert_docs_state(workspace, change, &ci, "failed")?;
    ci.push(project_ci(fixture, "docs", 6, Some(docs_scope), true));
    let ready = assert_docs_state(workspace, change, &ci, "passed")?;
    assert_eq!(
        crate::codereview::rpc::field(&ready, "/checklist/ready")?,
        true
    );
    Ok(())
}

// r[verify kiln.monorepo.gating]
#[test]
fn monorepo_review_requires_current_scope_ci_for_each_affected_project()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let service = crate::codereview::env::monorepo_service(&fixture)?;
    let workspace = kiln_web_service::code_review::Workspace::for_service(
        Some(fixture.profile.clone()),
        &service,
    )?;
    let change = crate::codereview::rpc::approved(&workspace, &fixture)?;
    assert_initial_monorepo_state(&workspace, &change)?;
    let ci = vec![
        project_ci(
            &fixture,
            "project",
            1,
            Some(project_scope(&service, "project")?),
            true,
        ),
        project_ci(
            &fixture,
            "lib",
            2,
            Some(project_scope(&service, "lib")?),
            true,
        ),
        project_ci(&fixture, "docs", 3, Some("0".repeat(64)), true),
    ];
    let detail_now =
        crate::codereview::rpc::detail(&workspace, &change, crate::codereview::env::ALICE, &ci)?;
    assert_eq!(
        crate::codereview::rpc::field(&detail_now, "/checklist/ready")?,
        false
    );
    let rows = crate::codereview::env::ci_projects(&detail_now)?;
    assert_eq!(
        project_state(&rows, "project"),
        Some((
            Some(serde_json::json!("affected")),
            Some(serde_json::json!("passed"))
        ))
    );
    assert_eq!(
        project_state(&rows, "docs"),
        Some((
            Some(serde_json::json!("affected")),
            Some(serde_json::json!("stale_scope"))
        ))
    );
    assert_docs_ci_transitions(&fixture, &service, &workspace, &change, ci)?;
    let legacy = crate::codereview::rpc::detail(
        &fixture.workspace()?,
        &change,
        crate::codereview::env::ALICE,
        &[fixture.ci(&fixture.first, 1, true)],
    )?;
    assert!(crate::codereview::env::ci_projects(&legacy).is_err());
    Ok(())
}
