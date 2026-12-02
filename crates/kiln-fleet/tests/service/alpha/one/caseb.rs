const FAKE_HC_SCRIPT: &str = r##"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/hc-argv"
case "$*" in
  'ls --json')
    printf '%s\n' '{"hidden_finished":0,"machines":[{"name":"saved-peer","state":"connected"}],"terminals":[{"address":"t2p","agent":"omp","cwd":"/repo","state":"live","status":"working","turn":0,"where":"kiln / fleet"},{"address":"saved-peer/t5x","agent":"claude","cwd":"/srv/kiln","state":"live","status":"idle","turn":1,"where":"kiln / peer"}]}' ;;
  'get saved-peer/t5x --json')
    printf '%s\n' '{"address":"saved-peer/t5x","cols":100,"rows":36,"cwd":"/srv/kiln","foreground":{"name":"claude","cwd":"/srv/kiln/crates","pid":7},"labels":{"herdr.seen":"0","where":"kiln / peer"},"name":null,"state":"live","status":{"app":"claude","state":"working"},"title":"Peer terminal"}' ;;
  'read saved-peer/t5x --lines 2 --json')
    printf '%s\n' '{"complete":true,"how":"history","text":"first\n\u001b[32msecond\u001b[0m\nthird\n"}' ;;
  *) exit 2 ;;
esac
"##;

fn install_fake_hc(
    fixture: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    let root = fixture.directory.path();
    let fake = crate::support::harness::executable("kiln-fleet-hc", FAKE_HC_SCRIPT)?;
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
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

fn assert_hc_captures(
    fixture: &crate::support::harness::Fixture,
    remote_windows: &str,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let text_cap = fixture.call(
        coord,
        "POST",
        &format!("{remote_windows}/t5x/capture?lines=2"),
        Some(serde_json::json!({})),
    );
    assert_eq!(text_cap.status, 200);
    assert_eq!(
        crate::support::harness::text(&text_cap.body, "/window/pane_id"),
        "t5x"
    );
    assert_eq!(
        text_cap.body.pointer("/window/seen"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        crate::support::harness::text(&text_cap.body, "/text"),
        "second\nthird"
    );

    let ansi_cap = fixture.call(
        coord,
        "POST",
        &format!("{remote_windows}/t5x/capture?lines=2&format=ansi&source=visible"),
        Some(serde_json::json!({})),
    );
    assert_eq!(ansi_cap.status, 200);
    assert_eq!(
        ansi_cap.body.pointer("/columns"),
        Some(&serde_json::json!(100))
    );
    assert_eq!(ansi_cap.body.pointer("/rows"), Some(&serde_json::json!(36)));
    assert_eq!(
        crate::support::harness::text(&ansi_cap.body, "/ansi"),
        "\u{1b}[32msecond\u{1b}[0m\r\nthird"
    );

    let argv = std::fs::read_to_string(fixture.directory.path().join("hc-argv"))?;
    assert!(!argv.contains("--session"));
    assert!(!argv.contains("--machine"));
    Ok(())
}

#[test]
fn hc_windows_list_and_capture_support_alphanumeric_terminal_addresses()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let coord = crate::support::harness::COORDINATOR;
    let local_windows = format!("/v1/machines/{coord}/windows");
    let remote_windows = format!("/v1/machines/{}/windows", crate::support::harness::PEER);
    install_fake_hc(&fixture)?;

    let bad = fixture.call(
        coord,
        "POST",
        &format!("{remote_windows}/bad-id/capture?lines=2"),
        Some(serde_json::json!({})),
    );
    assert_eq!(bad.status, 400);
    assert_eq!(
        crate::support::harness::text(&bad.body, "/code"),
        "fleet_herdr_window_invalid"
    );
    assert!(!fixture.directory.path().join("hc-argv").exists());

    let local = fixture.call(coord, "GET", &local_windows, None);
    assert_eq!(local.status, 200);
    assert_eq!(
        crate::support::harness::text(&local.body, "/windows/0/pane_id"),
        "t2p"
    );
    assert_eq!(
        crate::support::harness::text(&local.body, "/windows/0/terminal_id"),
        "t2p"
    );

    let remote = fixture.call(coord, "GET", &remote_windows, None);
    assert_eq!(remote.status, 200);
    assert_eq!(
        crate::support::harness::text(&remote.body, "/windows/0/pane_id"),
        "t5x"
    );
    assert_eq!(
        crate::support::harness::text(&remote.body, "/windows/0/terminal_id"),
        "saved-peer/t5x"
    );

    assert_hc_captures(&fixture, &remote_windows)
}
