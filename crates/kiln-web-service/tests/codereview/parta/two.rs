fn assert_invalid_ci_rejections(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    success: &kiln_review_core::change_review::CiFact,
) -> crate::codereview::env::TestResult {
    assert_eq!(
        crate::codereview::rpc::post(
            workspace,
            &crate::codereview::rpc::update(
                "no-ci",
                change,
                serde_json::json!({"type": "prepare_submit"})
            )?,
            crate::codereview::env::CAROL,
            &[],
        )?
        .status,
        409
    );
    let mut forged = fixture.ci(&fixture.first, 1, true);
    forged.repository = "another-repository".into();
    assert_eq!(
        crate::codereview::rpc::post(
            workspace,
            &crate::codereview::rpc::update(
                "wrong-source",
                change,
                serde_json::json!({"type": "prepare_submit"}),
            )?,
            crate::codereview::env::CAROL,
            &[forged],
        )?
        .status,
        409
    );
    let failed = fixture.ci(&fixture.first, 2, false);
    assert_eq!(
        crate::codereview::rpc::post(
            workspace,
            &crate::codereview::rpc::update(
                "latest-failed",
                change,
                serde_json::json!({"type": "prepare_submit"}),
            )?,
            crate::codereview::env::CAROL,
            &[success.clone(), failed],
        )?
        .status,
        409
    );
    Ok(())
}

fn assert_stale_policy_rejected(
    fixture: &crate::codereview::env::Fixture,
    change: &serde_json::Value,
    candidate: &str,
    success: &kiln_review_core::change_review::CiFact,
) -> crate::codereview::env::TestResult {
    let mut altered = fixture.profile.clone();
    altered.policy.minimum_approvals = 2;
    altered
        .policy
        .eligible_reviewers
        .insert(crate::codereview::env::CAROL.into());
    let changed_policy = kiln_web_service::code_review::Workspace::new(Some(altered))?;
    assert_eq!(
        crate::codereview::rpc::post(
            &changed_policy,
            &crate::codereview::rpc::update(
                "policy-stale",
                change,
                serde_json::json!({"type": "submit", "candidate_id": candidate}),
            )?,
            crate::codereview::env::CAROL,
            std::slice::from_ref(success),
        )?
        .status,
        409
    );
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.base);
    Ok(())
}

#[test]
fn exact_ci_non_author_approval_policy_and_target_bind_submission()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::approved(&workspace, &fixture)?;
    let success = fixture.ci(&fixture.first, 1, true);
    assert_invalid_ci_rejections(&fixture, &workspace, &change, &success)?;
    let change = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "prepare",
            action: serde_json::json!({"type": "prepare_submit"}),
            actor: crate::codereview::env::CAROL,
            ci: std::slice::from_ref(&success),
        },
    )?;
    let candidate = crate::codereview::rpc::text(&change, "/candidate/id")?;
    assert_stale_policy_rejected(&fixture, &change, &candidate, &success)?;
    let submitted = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "submit",
            action: serde_json::json!({"type": "submit", "candidate_id": candidate}),
            actor: crate::codereview::env::CAROL,
            ci: std::slice::from_ref(&success),
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&submitted, "/state")?,
        "submitted"
    );
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.first);
    let restarted = fixture.workspace()?;
    assert_eq!(
        crate::codereview::rpc::field(
            &crate::codereview::rpc::detail(
                &restarted,
                &submitted,
                crate::codereview::env::BOB,
                &[success],
            )?,
            "/change/state",
        )?,
        "submitted"
    );
    Ok(())
}
