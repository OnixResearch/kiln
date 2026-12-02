fn assert_fanout_dispatch_cli(
    profile_path: &std::path::Path,
    identity: &str,
) -> crate::kit::one::TestResult {
    let fo_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &[
            "fanout",
            "--runbook",
            "security-audit",
            "--request-id",
            "cli-fo-1",
            "--target-glob",
            "onixresearch/*@refs/heads/main",
            "--param",
            "profile=123",
            "--max-concurrency",
            "2",
            "--budget-cap",
            "3",
            "--claim-policy",
            "skip",
            "--output",
            "text",
        ],
    )?;
    assert!(
        fo_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&fo_out.stderr)
    );
    assert!(String::from_utf8_lossy(&fo_out.stdout).contains("fanout_id: rb-fanout-1"));
    Ok(())
}

fn assert_fanout_controls_cli(
    profile_path: &std::path::Path,
    identity: &str,
) -> crate::kit::one::TestResult {
    assert_fanout_dispatch_cli(profile_path, identity)?;
    let list_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &[
            "fanout-list",
            "--runbook",
            "security-audit",
            "--limit",
            "10",
        ],
    )?;
    assert!(list_out.status.success());

    let watch_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &["fanout-watch", "--fanout", "rb-fanout-1"],
    )?;
    assert_eq!(watch_out.status.code(), Some(3));

    let pause_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &[
            "fanout-pause",
            "--fanout",
            "rb-fanout-1",
            "--request-id",
            "pause-cli",
        ],
    )?;
    assert!(pause_out.status.success());

    let disp_list_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &[
            "dispatch-list",
            "--runbook",
            "security-audit",
            "--limit",
            "10",
        ],
    )?;
    assert!(disp_list_out.status.success());
    Ok(())
}

fn assert_rollups_cli(
    profile_path: &std::path::Path,
    identity: &str,
) -> crate::kit::one::TestResult {
    let disp_rollup_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &["dispatch-rollup", "--run", "web-run-1", "--output", "text"],
    )?;
    assert!(disp_rollup_out.status.success());
    let disp_text = String::from_utf8_lossy(&disp_rollup_out.stdout);
    assert!(disp_text.contains("subject: dispatch web-run-1"));
    assert!(disp_text.contains("patchgate=missing"));
    assert!(disp_text.contains("verification=missing"));

    let fo_rollup_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &[
            "fanout-rollup",
            "--fanout",
            "rb-fanout-1",
            "--output",
            "text",
        ],
    )?;
    assert!(fo_rollup_out.status.success());
    let fo_text = String::from_utf8_lossy(&fo_rollup_out.stdout);
    assert!(fo_text.contains("subject: fanout rb-fanout-1"));
    assert!(fo_text.contains("https://github.com/onixresearch/kiln/pull/100 (open)"));
    Ok(())
}

fn assert_preview_cli(
    profile_path: &std::path::Path,
    identity: &str,
) -> crate::kit::one::TestResult {
    let prev_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &[
            "preview",
            "--runbook",
            "security-audit",
            "--target",
            "onixresearch/kiln@refs/heads/main",
            "--output",
            "text",
        ],
    )?;
    assert!(
        prev_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&prev_out.stderr)
    );
    let prev_text = String::from_utf8_lossy(&prev_out.stdout);
    assert!(prev_text.contains("dry_run: true"));
    assert!(prev_text.contains("grants_authority: false"));
    assert!(prev_text.contains("bundle_pin_verified: true"));

    let dry_disp_out = crate::kit::one::run_cli(
        profile_path,
        identity,
        &[
            "dispatch",
            "--runbook",
            "security-audit",
            "--target",
            "onixresearch/kiln@refs/heads/main",
            "--dry-run",
        ],
    )?;
    assert!(
        dry_disp_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry_disp_out.stderr)
    );
    let dry_json: serde_json::Value =
        serde_json::from_slice(&dry_disp_out.stdout).map_err(|err| format!("dry json: {err}"))?;
    assert_eq!(dry_json.get("dry_run"), Some(&serde_json::json!(true)));
    Ok(())
}

#[test]
fn ci_fanout_and_controls_wire_http_routes_and_watch_exit_codes() -> crate::kit::one::TestResult {
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let stub = crate::kit::two::spawn_tls_stub(|method, path, body| {
        if method == "GET"
            && let Some(resp) = super::one::fanout_get_response(path)
        {
            return resp;
        }
        if method == "POST"
            && let Some(resp) = super::one::fanout_post_response(path, body)
        {
            return resp;
        }
        crate::kit::one::not_found_response()
    })?;
    let (profile_path, identity) =
        crate::kit::one::write_cli_profile(root.path(), stub.addr.port())?;
    assert_fanout_controls_cli(&profile_path, &identity)?;
    assert_rollups_cli(&profile_path, &identity)?;
    assert_preview_cli(&profile_path, &identity)?;
    let requests = stub.finish()?;
    assert!(requests.iter().any(|(m, p, b)| {
        m == "POST"
            && p == "/api/runbooks/security-audit/fanout"
            && b.as_ref().and_then(|v| v.pointer("/params/profile"))
                == Some(&serde_json::json!("123"))
    }));
    assert_eq!(
        requests
            .iter()
            .filter(|(m, p, _)| m == "POST" && p == "/api/runbooks/security-audit/preview")
            .count(),
        2
    );
    Ok(())
}
