fn assert_retry_ok() -> crate::kit::one::TestResult {
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let stub = crate::kit::two::spawn_tls_stub(|method, path, body| {
        if method == "POST" && path == "/api/runs/run-1/rerun" {
            let req_id = body
                .and_then(|v| v.get("request_id"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("req");
            return crate::kit::one::StubResponse {
                status: 201,
                body: serde_json::json!({
                    "id": "run-2",
                    "project_id": "fixture",
                    "request_id": req_id,
                    "outcome": "Pending",
                    "phase": "active"
                }),
            };
        }
        crate::kit::one::not_found_response()
    })?;
    let (profile_path, identity) =
        crate::kit::one::write_cli_profile(root.path(), stub.addr.port())?;
    let output = crate::kit::one::run_cli(
        &profile_path,
        &identity,
        &["retry", "--run", "run-1", "--request-id", "cli-retry-ok"],
    )?;
    let requests = stub.finish()?;
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|err| format!("stdout json: {err}"))?;
    assert_eq!(stdout.get("id"), Some(&serde_json::json!("run-2")));
    assert_eq!(
        requests.as_slice(),
        &[(
            "POST".into(),
            "/api/runs/run-1/rerun".into(),
            Some(serde_json::json!({"request_id": "cli-retry-ok", "mode": "exact"}))
        )]
    );
    Ok(())
}

fn assert_retry_rejection(
    status: u16,
    code: &'static str,
    message: &'static str,
    request_id: &str,
) -> crate::kit::one::TestResult {
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let stub = crate::kit::two::spawn_tls_stub(move |method, path, _| {
        if method == "POST" && path == "/api/runs/run-1/rerun" {
            return crate::kit::one::StubResponse {
                status,
                body: serde_json::json!({
                    "code": code,
                    "message": message
                }),
            };
        }
        crate::kit::one::not_found_response()
    })?;
    let (profile_path, identity) =
        crate::kit::one::write_cli_profile(root.path(), stub.addr.port())?;
    let output = crate::kit::one::run_cli(
        &profile_path,
        &identity,
        &["retry", "--run", "run-1", "--request-id", request_id],
    )?;
    let _requests = stub.finish()?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let status_marker = format!("HTTP {status}");
    assert!(stderr.contains(&status_marker), "stderr: {stderr}");
    assert!(stderr.contains(code), "stderr: {stderr}");
    Ok(())
}

#[test]
fn ci_retry_surfaces_server_rejection_codes() -> crate::kit::one::TestResult {
    assert_retry_ok()?;
    assert_retry_rejection(
        403,
        "runbook_grant_required",
        "Role is not authorized for this operation",
        "cli-retry-revoked",
    )?;
    assert_retry_rejection(
        409,
        "runbook_mode_changed",
        "Request conflicts with current identity or retained state",
        "cli-retry-drift",
    )
}
