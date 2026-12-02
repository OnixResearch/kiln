fn configure_hc_controls_fixture(
    item: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    let root = item.directory.path();
    let fake = crate::support::harness::executable(
        "kiln-fleet-hc-controls",
        r##"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/hc-argv"
case "$*" in
  'ls --json')
    printf '%s\n' '{"hidden_finished":0,"machines":[{"name":"saved-peer","state":"connected"}],"terminals":[{"address":"t2p","agent":"omp","cwd":"/repo","state":"live"},{"address":"saved-peer/t5x","agent":"claude","cwd":"/srv/kiln","state":"live"}]}' ;;
  'send '*) exit 0 ;;
  'keys '*) exit 0 ;;
  'interrupt '*) exit 0 ;;
  *) exit 2 ;;
esac
"##,
    )
    .map_err(std::io::Error::other)?;
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": crate::support::harness::COORDINATOR, "worktree_root": root },
            { "label": crate::support::harness::PEER, "herdr_machine": "saved-peer", "worktree_root": root },
        ],
    });
    item.service.set_herdr(kiln_adapter_herdr::HerdrClient::new(
        kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
    )?);
    Ok(())
}

fn assert_hc_denied_and_invalid(
    item: &crate::support::harness::Fixture,
    remote_windows: &str,
    remote_ip: std::net::IpAddr,
    ro_auth: &str,
) {
    let peer_denied = item.call(
        crate::support::harness::PEER,
        "POST",
        &format!("{remote_windows}/t5x/send"),
        Some(serde_json::json!({ "text": "ls\n" })),
    );
    assert_eq!(peer_denied.status, 403);
    let ro_denied = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("{remote_windows}/t5x/keys"),
            Some(serde_json::json!({ "keys": ["ctrl+c"] })),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_denied.status, 403);

    for (path, body) in [
        (
            format!("{remote_windows}/t5x/send"),
            serde_json::json!({ "text": "" }),
        ),
        (
            format!("{remote_windows}/t5x/send"),
            serde_json::json!({ "text": "bad\0text" }),
        ),
        (
            format!("{remote_windows}/t5x/keys"),
            serde_json::json!({ "keys": [] }),
        ),
        (
            format!("{remote_windows}/t5x/keys"),
            serde_json::json!({ "keys": ["-rf"] }),
        ),
        (
            format!("{remote_windows}/bad-id/interrupt"),
            serde_json::json!({}),
        ),
    ] {
        let resp = item.call(
            crate::support::harness::COORDINATOR,
            "POST",
            &path,
            Some(body),
        );
        assert_eq!(resp.status, 400, "{path}: {}", resp.body);
    }
    assert!(!item.directory.path().join("hc-argv").exists());
}

fn assert_hc_send_and_keys(
    item: &crate::support::harness::Fixture,
    remote_windows: &str,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    let sent = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("{remote_windows}/t5x/send"),
            Some(serde_json::json!({ "text": "cargo test\n" })),
            Some(admin_auth),
        ),
    );
    assert_eq!(sent.status, 200, "{}", sent.body);
    assert_eq!(
        sent.body,
        serde_json::json!({
            "machine": crate::support::harness::PEER,
            "pane_id": "t5x",
            "sent": true
        })
    );

    let keyed = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("{remote_windows}/t5x/keys"),
            Some(serde_json::json!({ "keys": ["ctrl+c", "enter"] })),
            Some(admin_auth),
        ),
    );
    assert_eq!(keyed.status, 200, "{}", keyed.body);
    assert_eq!(
        keyed.body,
        serde_json::json!({
            "machine": crate::support::harness::PEER,
            "pane_id": "t5x",
            "keys": ["ctrl+c", "enter"]
        })
    );
}

fn assert_hc_send_keys_and_floor_control(
    item: &crate::support::harness::Fixture,
    remote_windows: &str,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
) {
    assert_hc_send_and_keys(item, remote_windows, remote_ip, admin_auth);

    let contested = item.call(
        crate::support::harness::COORDINATOR,
        "POST",
        &format!("{remote_windows}/t5x/interrupt"),
        Some(serde_json::json!({})),
    );
    assert_eq!(contested.status, 409, "{}", contested.body);
    assert_eq!(
        crate::support::harness::text(&contested.body, "/code"),
        "fleet_pane_control_conflict"
    );
    assert_eq!(
        crate::support::harness::text(&contested.body, "/holder"),
        "cockpit-admin"
    );

    let released = item.service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            &format!("{remote_windows}/t5x/control/release"),
            Some(serde_json::json!({})),
            Some(admin_auth),
        ),
    );
    assert_eq!(released.status, 200, "{}", released.body);

    let interrupted = item.call(
        crate::support::harness::COORDINATOR,
        "POST",
        &format!("{remote_windows}/t5x/interrupt"),
        Some(serde_json::json!({})),
    );
    assert_eq!(interrupted.status, 200, "{}", interrupted.body);
    assert_eq!(
        interrupted.body,
        serde_json::json!({
            "machine": crate::support::harness::PEER,
            "pane_id": "t5x",
            "interrupted": true
        })
    );
}

#[test]
fn hc_window_send_keys_and_interrupt_support_operator_and_admin_tokens_and_reject_invalid_inputs()
-> crate::support::harness::TestResult {
    let item = crate::support::harness::fixture()?;
    configure_hc_controls_fixture(&item)?;
    let remote_windows = format!("/v1/machines/{}/windows", crate::support::harness::PEER);
    let remote_ip: std::net::IpAddr = "203.0.113.42".parse()?;
    let admin_auth = crate::support::bearer::mint_token(
        &item.service,
        "cockpit-admin",
        "cockpit-admin",
        "admin",
    )?;
    let ro_auth =
        crate::support::bearer::mint_token(&item.service, "observer", "observer", "read_only")?;

    assert_hc_denied_and_invalid(&item, &remote_windows, remote_ip, &ro_auth);
    assert_hc_send_keys_and_floor_control(&item, &remote_windows, remote_ip, &admin_auth);

    let missing = item.call(
        crate::support::harness::COORDINATOR,
        "POST",
        &format!("{remote_windows}/t99z/interrupt"),
        Some(serde_json::json!({})),
    );
    assert_eq!(missing.status, 404, "{}", missing.body);
    assert_eq!(
        crate::support::harness::text(&missing.body, "/code"),
        "fleet_herdr_window_unknown"
    );

    let argv = std::fs::read_to_string(item.directory.path().join("hc-argv"))?;
    assert!(argv.contains("send saved-peer/t5x cargo test\n"));
    assert!(argv.contains("keys saved-peer/t5x ctrl+c enter"));
    assert!(argv.contains("interrupt saved-peer/t5x"));
    Ok(())
}
