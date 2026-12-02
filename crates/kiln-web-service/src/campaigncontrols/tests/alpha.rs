#[test]
// r[verify kiln.implementation.campaign.controls.scenario.replay]
// r[verify kiln.implementation.campaign.controls.scenario.conflict]
fn commands_apply_once_conflicts_change_nothing_and_grants_are_reread() -> super::support::TestResult
{
    let fixture = super::support::fixture(serde_json::json!([super::support::grant(
        super::support::OPERATOR,
        serde_json::json!(["pause", "continue"]),
        serde_json::json!([]),
    )]))?;
    let current = super::support::version(&fixture.database)?;
    let pause = super::support::admission_command("pause", "console-pause-0001", current);
    assert_initial_pause_and_conflicts(&fixture, &pause, current)?;
    assert_expiring_and_restarted_grants(&fixture, &pause, current)?;
    Ok(())
}

fn assert_initial_pause_and_conflicts(
    fixture: &super::support::Fixture,
    pause: &serde_json::Value,
    current: u64,
) -> super::support::TestResult {
    let (status, first, _) =
        super::support::post(&fixture.controls, pause, super::support::OPERATOR)?;
    assert_eq!(status, 200);
    assert_eq!(
        (
            super::support::at(&first, "/replayed").as_bool(),
            super::support::at(&first, "/admission").as_str(),
            super::support::at(&first, "/store_version").as_u64(),
            super::support::at(&first, "/actor").as_str(),
        ),
        (
            Some(false),
            Some("paused"),
            Some(current + 1),
            Some(super::support::OPERATOR)
        )
    );
    let (status, replayed, _) =
        super::support::post(&fixture.controls, pause, super::support::OPERATOR)?;
    assert_eq!(status, 200);
    assert_eq!(super::support::at(&replayed, "/replayed"), true);
    assert_eq!(
        super::support::at(&replayed, "/store_version"),
        super::support::at(&first, "/store_version")
    );
    assert_eq!(super::support::version(&fixture.database)?, current + 1);

    for (body, expected) in [
        (
            super::support::admission_command("continue", "console-continue-stale", current),
            "campaign_version_conflict",
        ),
        (
            super::support::admission_command("continue", "console-pause-0001", current + 1),
            "campaign_request_conflict",
        ),
    ] {
        let (status, refused, _) =
            super::support::post(&fixture.controls, &body, super::support::OPERATOR)?;
        assert_eq!(
            (status, super::support::code(&refused)),
            (409, Some(expected))
        );
    }
    let (status, narrowed, denial) = super::support::post(
        &fixture.controls,
        &super::support::admission_command("cancel", "console-cancel-0001", current + 1),
        super::support::OPERATOR,
    )?;
    assert_eq!(
        (status, super::support::code(&narrowed), denial),
        (
            403,
            Some("campaign_command_denied"),
            Some("campaign_command_denied")
        )
    );
    assert_eq!(super::support::version(&fixture.database)?, current + 1);
    Ok(())
}

fn assert_expiring_and_restarted_grants(
    fixture: &super::support::Fixture,
    pause: &serde_json::Value,
    current: u64,
) -> super::support::TestResult {
    let mut expiring = super::support::grant(
        super::support::OPERATOR,
        serde_json::json!(["pause", "continue"]),
        serde_json::json!([]),
    );
    if let Some(grant) = expiring.as_object_mut() {
        grant.insert(
            "not_after_ms".into(),
            serde_json::json!(super::support::NOW_MS),
        );
    }
    super::support::write_profile(
        fixture.directory.path(),
        &fixture.database,
        serde_json::json!([expiring]),
        serde_json::json!([]),
    )?;
    let resume =
        super::support::admission_command("continue", "console-continue-0001", current + 1);
    assert_eq!(
        super::support::post(&fixture.controls, &resume, super::support::OPERATOR)?.0,
        403
    );
    super::support::write_profile(
        fixture.directory.path(),
        &fixture.database,
        serde_json::json!([super::support::grant(
            "local:other",
            serde_json::json!(["continue"]),
            serde_json::json!([]),
        )]),
        serde_json::json!([]),
    )?;
    assert_eq!(
        super::support::post(&fixture.controls, &resume, super::support::OPERATOR)?.0,
        403
    );
    assert_eq!(super::support::version(&fixture.database)?, current + 1);

    super::support::write_profile(
        fixture.directory.path(),
        &fixture.database,
        serde_json::json!([super::support::grant(
            super::support::OPERATOR,
            serde_json::json!(["pause", "continue"]),
            serde_json::json!([]),
        )]),
        serde_json::json!([]),
    )?;
    let restarted = super::super::Controls::new(&fixture.profile, Some(&fixture.database))?;
    let (status, after_restart, _) =
        super::support::post(&restarted, pause, super::support::OPERATOR)?;
    assert_eq!(
        (
            status,
            super::support::at(&after_restart, "/replayed").as_bool()
        ),
        (200, Some(true))
    );
    std::fs::remove_file(&fixture.profile)?;
    let (status, unavailable, _) =
        super::support::post(&restarted, &resume, super::support::OPERATOR)?;
    assert_eq!(
        (status, super::support::code(&unavailable)),
        (503, Some("campaign_controls_unavailable"))
    );
    Ok(())
}

#[test]
// r[verify kiln.implementation.campaign.controls.scenario.decisions]
fn required_review_answers_need_a_review_role_and_the_current_scope() -> super::support::TestResult
{
    let fixture = super::support::fixture(serde_json::json!([
        super::support::grant(
            super::support::OPERATOR,
            super::support::all_commands(),
            serde_json::json!(["maintainer"]),
        ),
        super::support::grant(
            "local:delegate",
            super::support::all_commands(),
            serde_json::json!(["other-role"]),
        ),
    ]))?;
    let current = super::support::version(&fixture.database)?;
    let (status, _, denial) = super::support::post(
        &fixture.controls,
        &super::support::answer("delegate-answer-1", current, 'e')?,
        "local:delegate",
    )?;
    assert_eq!((status, denial), (403, Some("campaign_command_denied")));
    let (_, delegate_view) = super::support::inbox_as(
        &fixture.controls,
        "local:delegate",
        crate::engine::Role::Operator,
    )?;
    assert_eq!(
        super::support::at(
            super::support::decision_entry(&delegate_view, 'e')?,
            "/actions"
        ),
        &serde_json::json!([])
    );
    assert_scope_staleness_and_resolution(&fixture, current)?;
    Ok(())
}

fn assert_scope_staleness_and_resolution(
    fixture: &super::support::Fixture,
    current: u64,
) -> super::support::TestResult {
    let mut store = kiln_implementer::campaign::CampaignStore::open(&fixture.database)?;
    store.observe(
        super::support::CAMPAIGN,
        current,
        super::support::verified('d')?,
    )?;
    let superseded = super::support::version(&fixture.database)?;
    let (_, changed) = super::support::inbox_as(
        &fixture.controls,
        super::support::OPERATOR,
        crate::engine::Role::Operator,
    )?;
    let stale_review = super::support::decision_entry(&changed, 'e')?;
    assert_eq!(super::support::at(stale_review, "/scope"), "changed");
    assert_eq!(
        super::support::at(stale_review, "/actions"),
        &serde_json::json!([])
    );
    let (status, stale, _) = super::support::post(
        &fixture.controls,
        &super::support::answer("operator-answer-stale", superseded, 'e')?,
        super::support::OPERATOR,
    )?;
    assert_eq!(
        (status, super::support::code(&stale)),
        (409, Some("campaign_decision_scope_changed"))
    );
    store.observe(
        super::support::CAMPAIGN,
        superseded,
        super::support::verified('c')?,
    )?;
    assert_final_decision_resolution(fixture)
}

fn assert_final_decision_resolution(
    fixture: &super::support::Fixture,
) -> super::support::TestResult {
    let (status, other, _) = super::support::post(
        &fixture.controls,
        &super::support::answer(
            "operator-answer-other",
            super::support::version(&fixture.database)?,
            'f',
        )?,
        super::support::OPERATOR,
    )?;
    assert_eq!(
        (status, super::support::code(&other)),
        (409, Some("campaign_decision_stale"))
    );
    let (status, resolved, _) = super::support::post(
        &fixture.controls,
        &super::support::answer(
            "operator-answer-1",
            super::support::version(&fixture.database)?,
            'e',
        )?,
        super::support::OPERATOR,
    )?;
    assert_eq!(status, 200);
    assert_eq!(super::support::at(&resolved, "/decision/state"), "resolved");
    let (_, after) = super::support::inbox_as(
        &fixture.controls,
        super::support::OPERATOR,
        crate::engine::Role::Operator,
    )?;
    let review = super::support::decision_entry(&after, 'e')?;
    assert_eq!(
        (
            super::support::at(review, "/state").as_str(),
            super::support::at(review, "/resolved_answer").as_str(),
        ),
        (Some("resolved"), Some("approve"))
    );
    assert_eq!(
        super::support::at(super::support::decision_entry(&after, 'f')?, "/actions"),
        &serde_json::json!(["issue"])
    );
    Ok(())
}
