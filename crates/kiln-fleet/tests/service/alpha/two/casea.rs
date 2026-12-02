#[test]
fn work_rows_preserve_exact_native_source_references() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let profile = crate::support::harness::content('b')?;
    let ready = crate::support::harness::work(&"a".repeat(40), &profile, &["src"])?;
    let mut blocked = ready.clone();
    blocked.dependencies = vec![crate::support::harness::content('c')?];
    blocked.aliases = vec![kiln_impl_core::SourceRef {
        kind: kiln_impl_core::WorkSourceKind::CairnTask,
        source: kiln_types::ExternalRef::new("cairn", "task", "change/task-1")
            .map_err(|error| error.message)?,
        native_id: "change/task-1".into(),
        version: crate::support::harness::content('2')?,
    }];
    let mut store = fixture.service.store.open_coordinator()?;
    store.admit(&ready, None)?;
    store.admit(&blocked, None)?;

    let response = fixture.call(crate::support::harness::PEER, "GET", "/v1/work", None);
    assert_eq!(response.status, 200);
    let body = response.body;
    assert_eq!(body.pointer("/truncated"), Some(&serde_json::json!(false)));
    assert_eq!(
        body.pointer("/ranked/0/repository"),
        Some(&serde_json::json!(crate::support::harness::REPOSITORY))
    );
    assert_eq!(
        body.pointer("/blocked/0/repository"),
        Some(&serde_json::json!(crate::support::harness::REPOSITORY))
    );
    assert_eq!(
        body.pointer("/ranked/0/sources"),
        Some(&serde_json::json!([{
            "kind": "github_issue",
            "source": { "contract_version": 1, "provider_namespace": "github", "native_kind": "issue", "native_id": "onix/kiln#7" },
            "native_id": "onix/kiln#7",
            "version": "1".repeat(64),
        }]))
    );
    assert_eq!(
        body.pointer("/blocked/0/sources"),
        Some(&serde_json::json!([{
            "kind": "cairn_task",
            "source": { "contract_version": 1, "provider_namespace": "cairn", "native_kind": "task", "native_id": "change/task-1" },
            "native_id": "change/task-1",
            "version": "2".repeat(64),
        }]))
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.api] r[verify kiln.fleet.decisions]
fn operator_routes_refuse_other_machines() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let attempt = "a".repeat(64);
    let cancel = format!("/v1/attempts/{attempt}/cancel");
    let answer = format!("/v1/decisions/{attempt}/answer");
    let stop_body = serde_json::json!({ "reason": "stop" });
    let yes_body = serde_json::json!({ "text": "yes" });
    let response = fixture.call(peer, "POST", &cancel, Some(stop_body.clone()));
    assert_eq!(
        (
            response.status,
            crate::support::harness::text(&response.body, "/code")
        ),
        (403, "fleet_operator")
    );
    assert_eq!(
        fixture
            .call(peer, "POST", &answer, Some(yes_body.clone()))
            .status,
        403
    );
    assert_eq!(
        fixture.call(coord, "POST", &cancel, Some(stop_body)).status,
        404
    );
    assert_eq!(
        fixture.call(coord, "POST", &answer, Some(yes_body)).status,
        404
    );
    let handoff = format!("/v1/attempts/{attempt}/handoff");
    assert_eq!(
        fixture
            .call(
                peer,
                "POST",
                &handoff,
                Some(serde_json::json!({ "fence": 1, "commit": "abc123" }))
            )
            .status,
        400
    );
    assert_eq!(
        fixture
            .call(
                peer,
                "POST",
                &handoff,
                Some(serde_json::json!({ "fence": 1, "commit": "b".repeat(40) }))
            )
            .status,
        404
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.api.scenario.identity]
fn the_server_bounds_bodies_and_answers_json() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let server = crate::support::harness::serve(&fixture)?;
    let client = kiln_fleet::client::ApiClient::new(&server)?;
    let (status, body) = client.request("GET", "/v1/health", None)?;
    assert_eq!(
        (status, crate::support::harness::text(&body, "/machine")),
        (200, crate::support::harness::COORDINATOR)
    );
    let oversized = format!(
        "POST /v1/claims HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        kiln_fleet::http::MAX_BODY_BYTES + 1
    );
    assert!(
        crate::support::harness::raw(&server, oversized.as_bytes())?.starts_with("HTTP/1.1 413")
    );
    assert!(
        crate::support::harness::raw(&server, b"POST /v1/claims HTTP/1.1\r\n\r\n")?
            .starts_with("HTTP/1.1 411")
    );
    let (status, _) = client.request(
        "POST",
        "/v1/claims",
        Some(&crate::support::harness::claim_body(
            "OnixResearch/kiln src",
            "s",
        )),
    )?;
    assert_eq!(status, 201);
    Ok(())
}
