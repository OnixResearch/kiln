//! Campaign projection and control inbox tests.

// r[verify kiln.implementation.campaign.independent_progress.scenario.projection]
#[test]
fn synthetic_campaign_proposes_independent_work_beside_member_holds() -> crate::app::Result {
    let root = tempfile::tempdir()?;
    let database = crate::state::camp::seed::run(root.path())?;
    let target = format!(
        "/api/implementation/campaigns?campaign={}",
        crate::state::camp::SELECTED_ID
    );
    let projection: serde_json::Value = serde_json::from_slice(
        &crate::state::camp::controls::response(&database, "GET", &target)?.body,
    )?;
    assert_eq!(
        projection.pointer("/next_action/operation"),
        Some(&serde_json::json!("code"))
    );
    assert_eq!(
        projection.pointer("/next_action/member"),
        Some(&serde_json::json!("synthetic-ready/*"))
    );
    assert_eq!(
        projection.get("selection_basis"),
        Some(&serde_json::json!("member_action"))
    );
    let members = projection
        .get("members")
        .and_then(serde_json::Value::as_array)
        .ok_or("projection has no members")?;
    assert_eq!(members.len(), 4);
    for member in members {
        let hold = member.get("selection_hold");
        if member.get("member") == Some(&serde_json::json!("synthetic-ready/*")) {
            assert!(hold.is_none_or(serde_json::Value::is_null));
        } else {
            let reason = hold.and_then(|value| value.get("reason"));
            assert!(reason.is_some_and(serde_json::Value::is_string), "{member}");
        }
    }
    Ok(())
}

fn read_control(
    controls: &kiln_web_service::campaign_controls::Controls,
    target: &str,
) -> crate::app::Result<serde_json::Value> {
    let result = controls.response(&kiln_web_service::campaign_controls::ControlRequest {
        method: "GET",
        target,
        body: b"",
        principal: crate::app::ACTOR,
        role: kiln_web_service::engine::Role::Operator,
        now_ms: 1,
    });
    assert_eq!(result.response.status, 200, "{target}");
    Ok(serde_json::from_slice(&result.response.body)?)
}

// r[verify kiln.implementation.campaign.controls.scenario.console]
#[test]
fn synthetic_controls_offer_answers_and_previews_without_moving_the_next_action()
-> crate::app::Result {
    let root = tempfile::tempdir()?;
    let database = crate::state::camp::seed::run(root.path())?;
    let controls = crate::state::camp::controls::build(root.path(), &database)?;
    let inbox = read_control(
        &controls,
        &format!(
            "/api/implementation/campaigns/inbox?campaign={}",
            crate::state::camp::SELECTED_ID
        ),
    )?;
    let decisions = inbox
        .pointer("/decisions")
        .and_then(serde_json::Value::as_array)
        .ok_or("inbox has no decisions")?;
    let states: Vec<_> = decisions
        .iter()
        .map(|decision| {
            (
                decision
                    .pointer("/state")
                    .and_then(serde_json::Value::as_str),
                decision.pointer("/actions").cloned(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            (Some("outstanding"), Some(serde_json::json!(["resolve"]))),
            (Some("outstanding"), Some(serde_json::json!(["resolve"]))),
            (Some("unissued"), Some(serde_json::json!([]))),
        ]
    );
    assert_eq!(
        inbox.pointer("/operations"),
        Some(&serde_json::json!(["pause", "cancel", "resolve_decision"]))
    );
    let definitions = read_control(&controls, "/api/implementation/campaign-definitions")?;
    assert_eq!(
        (
            definitions.pointer("/definitions/0/can_start"),
            definitions.pointer("/definitions/1/refusals"),
        ),
        (
            Some(&serde_json::Value::Bool(true)),
            Some(&serde_json::json!(["endpoint_unsupported"]))
        )
    );
    let target = format!(
        "/api/implementation/campaigns?campaign={}",
        crate::state::camp::SELECTED_ID
    );
    let projection: serde_json::Value = serde_json::from_slice(
        &crate::state::camp::controls::response(&database, "GET", &target)?.body,
    )?;
    assert_eq!(
        projection.pointer("/next_action/member"),
        Some(&serde_json::json!("synthetic-ready/*"))
    );
    Ok(())
}
