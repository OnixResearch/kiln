//! End-to-end integration tests for the `kiln-zulip-bridge` CLI binary.

fn run_check_and_send_cli(bin: &str, cfg_path: &std::path::Path) {
    let check_out = std::process::Command::new(bin)
        .args(["check-config", "--config"])
        .arg(cfg_path)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        check_out.status.success(),
        "check-config failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&check_out.stdout);
    assert!(stdout.contains("\"api_key_loaded\":true"));
    assert!(!stdout.contains("super-secret-cli-key-999"));

    let send_out = std::process::Command::new(bin)
        .args(["send", "--config"])
        .arg(cfg_path)
        .args([
            "--stream",
            "kiln-announce",
            "--topic",
            "fleet",
            "--content",
            "deploying without ghp_leaked_token_12345",
        ])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        send_out.status.success(),
        "send failed: {}",
        String::from_utf8_lossy(&send_out.stderr)
    );
    assert!(String::from_utf8_lossy(&send_out.stdout).contains("12345"));
}

fn run_mirror_claim_cli(bin: &str, dir: &tempfile::TempDir, cfg_path: &std::path::Path) {
    let event = kiln_adapter_zulip::CoordinationEvent::Claim {
        claim_id: "claim-cli-1".to_owned(),
        fence: 7,
        target: "OnixResearch/kiln".to_owned(),
        path: "crates/kiln-adapter-zulip".to_owned(),
        holder: "zulip:britton".to_owned(),
        host: Some("britton-desktop".to_owned()),
        purpose: "ship bridge with Bearer secret_xyz".to_owned(),
        eta_rfc3339: "2026-12-02T17:00:00Z".to_owned(),
    };
    let event_path = dir.path().join("claim.json");
    std::fs::write(
        &event_path,
        serde_json::to_vec_pretty(&event).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());

    let mirror_out = std::process::Command::new(bin)
        .args(["mirror-claim", "--config"])
        .arg(cfg_path)
        .arg("--event")
        .arg(&event_path)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        mirror_out.status.success(),
        "mirror-claim failed: {}",
        String::from_utf8_lossy(&mirror_out.stderr)
    );
}

#[test]
fn cli_check_config_send_and_mirror_claim_work_end_to_end() {
    let dir = tempfile::TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = super::write_temp_secret(&dir, "zulip.key", "super-secret-cli-key-999");

    let zulip_server = super::harness::MockHttpServer::start(Box::new(|req| {
        if req.path == "/api/v1/messages" {
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "id": 12345 }),
            );
        }
        super::harness::MockResponse::json(200, &serde_json::json!({ "result": "success" }))
    }));

    let cfg = super::build_local_config(zulip_server.url(), key_file);
    let cfg_path = dir.path().join("zulip.json");
    std::fs::write(
        &cfg_path,
        serde_json::to_vec_pretty(&cfg).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());

    let bin = env!("CARGO_BIN_EXE_kiln-zulip-bridge");
    run_check_and_send_cli(bin, &cfg_path);
    run_mirror_claim_cli(bin, &dir, &cfg_path);

    let recorded = zulip_server.recorded();
    assert_eq!(recorded.len(), 2);
    let first_form =
        super::decode_form_pairs(recorded.first().map(|r| r.body.as_str()).unwrap_or(""));
    assert!(
        !first_form
            .get("content")
            .map(String::as_str)
            .unwrap_or("")
            .contains("ghp_leaked_token_12345")
    );
    let second_form =
        super::decode_form_pairs(recorded.get(1).map(|r| r.body.as_str()).unwrap_or(""));
    assert_eq!(
        second_form.get("to").map(String::as_str),
        Some("kiln-claims")
    );
    assert_eq!(
        second_form.get("topic").map(String::as_str),
        Some("OnixResearch/kiln crates/kiln-adapter-zulip")
    );
    assert!(
        !second_form
            .get("content")
            .map(String::as_str)
            .unwrap_or("")
            .contains("secret_xyz")
    );

    let mut broken = cfg;
    broken.api_key_file = dir.path().join("does-not-exist.key");
    let broken_path = dir.path().join("broken.json");
    std::fs::write(
        &broken_path,
        serde_json::to_vec_pretty(&broken).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());
    let fail_out = std::process::Command::new(bin)
        .args(["check-config", "--config"])
        .arg(&broken_path)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(!fail_out.status.success());
}
