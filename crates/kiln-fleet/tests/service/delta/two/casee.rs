fn check_bulk_windows_and_cache(
    fixture: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    // 1. Bulk GET /v1/windows returns all hosts + ETag; repeated hit within TTL uses cache & returns 304 on If-None-Match.
    let bulk1 = fixture.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/windows",
        None,
    );
    assert_eq!(bulk1.status, 200, "{}", bulk1.body);
    let etag1 = bulk1
        .etag
        .as_deref()
        .map(str::to_owned)
        .ok_or("missing ETag on /v1/windows")?;
    let hosts = bulk1
        .body
        .get("hosts")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing hosts")?;
    assert_eq!(hosts.len(), 2);

    let mut req_304 = crate::support::harness::request("GET", "/v1/windows", None);
    req_304.if_none_match = Some(etag1);
    let bulk2 = fixture
        .service
        .route(crate::support::harness::COORDINATOR, &req_304, 1_000);
    assert_eq!(bulk2.status, 304);

    // Filtered ?machine=aspen3 returns single host; unknown machine returns 404.
    let single = fixture.call(
        crate::support::harness::COORDINATOR,
        "GET",
        &format!("/v1/windows?machine={}", crate::support::harness::PEER),
        None,
    );
    assert_eq!(single.status, 200, "{}", single.body);
    assert_eq!(
        single
            .body
            .get("hosts")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let unknown = fixture.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/windows?machine=missing-host",
        None,
    );
    assert_eq!(unknown.status, 404);
    Ok(())
}

fn install_herdr_backend(
    fixture: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    let root = fixture.directory.path();
    let fake = crate::support::harness::executable(
        "mu-hc",
        &format!(
            r#"#!/bin/sh
echo "$@" >> "{argv}"
if [ "$1" = "ls" ]; then
  cat <<'JSON'
{{"terminals":[
  {{"id":"t2p","name":"agent-a","state":"live","where":"ws1/t1","cwd":"/tmp"}},
  {{"id":"t5x","machine":"saved-peer","name":"agent-b","state":"live","where":"ws2/t1","cwd":"/tmp"}}
]}}
JSON
  exit 0
fi
if [ "$1" = "send" ]; then
  exit 0
fi
exit 0
"#,
            argv = root.join("mu-hc-argv").display()
        ),
    )?;
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "backend": "hc",
        "session": "fixture",
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": crate::support::harness::COORDINATOR, "worktree_root": root },
            { "label": crate::support::harness::PEER, "herdr_machine": "saved-peer", "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);
    Ok(())
}

fn setup_herdr_fixture(
    fixture: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult<super::caseesteps::Users> {
    install_herdr_backend(fixture)?;
    let (alice, _) = crate::support::bearer::mint_scoped_token(
        &fixture.service,
        "alice",
        "alice@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (bob, _) = crate::support::bearer::mint_scoped_token(
        &fixture.service,
        "bob",
        "bob@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (admin, _) = crate::support::bearer::mint_scoped_token(
        &fixture.service,
        "admin",
        "admin@onix.dev",
        "admin",
        &["*"],
    )?;
    Ok(super::caseesteps::Users {
        remote: "203.0.113.77".parse()?,
        alice,
        bob,
        admin,
    })
}

#[test]
fn multi_user_bulk_windows_pane_cache_floor_control_presence_and_stream_fallback()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let users = setup_herdr_fixture(&fixture)?;

    check_bulk_windows_and_cache(&fixture)?;
    super::caseesteps::check_floor_control(&fixture.service, &users);
    super::caseesteps::check_stream_observer_and_release(&fixture.service, &users);
    super::caseesteps::check_presence(&fixture.service, &users)
}
