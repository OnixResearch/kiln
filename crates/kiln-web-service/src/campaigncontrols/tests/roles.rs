fn duplicate_and_unknown(valid: serde_json::Value) -> [serde_json::Value; 2] {
    let mut duplicate = valid.clone();
    if let Some(grants) = duplicate
        .pointer_mut("/grants")
        .and_then(serde_json::Value::as_array_mut)
    {
        grants.push(super::support::grant(
            super::support::OPERATOR,
            serde_json::json!(["pause"]),
            serde_json::json!([]),
        ));
    }
    let mut unknown = valid;
    if let Some(grant) = unknown
        .pointer_mut("/grants/0")
        .and_then(serde_json::Value::as_object_mut)
    {
        grant.insert("owner".into(), serde_json::json!(true));
    }
    [duplicate, unknown]
}

#[test]
fn profile_admission_refuses_wildcards_duplicates_and_relative_paths() {
    let valid = serde_json::json!({
        "schema": super::super::PROFILE_SCHEMA,
        "campaign_database": "/var/lib/kiln/implementation.sqlite",
        "grants": [super::support::grant(
            super::support::OPERATOR,
            super::support::all_commands(),
            serde_json::json!(["maintainer"]),
        )],
        "definitions": [{"contract": "/etc/kiln/campaign.json", "delivery_route": "native_git"}],
    });
    let admit = |value: &serde_json::Value| {
        serde_json::from_value::<super::super::cfg::Profile>(value.clone())
            .map_err(|_| "malformed")
            .and_then(|profile| profile.admit())
    };
    assert_eq!(admit(&valid), Ok(()));
    let mutations = [
        (
            "/schema",
            serde_json::json!("kiln.web-campaign-controls.v0"),
        ),
        ("/campaign_database", serde_json::json!("relative.sqlite")),
        ("/grants", serde_json::json!([])),
        ("/grants/0/principal", serde_json::json!("*")),
        ("/grants/0/principal", serde_json::json!("two words")),
        ("/grants/0/campaigns", serde_json::json!([])),
        (
            "/grants/0/campaigns",
            serde_json::json!([super::support::CAMPAIGN, super::support::CAMPAIGN]),
        ),
        ("/grants/0/commands", serde_json::json!([])),
        ("/grants/0/commands", serde_json::json!(["pause", "pause"])),
        ("/grants/0/commands", serde_json::json!(["deploy"])),
        ("/grants/0/review_roles", serde_json::json!(["*"])),
        (
            "/definitions/0/contract",
            serde_json::json!("campaign.json"),
        ),
        ("/definitions/0/delivery_route", serde_json::json!("ftp")),
    ];
    let mut broken = Vec::with_capacity(mutations.len() + 2);
    for (pointer, replacement) in mutations {
        let mut value = valid.clone();
        super::support::set(&mut value, pointer, replacement);
        broken.push(value);
    }
    broken.extend(duplicate_and_unknown(valid));
    for value in broken {
        assert!(admit(&value).is_err(), "{value}");
    }
}

#[test]
// r[verify kiln.implementation.campaign.controls.scenario.roles]
fn viewers_read_workers_are_excluded_and_operators_see_only_granted_operations()
-> super::support::TestResult {
    let fixture = super::support::fixture(serde_json::json!([super::support::grant(
        super::support::OPERATOR,
        super::support::all_commands(),
        serde_json::json!(["maintainer"]),
    )]))?;
    assert_viewer_and_worker_inbox(&fixture.controls)?;
    assert_operator_and_outsider_inbox(&fixture.controls)?;
    let before = super::support::version(&fixture.database)?;
    for (principal, role, expected) in [
        (
            "local:viewer",
            crate::engine::Role::Viewer,
            "campaign_command_denied",
        ),
        (
            "local:worker",
            crate::engine::Role::Worker,
            "campaign_controls_forbidden",
        ),
        (
            "local:other",
            crate::engine::Role::Operator,
            "campaign_command_denied",
        ),
    ] {
        let (status, body, denial) = super::support::call(
            &fixture.controls,
            "POST",
            super::super::COMMANDS_ROUTE,
            &super::support::admission_command("pause", "pause-by-someone", before),
            (principal, role),
        )?;
        assert_eq!(
            (status, super::support::code(&body), denial),
            (403, Some(expected), Some(expected))
        );
    }
    assert_eq!(super::support::version(&fixture.database)?, before);
    Ok(())
}

fn assert_viewer_and_worker_inbox(controls: &super::super::Controls) -> super::support::TestResult {
    let (status, viewer) =
        super::support::inbox_as(controls, "local:viewer", crate::engine::Role::Viewer)?;
    assert_eq!(status, 200);
    assert_eq!(
        super::support::at(&viewer, "/operations"),
        &serde_json::json!([])
    );
    assert_eq!(super::support::at(&viewer, "/admission"), "open");
    let viewed = super::support::decision_entry(&viewer, 'e')?;
    assert_eq!(
        super::support::at(viewed, "/actions"),
        &serde_json::json!([])
    );
    assert_eq!(
        super::support::at(viewed, "/question"),
        "Approve the verified candidate?"
    );
    let (status, worker, denial) = super::support::call(
        controls,
        "GET",
        &format!(
            "{}?campaign={}",
            super::super::INBOX_ROUTE,
            super::support::CAMPAIGN
        ),
        &serde_json::Value::Null,
        ("local:worker", crate::engine::Role::Worker),
    )?;
    assert_eq!(
        (status, super::support::code(&worker), denial),
        (
            403,
            Some("campaign_controls_forbidden"),
            Some("campaign_controls_forbidden"),
        )
    );
    Ok(())
}

fn assert_operator_and_outsider_inbox(
    controls: &super::super::Controls,
) -> super::support::TestResult {
    let (_, operator) = super::support::inbox_as(
        controls,
        super::support::OPERATOR,
        crate::engine::Role::Operator,
    )?;
    assert_eq!(
        super::support::at(&operator, "/operations"),
        &serde_json::json!(["pause", "cancel", "resolve_decision"])
    );
    let review = super::support::decision_entry(&operator, 'e')?;
    for (pointer, expected) in [
        ("/state", serde_json::json!("outstanding")),
        ("/category", serde_json::json!("required_review")),
        ("/scope", serde_json::json!("current")),
        ("/actions", serde_json::json!(["resolve"])),
        ("/review_roles", serde_json::json!(["maintainer"])),
        ("/recommendation", serde_json::json!("approve")),
    ] {
        assert_eq!(super::support::at(review, pointer), &expected, "{pointer}");
    }
    let preference = super::support::decision_entry(&operator, 'f')?;
    assert_eq!(super::support::at(preference, "/state"), "unissued");
    assert_eq!(
        super::support::at(preference, "/actions"),
        &serde_json::json!([]),
        "the outstanding bound is full"
    );
    let (_, outsider) =
        super::support::inbox_as(controls, "local:other", crate::engine::Role::Operator)?;
    assert_eq!(
        super::support::at(&outsider, "/operations"),
        &serde_json::json!([])
    );
    Ok(())
}
