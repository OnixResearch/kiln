#[test]
fn review_profile_admits_only_bounded_unique_agent_write_principals()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let mut profile = fixture.profile.clone();
    profile.agent_principals = vec![crate::codereview::env::BOB.into()];
    profile.admit()?;
    profile.agent_principals = Vec::new();
    profile.admit()?;
    profile.agent_principals = vec![
        crate::codereview::env::BOB.into(),
        crate::codereview::env::BOB.into(),
    ];
    assert!(profile.admit().is_err());
    profile.agent_principals = vec!["local:not-admitted".into()];
    assert!(profile.admit().is_err());
    profile.agent_principals = vec![String::new()];
    assert!(profile.admit().is_err());
    profile.agent_principals =
        std::iter::repeat_n(crate::codereview::env::BOB.into(), 129).collect();
    assert!(profile.admit().is_err());
    Ok(())
}

fn assert_agent_query_totals(
    workspace: &kiln_web_service::code_review::Workspace,
) -> crate::codereview::env::TestResult {
    let valid_cases = [
        ("/api/code-review?agent=with", 1),
        ("/api/code-review?agent=without", 1),
        ("/api/code-review?agent_harness=omp", 1),
        ("/api/code-review?agent_harness=other", 0),
        ("/api/code-review?agent_model=deepseek", 1),
        ("/api/code-review?agent_model=", 2),
        ("/api/code-review?agent_harness=", 2),
        ("/api/code-review?agent_model=other", 0),
    ];
    for (route, expected_total) in valid_cases {
        let resp = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
            workspace,
            route,
            crate::codereview::env::ALICE,
            &[],
        ))?;
        assert_eq!(
            crate::codereview::rpc::field(&resp, "/total")?,
            &serde_json::json!(expected_total),
            "{route}"
        );
    }
    let unicode_ok = format!("/api/code-review?agent_harness={}", "é".repeat(64));
    let resp = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        workspace,
        &unicode_ok,
        crate::codereview::env::ALICE,
        &[],
    ))?;
    assert_eq!(
        crate::codereview::rpc::field(&resp, "/total")?,
        &serde_json::json!(0)
    );
    Ok(())
}

fn assert_agent_query_rejections(workspace: &kiln_web_service::code_review::Workspace) {
    let long_harness = format!("/api/code-review?agent_harness={}", "x".repeat(129));
    let long_model = format!("/api/code-review?agent_model={}", "x".repeat(129));
    let long_unicode = format!("/api/code-review?agent_harness={}", "é".repeat(65));
    let invalid_routes = [
        "/api/code-review?agent=maybe",
        long_harness.as_str(),
        "/api/code-review?agent_harness=omp%20",
        "/api/code-review?agent_model=deepseek%20",
        long_model.as_str(),
        "/api/code-review?agent_harness=omp%07",
        "/api/code-review?agent_harness=omp%C2%85",
        "/api/code-review?agent_model=deepseek%07",
        "/api/code-review?agent_model=deepseek%C2%85",
        long_unicode.as_str(),
    ];
    for route in invalid_routes {
        assert_eq!(
            crate::codereview::rpc::get(workspace, route, crate::codereview::env::ALICE, &[])
                .status,
            400,
            "{route}"
        );
    }
}

fn assert_agent_saved_view_and_notifications(
    workspace: &kiln_web_service::code_review::Workspace,
) -> crate::codereview::env::TestResult {
    crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &crate::codereview::rpc::global(
            "agent-view",
            serde_json::json!({
                "type": "save_view",
                "name": "Agent model view",
                "query": {"kind": "all", "text": "", "status": null, "agent": true, "agent_harness": "omp", "agent_model": "deepseek"}
            }),
        ),
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    let snapshot = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        workspace,
        "/api/code-review",
        crate::codereview::env::ALICE,
        &[],
    ))?;
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/saved_views/0/query/agent_model")?,
        &serde_json::json!("deepseek")
    );
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/saved_views/0/query/agent_harness")?,
        &serde_json::json!("omp")
    );
    assert_eq!(
        crate::codereview::rpc::field(&snapshot, "/agent_principals")?,
        &serde_json::json!([crate::codereview::env::BOB])
    );
    assert!(
        crate::codereview::rpc::field(&snapshot, "/notifications")?
            .as_array()
            .ok_or("notifications array")?
            .iter()
            .any(|notification| {
                notification
                    .get("actor")
                    .and_then(serde_json::Value::as_str)
                    == Some(crate::codereview::env::BOB)
                    && notification
                        .get("agent")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            })
    );
    Ok(())
}

fn setup_agent_workspace() -> crate::codereview::env::TestResult<(
    crate::codereview::env::Fixture,
    kiln_web_service::code_review::Workspace,
    serde_json::Value,
)> {
    let mut fixture = crate::codereview::env::Fixture::new()?;
    fixture.profile.agent_principals = vec![crate::codereview::env::BOB.into()];
    fixture.profile.agent_metadata.insert(
        crate::codereview::env::BOB.into(),
        kiln_review_core::change_review::AgentIdentity {
            harness: "omp".into(),
            model: Some("deepseek".into()),
        },
    );
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "agent-create")?;
    let change = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "agent-reviewer",
            action: serde_json::json!({
                "type": "set_reviewer",
                "principal": crate::codereview::env::BOB,
                "role": "reviewer"
            }),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    let change = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "agent-approval",
            action: serde_json::json!({"type": "vote", "value": "approve"}),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    Ok((fixture, workspace, change))
}

#[test]
fn review_detail_marks_agent_votes() -> crate::codereview::env::TestResult {
    let (fixture, workspace, change) = setup_agent_workspace()?;
    let full =
        crate::codereview::rpc::detail(&workspace, &change, crate::codereview::env::ALICE, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&full, "/agent_votes")?,
        &serde_json::json!("advisory")
    );
    assert_eq!(
        crate::codereview::rpc::field(&full, "/change/agent_reviewers")?,
        &serde_json::json!([crate::codereview::env::BOB])
    );
    assert_eq!(
        crate::codereview::rpc::field(&full, "/change/agent_reviewer_metadata/0/harness")?,
        &serde_json::json!("omp")
    );
    let votes = crate::codereview::rpc::field(&change, "/votes")?
        .as_array()
        .ok_or("votes array")?;
    assert!(votes.iter().any(|vote| {
        vote.get("actor").and_then(serde_json::Value::as_str) == Some(crate::codereview::env::BOB)
            && vote.get("agent").and_then(serde_json::Value::as_bool) == Some(true)
    }));
    crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        &workspace,
        &crate::codereview::rpc::global(
            "agent-created",
            serde_json::json!({
                "type": "create",
                "commit": fixture.second,
                "target_ref": crate::codereview::env::MAIN,
                "title": "Agent change",
                "description": "",
                "wip": false
            }),
        ),
        crate::codereview::env::BOB,
        &[],
    )?)?;
    assert_agent_query_totals(&workspace)?;
    assert_agent_query_rejections(&workspace);
    assert_agent_saved_view_and_notifications(&workspace)
}
