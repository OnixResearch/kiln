fn assert_dispatch_fallback_403() -> crate::kit::one::TestResult {
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let stub = crate::kit::two::spawn_tls_stub(|method, path, _| {
        if (method == "GET" && path == "/api/runbooks")
            || (method == "POST" && path == "/api/runbooks/edge-test/dispatch")
        {
            return crate::kit::one::StubResponse {
                status: 403,
                body: serde_json::json!({
                    "code": "worker_scope",
                    "message": "Role is not authorized for this operation"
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
        &[
            "dispatch",
            "--runbook",
            "edge-test",
            "--target",
            "onixresearch/kiln@refs/heads/main",
            "--request-id",
            "req-cli-403",
            "--param",
            "path=123",
        ],
    )?;
    let requests = stub.finish()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("HTTP 403"), "stderr: {stderr}");
    assert!(stderr.contains("worker_scope"), "stderr: {stderr}");
    assert!(
        requests
            .iter()
            .any(|(m, p, _)| m == "GET" && p == "/api/runbooks")
    );
    assert!(
        requests
            .iter()
            .any(|(m, p, _)| m == "POST" && p == "/api/runbooks/edge-test/dispatch")
    );
    Ok(())
}

fn assert_dispatch_fallback_404() -> crate::kit::one::TestResult {
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let stub = crate::kit::two::spawn_tls_stub(|method, path, _| {
        if method == "GET" && path == "/api/runbooks" {
            return crate::kit::one::StubResponse {
                status: 200,
                body: serde_json::json!({
                    "schema": kiln_web_service::runbooks::RUNBOOKS_VIEW_SCHEMA,
                    "configured": true,
                    "principal": "local:operator",
                    "runbooks": []
                }),
            };
        }
        if method == "POST" && path == "/api/runbooks/missing-rb/dispatch" {
            return crate::kit::one::StubResponse {
                status: 404,
                body: serde_json::json!({
                    "code": "runbook_not_found",
                    "message": "Runbook was not found"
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
        &[
            "dispatch",
            "--runbook",
            "missing-rb",
            "--target",
            "onixresearch/kiln@refs/heads/main",
            "--request-id",
            "req-cli-404",
            "--param",
            "path=123",
        ],
    )?;
    let requests = stub.finish()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("HTTP 404"), "stderr: {stderr}");
    assert!(stderr.contains("runbook_not_found"), "stderr: {stderr}");
    assert!(
        requests
            .iter()
            .any(|(m, p, _)| m == "GET" && p == "/api/runbooks")
    );
    assert!(
        requests
            .iter()
            .any(|(m, p, _)| m == "POST" && p == "/api/runbooks/missing-rb/dispatch")
    );
    Ok(())
}

#[test]
fn ci_dispatch_falls_back_gracefully_when_runbook_listing_fails_or_omits_runbook()
-> crate::kit::one::TestResult {
    assert_dispatch_fallback_403()?;
    assert_dispatch_fallback_404()
}
