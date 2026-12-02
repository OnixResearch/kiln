fn dry_run_stub_response(method: &str, path: &str) -> crate::kit::one::StubResponse {
    if method == "GET" && path == "/api/runbooks" {
        return crate::kit::one::StubResponse {
            status: 200,
            body: serde_json::json!({
                "schema": kiln_web_service::runbooks::RUNBOOKS_VIEW_SCHEMA,
                "configured": true,
                "principal": "local:operator",
                "runbooks": [{ "id": "security-audit", "params": [] }]
            }),
        };
    }
    if method == "POST" && path == "/api/runbooks/security-audit/preview" {
        return crate::kit::one::preview_ok_response(2, 16);
    }
    crate::kit::one::not_found_response()
}

fn assert_preview_posts(
    requests: &[crate::kit::two::CapturedRequest],
) -> crate::kit::one::TestResult {
    let posts: Vec<serde_json::Value> = requests
        .iter()
        .filter(|(m, p, _)| m == "POST" && p == "/api/runbooks/security-audit/preview")
        .filter_map(|(_, _, body)| body.clone())
        .collect();
    let [p0, p1, p2] = posts.as_slice() else {
        return Err(format!("expected 3 preview posts, got {}", posts.len()));
    };
    assert_eq!(p0.get("target"), None);
    assert_eq!(
        p0.get("targets"),
        Some(&serde_json::json!(["onixresearch/kiln@refs/heads/main"]))
    );
    assert_eq!(p1.get("target"), None);
    assert_eq!(p1.get("targets"), Some(&serde_json::json!(["kiln-audit"])));
    assert_eq!(
        p2.get("target"),
        Some(&serde_json::json!("onixresearch/kiln@refs/heads/main"))
    );
    assert_eq!(p2.get("targets"), None);
    Ok(())
}

#[test]
fn ci_fanout_dry_run_single_target_uses_fanout_targets_body() -> crate::kit::one::TestResult {
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let stub =
        crate::kit::two::spawn_tls_stub(|method, path, _| dry_run_stub_response(method, path))?;
    let (profile_path, identity) =
        crate::kit::one::write_cli_profile(root.path(), stub.addr.port())?;

    for args in [
        [
            "fanout",
            "--runbook",
            "security-audit",
            "--target",
            "onixresearch/kiln@refs/heads/main",
            "--dry-run",
        ],
        [
            "fanout",
            "--runbook",
            "security-audit",
            "--target",
            "kiln-audit",
            "--dry-run",
        ],
        [
            "dispatch",
            "--runbook",
            "security-audit",
            "--target",
            "onixresearch/kiln@refs/heads/main",
            "--dry-run",
        ],
    ] {
        let out = crate::kit::one::run_cli(&profile_path, &identity, &args)?;
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let requests = stub.finish()?;
    assert_preview_posts(&requests)
}
