fn write_contract(
    path: &std::path::Path,
    contract: &kiln_core::implementation::campaign::CampaignContract,
) -> super::support::TestResult {
    std::fs::write(path, serde_json::to_vec(contract)?)?;
    Ok(())
}

fn list_definitions(
    controls: &super::super::Controls,
    principal: &str,
    role: crate::engine::Role,
) -> Result<serde_json::Value, serde_json::Error> {
    let (status, body, _) = super::support::call(
        controls,
        "GET",
        super::super::DEFINITIONS_ROUTE,
        &serde_json::Value::Null,
        (principal, role),
    )?;
    assert_eq!(status, 200);
    Ok(body)
}

#[test]
// r[verify kiln.implementation.campaign.controls.scenario.start]
// r[verify kiln.implementation.campaign.controls.scenario.endpoints]
fn start_previews_bind_frozen_definitions_and_their_delivery_route() -> super::support::TestResult {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("campaign.sqlite");
    let _store = kiln_implementer::campaign::CampaignStore::open(&database)?;
    let previewed = directory.path().join("previewed.json");
    let unsupported = directory.path().join("unsupported.json");
    write_contract(
        &previewed,
        &super::support::contract(
            "previewed",
            kiln_core::implementation::campaign::CompletionGoal::NativeLifecycleComplete,
        )?,
    )?;
    write_contract(
        &unsupported,
        &super::support::contract(
            "unsupported",
            kiln_core::implementation::campaign::CompletionGoal::VerifiedPullRequest,
        )?,
    )?;
    let profile = super::support::write_profile(
        directory.path(),
        &database,
        serde_json::json!([super::support::grant(
            super::support::OPERATOR,
            super::support::all_commands(),
            serde_json::json!(["maintainer"]),
        )]),
        serde_json::json!([
            {"contract": previewed, "delivery_route": "native_git"},
            {"contract": unsupported, "delivery_route": "native_git"},
        ]),
    )?;
    let controls = super::super::Controls::new(&profile, Some(&database))?;
    let preview = list_definitions(
        &controls,
        super::support::OPERATOR,
        crate::engine::Role::Operator,
    )?;
    let ready = super::support::at(&preview, "/definitions/0");
    let refused = super::support::at(&preview, "/definitions/1");
    assert_preview_fields(&controls, &preview, ready, refused)?;
    assert_start_transitions(&controls, &unsupported, ready, refused)?;
    Ok(())
}

fn assert_preview_fields(
    controls: &super::super::Controls,
    preview: &serde_json::Value,
    ready: &serde_json::Value,
    refused: &serde_json::Value,
) -> super::support::TestResult {
    assert_eq!(
        super::support::at(preview, "/definitions/2"),
        &serde_json::Value::Null
    );
    for (pointer, expected) in [
        ("/campaign_id", serde_json::json!("previewed")),
        ("/can_start", serde_json::json!(true)),
        ("/delivery_route", serde_json::json!("native_git")),
        (
            "/offered_goals",
            serde_json::json!([
                "verified_candidate",
                "integrated_change",
                "native_lifecycle_complete"
            ]),
        ),
        (
            "/members/0/member",
            serde_json::json!(super::support::MEMBER),
        ),
        ("/members/0/goal_supported", serde_json::json!(true)),
        (
            "/members/0/prerequisite_inclusion",
            serde_json::json!(false),
        ),
        (
            "/members/0/repository_instructions",
            serde_json::json!(super::support::id('b')?),
        ),
        (
            "/members/0/required_checks",
            serde_json::json!(["acceptance"]),
        ),
        (
            "/members/0/required_reviews",
            serde_json::json!(["maintainer"]),
        ),
        (
            "/parent_budget_id",
            serde_json::json!(super::support::id('a')?),
        ),
    ] {
        assert_eq!(super::support::at(ready, pointer), &expected, "{pointer}");
    }
    assert_eq!(
        super::support::at(refused, "/members/0/goal_supported"),
        false
    );
    assert_eq!(
        super::support::at(refused, "/refusals"),
        &serde_json::json!(["endpoint_unsupported"])
    );
    let viewer_defs = list_definitions(controls, "local:viewer", crate::engine::Role::Viewer)?;
    assert_eq!(
        super::support::at(&viewer_defs, "/definitions/0/refusals"),
        &serde_json::json!(["start_not_granted"])
    );
    Ok(())
}

fn start_payload(request_id: &str, identity: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "command": "start",
        "request_id": request_id,
        "definition_identity": identity,
    })
}

fn assert_start_transitions(
    controls: &super::super::Controls,
    unsupported: &std::path::Path,
    ready: &serde_json::Value,
    refused: &serde_json::Value,
) -> super::support::TestResult {
    let (status, unsupported_start, _) = super::support::post(
        controls,
        &start_payload(
            "start-unsupported",
            super::support::at(refused, "/definition_identity"),
        ),
        super::support::OPERATOR,
    )?;
    assert_eq!(
        (status, super::support::code(&unsupported_start)),
        (409, Some("campaign_endpoint_unsupported"))
    );
    let started_body = start_payload(
        "start-previewed",
        super::support::at(ready, "/definition_identity"),
    );
    let (status, started, _) =
        super::support::post(controls, &started_body, super::support::OPERATOR)?;
    assert_eq!(
        (
            status,
            super::support::at(&started, "/store_version").as_u64(),
            super::support::at(&started, "/admission").as_str(),
        ),
        (200, Some(1), Some("open"))
    );
    assert_eq!(
        super::support::at(
            &super::support::post(controls, &started_body, super::support::OPERATOR)?.1,
            "/replayed"
        ),
        true
    );
    assert_start_conflicts(controls, unsupported, ready, refused)
}

fn assert_start_conflicts(
    controls: &super::super::Controls,
    unsupported: &std::path::Path,
    ready: &serde_json::Value,
    refused: &serde_json::Value,
) -> super::support::TestResult {
    let listed = list_definitions(
        controls,
        super::support::OPERATOR,
        crate::engine::Role::Operator,
    )?;
    assert_eq!(
        super::support::at(&listed, "/definitions/0/existing/same_selection"),
        true
    );
    assert_eq!(
        super::support::at(&listed, "/definitions/0/refusals"),
        &serde_json::json!(["campaign_exists"])
    );
    let (status, again, _) = super::support::post(
        controls,
        &start_payload(
            "start-previewed-again",
            super::support::at(ready, "/definition_identity"),
        ),
        super::support::OPERATOR,
    )?;
    assert_eq!(
        (status, super::support::code(&again)),
        (409, Some("campaign_exists"))
    );
    let mut widened = super::support::contract(
        "unsupported",
        kiln_core::implementation::campaign::CompletionGoal::VerifiedCandidate,
    )?;
    widened.revision = 2;
    write_contract(unsupported, &widened)?;
    let (status, changed, _) = super::support::post(
        controls,
        &start_payload(
            "start-stale-preview",
            super::support::at(refused, "/definition_identity"),
        ),
        super::support::OPERATOR,
    )?;
    assert_eq!(
        (status, super::support::code(&changed)),
        (409, Some("campaign_definition_changed"))
    );
    Ok(())
}
