fn get_as(
    service: &kiln_fleet::api::Service,
    ip: std::net::IpAddr,
    path: &str,
    auth: &str,
) -> kiln_fleet::http::Response {
    service.handle(
        ip,
        &crate::support::bearer::authed_request("GET", path, None, Some(auth)),
    )
}

fn check_windows_routing(service: &kiln_fleet::api::Service, actors: &super::casebsteps::HcActors) {
    let shared_windows = get_as(service, actors.remote_ip, "/v1/windows", &actors.alice_auth);
    assert_eq!(shared_windows.status, 200, "{}", shared_windows.body);
    assert_eq!(
        shared_windows.body.get("connection"),
        Some(&serde_json::json!("all"))
    );
    assert_eq!(
        shared_windows.body.get("owner"),
        Some(&serde_json::json!("all"))
    );
    assert_eq!(
        shared_windows.body.pointer("/hosts/0/windows/0/pane_id"),
        Some(&serde_json::json!("t1a"))
    );

    let alice_windows = get_as(
        service,
        actors.remote_ip,
        "/v1/windows?connection=alice-local",
        &actors.alice_auth,
    );
    assert_eq!(alice_windows.status, 200, "{}", alice_windows.body);
    assert_eq!(
        alice_windows.body.get("connection"),
        Some(&serde_json::json!("alice-local"))
    );
    assert_eq!(
        alice_windows.body.get("owner"),
        Some(&serde_json::json!("alice@onix.dev"))
    );
    assert_eq!(
        alice_windows.body.pointer("/hosts/0/windows/0/pane_id"),
        Some(&serde_json::json!("t9a"))
    );
    assert_ne!(
        shared_windows.etag, alice_windows.etag,
        "ETag must differ per connection"
    );
    check_owner_and_cross_user_windows(service, actors);
}

fn check_owner_and_cross_user_windows(
    service: &kiln_fleet::api::Service,
    actors: &super::casebsteps::HcActors,
) {
    let owner_alice = get_as(
        service,
        actors.remote_ip,
        "/v1/windows?owner=alice@onix.dev",
        &actors.alice_auth,
    );
    assert_eq!(owner_alice.status, 200, "{}", owner_alice.body);
    assert_eq!(
        owner_alice.body.get("connection"),
        Some(&serde_json::json!("alice-local"))
    );

    let bob_win = get_as(
        service,
        actors.remote_ip,
        "/v1/windows?connection=alice-local",
        &actors.bob_auth,
    );
    assert_eq!(bob_win.status, 403, "{}", bob_win.body);
    assert_eq!(
        bob_win.body.get("code"),
        Some(&serde_json::json!("fleet_hc_connection_forbidden"))
    );

    let bob_owner = get_as(
        service,
        actors.remote_ip,
        "/v1/windows?owner=alice@onix.dev",
        &actors.bob_auth,
    );
    assert_eq!(bob_owner.status, 403, "{}", bob_owner.body);
}

fn check_send_stream_and_log(
    service: &kiln_fleet::api::Service,
    actors: &super::casebsteps::HcActors,
    alice_sock: &str,
    argv_log: &std::path::Path,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let send_path = format!("/v1/machines/{coord}/windows/t9a/send?connection=alice-local");
    let send_bob = service.handle(
        actors.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &send_path,
            Some(serde_json::json!({ "text": "echo secret\n" })),
            Some(&actors.bob_auth),
        ),
    );
    assert_eq!(send_bob.status, 403, "{}", send_bob.body);

    let send_alice = service.handle(
        actors.remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &send_path,
            Some(serde_json::json!({ "text": "echo hi\n" })),
            Some(&actors.alice_auth),
        ),
    );
    assert_eq!(send_alice.status, 200, "{}", send_alice.body);

    let stream_path = format!("/v1/machines/{coord}/windows/t9a/stream?connection=alice-local");
    let stream_bob = get_as(service, actors.remote_ip, &stream_path, &actors.bob_auth);
    assert_eq!(stream_bob.status, 403, "{}", stream_bob.body);
    let stream_alice = get_as(service, actors.remote_ip, &stream_path, &actors.alice_auth);
    assert_eq!(stream_alice.status, 200);

    let log_text = std::fs::read_to_string(argv_log)?;
    assert!(
        log_text.contains(&format!("SOCK={alice_sock} ARGS=send t9a echo hi")),
        "expected HERDR_SOCKET in send invocation log, got:\n{log_text}"
    );
    assert!(
        log_text.contains("SOCK=UNSET ARGS=ls --json"),
        "expected unset HERDR_SOCKET for shared all listing, got:\n{log_text}"
    );
    Ok(())
}

fn setup_herdr_backend(
    fixture: &crate::support::harness::Fixture,
    argv_log: &std::path::Path,
    alice_sock: &str,
) -> crate::support::harness::TestResult {
    let root = fixture.directory.path();
    let fake = crate::support::harness::executable(
        "hc-per-user",
        &format!(
            r#"#!/bin/sh
printf 'SOCK=%s ARGS=%s\n' "${{HERDR_SOCKET:-UNSET}}" "$*" >> "{argv}"
if [ "$1" = "ls" ]; then
  if [ "$HERDR_SOCKET" = "{alice_sock}" ]; then
    printf '%s\n' '{{"terminals":[{{"address":"t9a","name":"alice-shell","state":"live","where":"alice-ws/t1","cwd":"/home/alice"}}]}}'
  else
    printf '%s\n' '{{"machines":[{{"name":"saved-peer","state":"connected"}}],"terminals":[{{"address":"t1a","name":"shared-local","state":"live","where":"fleet/t1","cwd":"/tmp"}},{{"address":"saved-peer/t2b","name":"shared-peer","state":"live","where":"fleet/t2","cwd":"/tmp"}}]}}'
  fi
  exit 0
fi
if [ "$1" = "send" ] || [ "$1" = "keys" ] || [ "$1" = "interrupt" ]; then
  exit 0
fi
exit 0
"#,
            argv = argv_log.display(),
            alice_sock = alice_sock,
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

fn mint_hc_actors(
    service: &kiln_fleet::api::Service,
) -> crate::support::harness::TestResult<super::casebsteps::HcActors> {
    let (alice_auth, _) = crate::support::bearer::mint_scoped_token(
        service,
        "alice",
        "alice@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (bob_auth, _) = crate::support::bearer::mint_scoped_token(
        service,
        "bob",
        "bob@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (ro_auth, _) = crate::support::bearer::mint_scoped_token(
        service,
        "viewer",
        "viewer@onix.dev",
        "read_only",
        &["*"],
    )?;
    let (admin_auth, _) = crate::support::bearer::mint_scoped_token(
        service,
        "admin",
        "admin@onix.dev",
        "admin",
        &["*"],
    )?;
    Ok(super::casebsteps::HcActors {
        remote_ip: "203.0.113.88".parse()?,
        alice_auth,
        bob_auth,
        ro_auth,
        admin_auth,
    })
}

#[test]
fn per_user_hc_connections_isolation_routing_and_cas() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let argv_log = fixture.directory.path().join("hc-conn-argv.log");
    let alice_sock = "/run/user/1001/herdr-core/alice.sock";
    setup_herdr_backend(&fixture, &argv_log, alice_sock)?;
    let actors = mint_hc_actors(&fixture.service)?;

    let initial_rv =
        super::casebsteps::check_initial_and_negative_reg(&fixture.service, &actors, alice_sock)?;
    let rv_after_reg = super::casebsteps::check_register_and_visibility(
        &fixture.service,
        &actors,
        alice_sock,
        initial_rv,
    )?;
    check_windows_routing(&fixture.service, &actors);
    check_send_stream_and_log(&fixture.service, &actors, alice_sock, &argv_log)?;
    super::casebsteps::check_remove_flow(&fixture.service, &actors, initial_rv, rv_after_reg);
    Ok(())
}
