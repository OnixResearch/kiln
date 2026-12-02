use std::io::Write as _;

#[test]
fn usage_errors_exit_two() -> crate::fixture::TestResult {
    let repeated = "a".repeat(64);
    for arguments in [
        &[][..],
        &["frobnicate"][..],
        &["claims"][..],
        &["claims", "--server"][..],
        &["claims", "--server", "ftp://x:1"][..],
        &[
            "claim",
            "--scope",
            "a/b c",
            "--server",
            "http://127.0.0.1:1",
        ][..],
        &[
            "renew",
            "--claim",
            "short",
            "--fence",
            "1",
            "--server",
            "http://127.0.0.1:1",
        ][..],
        &[
            "handoff",
            "--attempt",
            &repeated,
            "--fence",
            "x",
            "--commit",
            "c",
            "--server",
            "http://127.0.0.1:1",
        ][..],
        &["check-config"][..],
        &["claims", "--bogus", "1"][..],
    ] {
        let output = crate::fixture::kiln_fleet(arguments)?;
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(crate::fixture::json(&output.stderr)?.get("error").is_some());
    }
    assert_eq!(
        crate::fixture::kiln_fleet(&["--help"])?.status.code(),
        Some(0)
    );
    Ok(())
}

#[test]
fn check_config_accepts_the_positive_export_and_refuses_others() -> crate::fixture::TestResult {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fleet.json");
    let fixture = fixture.to_string_lossy().into_owned();
    let accepted = crate::fixture::kiln_fleet(&["check-config", "--config", &fixture])?;
    assert_eq!(accepted.status.code(), Some(0));
    assert_eq!(
        crate::fixture::json(&accepted.stdout)?.get("valid"),
        Some(&serde_json::Value::Bool(true))
    );
    let directory = tempfile::tempdir()?;
    let bad = directory.path().join("bad.json");
    std::fs::write(&bad, br#"{"schema":"kiln.fleet.v1"}"#)?;
    let refused =
        crate::fixture::kiln_fleet(&["check-config", "--config", &bad.to_string_lossy()])?;
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        crate::fixture::json(&refused.stderr)?.get("valid"),
        Some(&serde_json::Value::Bool(false))
    );
    Ok(())
}

fn check_status_and_watch(server: &str) -> crate::fixture::TestResult {
    let status = crate::fixture::kiln_fleet(&["status", "--server", server])?;
    assert_eq!(status.status.code(), Some(0));
    assert_eq!(
        crate::fixture::json(&status.stdout)?.get("claims"),
        Some(&serde_json::Value::from(1))
    );
    let waybar = crate::fixture::kiln_fleet(&["status", "--format", "waybar", "--server", server])?;
    assert_eq!(waybar.status.code(), Some(0));
    assert!(
        crate::fixture::json(&waybar.stdout)?
            .get("text")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|text| text.contains("C1"))
    );
    let tmux = crate::fixture::kiln_fleet(&["status", "--format", "tmux", "--server", server])?;
    assert_eq!(tmux.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&tmux.stdout).contains("Fleet C:1"));
    let watch = crate::fixture::kiln_fleet(&[
        "watch",
        "--iterations",
        "1",
        "--interval",
        "1",
        "--server",
        server,
    ])?;
    assert_eq!(watch.status.code(), Some(0));
    let display = String::from_utf8_lossy(&watch.stdout);
    assert!(display.contains("Fleet britton-desktop"));
    assert!(display.contains("Claims"));
    let mut interactive = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args(["watch", "--interval", "1", "--server", server])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    interactive
        .stdin
        .as_mut()
        .ok_or("stdin")?
        .write_all(b"help\nquit\n")?;
    let interactive = interactive.wait_with_output()?;
    assert_eq!(interactive.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&interactive.stdout).contains("renew"));
    Ok(())
}

fn check_release_and_env(server: &str, identity: &str) -> crate::fixture::TestResult {
    let released = crate::fixture::kiln_fleet(&[
        "release", "--claim", identity, "--fence", "1", "--note", "done", "--server", server,
    ])?;
    assert_eq!(
        released.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&released.stderr)
    );
    let stale = crate::fixture::kiln_fleet(&[
        "release", "--claim", identity, "--fence", "1", "--server", server,
    ])?;
    assert_eq!(stale.status.code(), Some(1));
    let unreachable = crate::fixture::kiln_fleet(&["work", "--server", "http://127.0.0.1:1"])?;
    assert_eq!(unreachable.status.code(), Some(1));
    assert!(
        crate::fixture::json(&unreachable.stderr)?
            .get("error")
            .is_some()
    );
    let from_environment = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .arg("decisions")
        .env("KILN_FLEET_SERVER", server)
        .output()?;
    assert_eq!(from_environment.status.code(), Some(0));
    Ok(())
}

#[test]
fn client_commands_report_http_outcomes() -> crate::fixture::TestResult {
    let directory = tempfile::tempdir()?;
    let (_service, server, _handles) = crate::fixture::spawn_loopback_service(directory.path())?;
    let claim = |session: &str| {
        crate::fixture::kiln_fleet(&[
            "claim",
            "--scope",
            "OnixResearch/kiln src",
            "--tool",
            "codex",
            "--session",
            session,
            "--purpose",
            "fix",
            "--lease-minutes",
            "30",
            "--server",
            &server,
        ])
    };
    let granted = claim("one")?;
    assert_eq!(
        granted.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&granted.stderr)
    );
    let claim_body = crate::fixture::json(&granted.stdout)?;
    assert_eq!(
        claim_body
            .pointer("/claim/holder/host")
            .and_then(serde_json::Value::as_str),
        Some("britton-desktop")
    );
    let conflict = claim("two")?;
    assert_eq!(conflict.status.code(), Some(1));
    assert_eq!(
        crate::fixture::json(&conflict.stderr)?.get("status"),
        Some(&serde_json::Value::from(409))
    );
    let listed = crate::fixture::kiln_fleet(&["claims", "--server", &server])?;
    assert_eq!(listed.status.code(), Some(0));
    let identity = claim_body
        .pointer("/claim/identity")
        .and_then(serde_json::Value::as_str)
        .ok_or("identity")?;
    check_status_and_watch(&server)?;
    check_release_and_env(&server, identity)?;
    Ok(())
}
