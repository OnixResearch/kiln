fn list_first_change(
    workspace: &kiln_web_service::code_review::Workspace,
    ci: &[kiln_review_core::change_review::CiFact],
) -> crate::codereview::env::TestResult<serde_json::Value> {
    let listed = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        workspace,
        "/api/code-review",
        crate::codereview::env::ALICE,
        ci,
    ))?;
    Ok(crate::codereview::rpc::field(&listed, "/changes/0")?.clone())
}

fn assert_untrusted_ci_summaries(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
) -> crate::codereview::env::TestResult {
    // 4. Untrusted run awaiting approval -> "awaiting_approval".
    let mut awaiting = fixture.ci(&fixture.first, 4, false);
    awaiting.terminal = false;
    awaiting.untrusted = Some(kiln_ci_core::untrusted::UntrustedSummary {
        state: kiln_ci_core::untrusted::UntrustedState::AwaitingApproval,
        reason: kiln_ci_core::untrusted::UntrustedReason::Fork,
        pull_request: 17,
        head_repository: "fork/kiln".into(),
        source_commit: fixture.first.clone(),
        approved_by: None,
        approved_by_id: None,
        approved_commit: None,
        approved_at_ms: None,
        counts_for_required_ci: false,
        superseded_by: None,
    });
    assert_eq!(
        crate::codereview::rpc::text(&list_first_change(workspace, &[awaiting])?, "/ci_summary")?,
        "awaiting_approval"
    );
    // 5. Untrusted run approved without counts_for_required_ci -> "unknown".
    let mut uncounted = fixture.ci(&fixture.first, 5, true);
    uncounted.untrusted = Some(kiln_ci_core::untrusted::UntrustedSummary {
        state: kiln_ci_core::untrusted::UntrustedState::Approved,
        reason: kiln_ci_core::untrusted::UntrustedReason::Fork,
        pull_request: 17,
        head_repository: "fork/kiln".into(),
        source_commit: fixture.first.clone(),
        approved_by: Some("Operator".into()),
        approved_by_id: Some("local:operator".into()),
        approved_commit: Some(fixture.first.clone()),
        approved_at_ms: Some(900),
        counts_for_required_ci: false,
        superseded_by: None,
    });
    assert_eq!(
        crate::codereview::rpc::text(&list_first_change(workspace, &[uncounted])?, "/ci_summary")?,
        "unknown"
    );
    Ok(())
}

fn assert_approval_summary_transitions(
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
) -> crate::codereview::env::TestResult {
    let change = crate::codereview::rpc::change_after(
        workspace,
        change,
        crate::codereview::rpc::Step {
            request: "req-list-ci-rev",
            action: serde_json::json!({"type": "set_reviewer", "principal": crate::codereview::env::BOB, "role": "reviewer"}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    let item = list_first_change(workspace, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/approvals")?.as_u64(),
        Some(0)
    );
    let approved = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &crate::codereview::rpc::update(
            "req-list-ci-bob-approve",
            &change,
            serde_json::json!({"type": "vote", "value": "approve"}),
        )?,
        crate::codereview::env::BOB,
        &[],
    )?)?;
    let item = list_first_change(workspace, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/approvals")?.as_u64(),
        Some(1)
    );
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/vetoed")?.as_bool(),
        Some(false)
    );
    let _veto = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &crate::codereview::rpc::update(
            "req-list-ci-bob-veto",
            crate::codereview::rpc::field(&approved, "/change")?,
            serde_json::json!({"type": "vote", "value": "veto"}),
        )?,
        crate::codereview::env::BOB,
        &[],
    )?)?;
    let item = list_first_change(workspace, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/approvals")?.as_u64(),
        Some(0)
    );
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/vetoed")?.as_bool(),
        Some(true)
    );
    Ok(())
}

// r[verify kiln.review.workbench_three_pane]
#[test]
fn list_projection_includes_ci_summary_variants_and_approval_summary()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "req-list-ci-1")?;
    // 1. No CI facts -> "none", approval_summary = 0/1, queue_position = null.
    let item = list_first_change(&workspace, &[])?;
    assert_eq!(crate::codereview::rpc::text(&item, "/ci_summary")?, "none");
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/approvals")?.as_u64(),
        Some(0)
    );
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/required")?.as_u64(),
        Some(1)
    );
    assert_eq!(
        crate::codereview::rpc::field(&item, "/approval_summary/vetoed")?.as_bool(),
        Some(false)
    );
    assert!(crate::codereview::rpc::field(&item, "/queue_position")?.is_null());
    assert!(crate::codereview::rpc::field(&item, "/queue_status")?.is_null());
    assert!(crate::codereview::rpc::field(&item, "/jj_stack")?.is_null());
    // 2. Partial or dirty runs never count as passing -> still "none".
    let mut partial = fixture.ci(&fixture.first, 1, true);
    partial.full_run = false;
    let mut dirty = fixture.ci(&fixture.first, 2, true);
    dirty.clean = false;
    assert_eq!(
        crate::codereview::rpc::text(
            &list_first_change(&workspace, &[partial, dirty])?,
            "/ci_summary"
        )?,
        "none"
    );
    // 3. Non-terminal run -> "unknown".
    let mut pending = fixture.ci(&fixture.first, 3, false);
    pending.terminal = false;
    assert_eq!(
        crate::codereview::rpc::text(&list_first_change(&workspace, &[pending])?, "/ci_summary")?,
        "unknown"
    );
    assert_untrusted_ci_summaries(&fixture, &workspace)?;
    // 6. Clean passing run -> "pass"; newer failing run supersedes -> "fail".
    let pass = fixture.ci(&fixture.first, 6, true);
    assert_eq!(
        crate::codereview::rpc::text(
            &list_first_change(&workspace, std::slice::from_ref(&pass))?,
            "/ci_summary"
        )?,
        "pass"
    );
    let fail = fixture.ci(&fixture.first, 7, false);
    assert_eq!(
        crate::codereview::rpc::text(
            &list_first_change(&workspace, &[pass, fail])?,
            "/ci_summary"
        )?,
        "fail"
    );
    assert_approval_summary_transitions(&workspace, &change)
}
