fn assert_denied_cases(
    controls: &super::super::Controls,
    cases: &[(&str, &str, &serde_json::Value, u16, &str)],
) -> super::support::TestResult {
    for &(method, target, body, status, expected) in cases {
        let (actual, value, _) = super::support::call(
            controls,
            method,
            target,
            body,
            (super::support::OPERATOR, crate::engine::Role::Operator),
        )?;
        assert_eq!(
            (actual, super::support::code(&value)),
            (status, Some(expected)),
            "{method} {target}"
        );
    }
    Ok(())
}

fn assert_invalid_bodies_and_paths(
    controls: &super::super::Controls,
    inbox: &str,
    absent: &str,
    pause: &serde_json::Value,
) -> super::support::TestResult {
    let mut unknown_field = pause.clone();
    if let Some(body) = unknown_field.as_object_mut() {
        body.insert("database".into(), serde_json::json!("/tmp/other.sqlite"));
    }
    let null = serde_json::Value::Null;
    let empty_obj = serde_json::json!({});
    let short_pause = super::support::admission_command("pause", "short", 1);
    assert_denied_cases(
        controls,
        &[
            ("GET", inbox, &empty_obj, 400, "unexpected_body"),
            (
                "POST",
                super::super::COMMANDS_ROUTE,
                &unknown_field,
                400,
                "campaign_command_invalid",
            ),
            (
                "POST",
                super::super::COMMANDS_ROUTE,
                &short_pause,
                400,
                "campaign_command_invalid",
            ),
            (
                "GET",
                "/api/implementation/campaigns/other",
                &null,
                404,
                "route_missing",
            ),
            ("GET", absent, &null, 404, "campaign_not_found"),
        ],
    )
}

fn assert_method_and_query_denials(
    controls: &super::super::Controls,
    inbox: &str,
    pause: &serde_json::Value,
) -> super::support::TestResult {
    let repeated = format!(
        "{}?campaign={}&campaign=x",
        super::super::INBOX_ROUTE,
        super::support::CAMPAIGN
    );
    let queried = format!("{}?all=1", super::super::DEFINITIONS_ROUTE);
    let null = serde_json::Value::Null;
    assert_denied_cases(
        controls,
        &[
            (
                "GET",
                super::super::COMMANDS_ROUTE,
                &null,
                405,
                "campaign_controls_method_denied",
            ),
            (
                "POST",
                super::super::DEFINITIONS_ROUTE,
                pause,
                405,
                "campaign_controls_method_denied",
            ),
            ("POST", inbox, pause, 405, "campaign_controls_method_denied"),
            (
                "GET",
                super::super::INBOX_ROUTE,
                &null,
                400,
                "campaign_controls_query_invalid",
            ),
            (
                "GET",
                repeated.as_str(),
                &null,
                400,
                "campaign_controls_query_invalid",
            ),
            (
                "GET",
                queried.as_str(),
                &null,
                400,
                "campaign_controls_query_invalid",
            ),
        ],
    )
}

#[test]
fn routes_admit_only_their_method_query_and_body() -> super::support::TestResult {
    let fixture = super::support::fixture(serde_json::json!([super::support::grant(
        super::support::OPERATOR,
        super::support::all_commands(),
        serde_json::json!([]),
    )]))?;
    let inbox = format!(
        "{}?campaign={}",
        super::super::INBOX_ROUTE,
        super::support::CAMPAIGN
    );
    let absent = format!("{}?campaign=absent", super::super::INBOX_ROUTE);
    let pause = super::support::admission_command(
        "pause",
        "route-check-0001",
        super::support::version(&fixture.database)?,
    );
    assert_method_and_query_denials(&fixture.controls, &inbox, &pause)?;
    assert_invalid_bodies_and_paths(&fixture.controls, &inbox, &absent, &pause)?;
    let elsewhere = fixture.directory.path().join("elsewhere.sqlite");
    let _other = kiln_implementer::campaign::CampaignStore::open(&elsewhere)?;
    assert!(super::super::Controls::new(&fixture.profile, Some(&elsewhere)).is_err());
    assert!(super::super::Controls::new(&fixture.profile, None).is_err());
    Ok(())
}
