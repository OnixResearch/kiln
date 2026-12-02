fn lookup_ok() -> kiln_provider_api::PortResult<Vec<u8>> {
    super::doubles::json_port_ok(&serde_json::json!({
        "data": {
            "issue": {
                "id": "uuid-eng-777",
                "identifier": "ENG-777",
                "labelIds": [],
                "team": {
                    "states": {
                        "nodes": [
                            { "id": "st-todo", "name": "Todo" },
                            { "id": "st-prog", "name": "In Progress" },
                            { "id": "st-rev", "name": "In Review" }
                        ]
                    }
                }
            }
        }
    }))
}

fn update_ok() -> kiln_provider_api::PortResult<Vec<u8>> {
    super::doubles::json_port_ok(&serde_json::json!({
        "data": {
            "issueUpdate": {
                "success": true,
                "issue": { "id": "uuid-eng-777", "identifier": "ENG-777" }
            }
        }
    }))
}

fn comment_ok(id: &str) -> kiln_provider_api::PortResult<Vec<u8>> {
    super::doubles::json_port_ok(&serde_json::json!({
        "data": { "commentCreate": { "success": true, "comment": { "id": id } } }
    }))
}

fn build_mirror_fixture() -> crate::support::harness::TestResult<(
    crate::support::harness::Fixture,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
)> {
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let transport = super::doubles::ScriptedTransport {
        responses: std::sync::Mutex::new(vec![
            lookup_ok(),
            update_ok(),
            comment_ok("c-grant"),
            lookup_ok(),
            comment_ok("c-renew"),
            Err(kiln_provider_api::PortFailure::Unknown(
                kiln_provider_api::InfrastructureFailure {
                    code: "linear_rate_limited".to_owned(),
                    message: "HTTP 429".to_owned(),
                },
            )),
        ]),
        requests: std::sync::Arc::clone(&requests),
    };
    let mirror_cfg = kiln_adapter_linear::mirror::LinearMirrorConfig {
        enabled: true,
        endpoint: Some("http://127.0.0.1:18080/graphql".to_owned()),
        secret_file: Some(std::path::PathBuf::from("/run/secrets/linear-api-key")),
        timeout_ms: 5_000,
        in_progress_state: Some("In Progress".to_owned()),
        in_review_state: Some("In Review".to_owned()),
        todo_state: Some("Todo".to_owned()),
        claim_label_id: Some("lbl-claimed".to_owned()),
        team_keys: std::collections::BTreeSet::from(["ENG".to_owned()]),
    };
    let mirror = std::sync::Arc::new(
        kiln_adapter_linear::mirror::LinearClaimMirror::with_transport(
            mirror_cfg,
            Box::new(transport),
        ),
    );

    let mut fixture = crate::support::harness::fixture()?;
    let service = std::sync::Arc::try_unwrap(fixture.service)
        .map_err(|_| "fixture service unexpectedly shared")?
        .with_linear_mirror(Some(mirror));
    fixture.service = std::sync::Arc::new(service);
    Ok((fixture, requests))
}

fn grant_and_renew_claim(
    service: &kiln_fleet::api::Service,
) -> crate::support::harness::TestResult<(String, u64)> {
    let grant = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": format!("{} src", crate::support::harness::REPOSITORY),
                "tool": "antigravity",
                "session": "sess-linear-1",
                "purpose": "ENG-777 implement linear intake",
                "lease_minutes": 30
            })),
        ),
        1_000_000,
    );
    assert_eq!(grant.status, 201, "{}", grant.body);
    let claim_id = crate::support::harness::text(&grant.body, "/claim/identity").to_owned();
    let fence = grant
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing fence")?;

    // Renew with identical TTL -> 200, zero extra GraphQL calls.
    let noop = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{claim_id}/renew"),
            Some(serde_json::json!({ "fence": fence, "lease_minutes": 30 })),
        ),
        1_000_000,
    );
    assert_eq!(noop.status, 200, "{}", noop.body);
    let fence_2 = noop
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing fence 2")?;

    // Renew with extended TTL (+10 minutes later) -> 200 and mirrored!
    let real = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{claim_id}/renew"),
            Some(serde_json::json!({ "fence": fence_2, "lease_minutes": 30 })),
        ),
        1_600_000,
    );
    assert_eq!(real.status, 200, "{}", real.body);
    let fence_3 = real
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing fence 3")?;
    Ok((claim_id, fence_3))
}

fn check_release_and_graphql_log(
    service: &kiln_fleet::api::Service,
    claim_id: &str,
    fence_3: u64,
    requests: &std::sync::Mutex<Vec<serde_json::Value>>,
) -> crate::support::harness::TestResult {
    let release = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/claims/{claim_id}/release"),
            Some(serde_json::json!({ "fence": fence_3, "note": "done" })),
        ),
        1_700_000,
    );
    assert_eq!(release.status, 200, "{}", release.body);
    assert_eq!(
        crate::support::harness::text(&release.body, "/outcome"),
        "released"
    );

    // 3 (grant) + 0 (identical TTL renew) + 2 (real renew) + 1 (failed release lookup) = 6.
    let sent = requests.lock().map_err(|_| "requests lock poisoned")?;
    assert_eq!(sent.len(), 6, "unexpected GraphQL call count: {sent:?}");
    assert_eq!(
        sent.get(1)
            .and_then(|v| v.pointer("/variables/input/stateId")),
        Some(&serde_json::json!("st-prog"))
    );
    assert_eq!(
        sent.get(1)
            .and_then(|v| v.pointer("/variables/input/labelIds")),
        Some(&serde_json::json!(["lbl-claimed"]))
    );
    Ok(())
}

#[test]
fn linear_work_items_list_cleanly_and_live_claim_mirror_isolates_failures()
-> crate::support::harness::TestResult {
    let (fixture, requests) = build_mirror_fixture()?;

    let profile = crate::support::harness::content('b')?;
    let mut linear_work = crate::support::harness::work(&"a".repeat(40), &profile, &["src"])?;
    linear_work.title = "ENG-777: Wire Linear claim mirror".to_owned();
    linear_work.aliases = vec![kiln_impl_core::SourceRef {
        kind: kiln_impl_core::WorkSourceKind::LinearIssue,
        source: kiln_types::ExternalRef::new("linear", "issue", "ENG-777")
            .map_err(|error| error.message)?,
        native_id: "ENG-777".to_owned(),
        version: crate::support::harness::content('7')?,
    }];
    let mut store = fixture.service.store.open_coordinator()?;
    store.admit(&linear_work, None)?;
    drop(store);

    let work_resp = fixture.call(crate::support::harness::PEER, "GET", "/v1/work", None);
    assert_eq!(work_resp.status, 200);
    assert_eq!(
        work_resp.body.pointer("/ranked/0/source_kind"),
        Some(&serde_json::json!("linear_issue"))
    );
    assert_eq!(
        work_resp.body.pointer("/ranked/0/sources/0/kind"),
        Some(&serde_json::json!("linear_issue"))
    );
    assert_eq!(
        work_resp.body.pointer("/ranked/0/sources/0/native_id"),
        Some(&serde_json::json!("ENG-777"))
    );

    let (claim_id, fence_3) = grant_and_renew_claim(&fixture.service)?;
    check_release_and_graphql_log(&fixture.service, &claim_id, fence_3, &requests)
}
