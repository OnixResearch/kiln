const FAKE_HERDR_SCRIPT: &str = r##"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/herdr-argv"
case "$*" in
  '--session fixture pane list')
    printf '%s\n' '{"result":{"type":"pane_list","panes":[{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"w1:t1"}]}}' ;;
  '--machine saved-peer pane list')
    if [ -f "$HOME/unavailable" ]; then
      printf '%s\n' '{"error":{"code":"server_not_running","message":"private provider detail"}}' >&2
      exit 1
    fi
    if [ -f "$HOME/closed" ]; then
      printf '%s\n' '{"result":{"type":"pane_list","panes":[]}}'
      exit 0
    fi
    printf '%s\n' '{"result":{"type":"pane_list","panes":[{"pane_id":"w1:pA","workspace_id":"w1","tab_id":"w1:t1","terminal_title":"private title","agent":null}]}}' ;;
  '--machine saved-peer pane read w1:pA --source recent-unwrapped --lines 2 --format text')
    printf 'first\n\033[32msecond\033[0m\n<last>\n' ;;
  '--machine saved-peer pane layout --pane w1:pA')
    printf '%s\n' '{"result":{"type":"pane_layout","layout":{"panes":[{"pane_id":"w1:pA","rect":{"width":120,"height":40,"x":0,"y":0}}]}}}' ;;
  '--machine saved-peer pane read w1:pA --source visible --lines 2 --format ansi')
    printf '\033[31mred\033[0m\r\n\033]52;c;aGk=\007<script>x</script>\r\n\033[1mlast\033[0m\r\n' ;;
  '--machine saved-peer pane read w1:pA --source visible --lines 1000 --format ansi')
    printf '%070000d\r\n' 0 ;;
  *) exit 2 ;;
esac
"##;

fn install_fake_herdr(
    fixture: &crate::support::harness::Fixture,
) -> crate::support::harness::TestResult {
    let root = fixture.directory.path();
    let fake = crate::support::harness::executable("window-herdr", FAKE_HERDR_SCRIPT)?;
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake,
        "session": "fixture",
        "environment": { "home": root, "path": "/bin:/usr/bin" },
        "machines": [
            { "label": crate::support::harness::COORDINATOR, "worktree_root": root },
            { "label": crate::support::harness::PEER, "herdr_machine": "saved-peer", "worktree_root": root },
            { "label": "aspen1", "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);
    Ok(())
}

fn assert_refusals(
    fixture: &crate::support::harness::Fixture,
    remote_windows: &str,
    capture: &str,
    ansi: &str,
) {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    assert_eq!(
        fixture
            .call(peer, "POST", capture, Some(serde_json::json!({})))
            .status,
        403
    );
    assert_eq!(
        fixture
            .call(coord, "GET", "/v1/machines/unknown/windows", None)
            .status,
        404
    );
    let no_route = fixture.call(coord, "GET", "/v1/machines/aspen1/windows", None);
    assert_eq!(
        no_route.status, 503,
        "a remote label never falls back to Local"
    );
    let oversized = fixture.call(
        coord,
        "POST",
        &format!("{remote_windows}/w1:pA/capture?lines=1001"),
        Some(serde_json::json!({})),
    );
    assert_eq!(oversized.status, 400);
    let viewer_denied = fixture.call(peer, "POST", ansi, Some(serde_json::json!({})));
    assert_eq!(viewer_denied.status, 403, "viewing stays operator-only");
    for query in [
        "format=ansi",
        "source=visible",
        "format=ansi&source=recent-unwrapped",
        "format=html&source=visible",
        "format=ansi&source=visible&format=ansi",
        "lines=1001&format=ansi&source=visible",
    ] {
        let refused = fixture.call(
            coord,
            "POST",
            &format!("{remote_windows}/w1:pA/capture?{query}"),
            Some(serde_json::json!({})),
        );
        assert_eq!(refused.status, 400, "{query}");
    }
}

fn assert_captures(
    fixture: &crate::support::harness::Fixture,
    local_windows: &str,
    remote_windows: &str,
    capture: &str,
    ansi: &str,
) {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let windows = fixture.call(peer, "GET", remote_windows, None);
    assert_eq!(windows.status, 200);
    assert_eq!(
        windows.body,
        serde_json::json!({ "machine": peer, "windows": [
            { "pane_id": "w1:pA", "workspace_id": "w1", "tab_id": "w1:t1" },
        ] })
    );
    let wrong_host = fixture.call(
        coord,
        "POST",
        &format!("{local_windows}/w1:pA/capture"),
        Some(serde_json::json!({})),
    );
    assert_eq!(wrong_host.status, 404);
    let captured = fixture.call(coord, "POST", capture, Some(serde_json::json!({})));
    assert_eq!(captured.status, 200);
    assert_eq!(
        crate::support::harness::text(&captured.body, "/machine"),
        peer
    );
    assert_eq!(
        crate::support::harness::text(&captured.body, "/window/pane_id"),
        "w1:pA"
    );
    assert_eq!(
        crate::support::harness::text(&captured.body, "/text"),
        "second\n<last>"
    );
    assert_eq!(captured.body.get("line_count"), Some(&serde_json::json!(2)));
    assert_eq!(
        captured.body.get("truncated"),
        Some(&serde_json::json!(true))
    );

    let viewed = fixture.call(coord, "POST", ansi, Some(serde_json::json!({})));
    assert_eq!(viewed.status, 200);
    assert_eq!(
        crate::support::harness::text(&viewed.body, "/window/pane_id"),
        "w1:pA"
    );
    assert_eq!(
        crate::support::harness::text(&viewed.body, "/format"),
        "ansi"
    );
    assert_eq!(
        crate::support::harness::text(&viewed.body, "/source"),
        "visible"
    );
    assert_eq!(viewed.body.get("columns"), Some(&serde_json::json!(120)));
    assert_eq!(viewed.body.get("rows"), Some(&serde_json::json!(40)));
    assert_eq!(
        crate::support::harness::text(&viewed.body, "/ansi"),
        "\u{1b}]52;c;aGk=\u{7}<script>x</script>\r\n\u{1b}[1mlast\u{1b}[0m",
        "escapes and markup pass through as bounded terminal bytes"
    );
    assert_eq!(viewed.body.get("line_count"), Some(&serde_json::json!(2)));
    assert_eq!(viewed.body.get("truncated"), Some(&serde_json::json!(true)));
    assert!(viewed.body.get("text").is_none());
}

fn assert_stale_and_unavailable(
    fixture: &crate::support::harness::Fixture,
    remote_windows: &str,
    capture: &str,
    ansi: &str,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let root = fixture.directory.path();
    let bounded = fixture.call(
        coord,
        "POST",
        &format!("{remote_windows}/w1:pA/capture?lines=1000&format=ansi&source=visible"),
        Some(serde_json::json!({})),
    );
    assert_eq!(bounded.status, 200);
    assert_eq!(
        crate::support::harness::text(&bounded.body, "/ansi").len(),
        64 * 1_024
    );
    assert_eq!(
        bounded.body.get("truncated"),
        Some(&serde_json::json!(true))
    );

    std::fs::write(root.join("closed"), "")?;
    let stale = fixture.call(coord, "POST", capture, Some(serde_json::json!({})));
    assert_eq!(stale.status, 404);
    assert_eq!(
        crate::support::harness::text(&stale.body, "/code"),
        "fleet_herdr_window_unknown"
    );
    let stale_view = fixture.call(coord, "POST", ansi, Some(serde_json::json!({})));
    assert_eq!(stale_view.status, 404);
    assert_eq!(
        crate::support::harness::text(&stale_view.body, "/code"),
        "fleet_herdr_window_unknown"
    );
    let calls = std::fs::read_to_string(root.join("herdr-argv"))?;
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("pane read"))
            .count(),
        3,
        "a stale pane is never read"
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("pane layout"))
            .count(),
        2
    );
    std::fs::write(root.join("unavailable"), "")?;
    fixture.service.pane_cache().invalidate(peer);
    let unavailable = fixture.call(coord, "GET", remote_windows, None);
    assert_eq!(unavailable.status, 503);
    assert!(
        !unavailable
            .body
            .to_string()
            .contains("private provider detail")
    );
    Ok(())
}

#[test]
// r[verify kiln.sdlc.herdr_windows.scenario.operator]
fn herdr_windows_refuse_unconfigured_hosts_and_unobserved_panes()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let local_windows = format!(
        "/v1/machines/{}/windows",
        crate::support::harness::COORDINATOR
    );
    let remote_windows = format!("/v1/machines/{}/windows", crate::support::harness::PEER);
    let capture = format!("{remote_windows}/w1:pA/capture?lines=2");
    let ansi = format!("{remote_windows}/w1:pA/capture?lines=2&format=ansi&source=visible");
    assert_eq!(
        fixture
            .call(
                crate::support::harness::COORDINATOR,
                "GET",
                &local_windows,
                None
            )
            .status,
        503
    );
    install_fake_herdr(&fixture)?;
    assert_refusals(&fixture, &remote_windows, &capture, &ansi);
    assert!(
        !fixture.directory.path().join("herdr-argv").exists(),
        "refusals must not launch Herdr"
    );
    assert_captures(&fixture, &local_windows, &remote_windows, &capture, &ansi);
    assert_stale_and_unavailable(&fixture, &remote_windows, &capture, &ansi)
}
