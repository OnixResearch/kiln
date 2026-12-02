const EXPECTED_VIEWER_CODE: &str = "operator_required";

fn assert_preview_flags(
    body: &serde_json::Value,
    can_dispatch: bool,
    refusal: Option<&str>,
) -> super::super::super::TestResult {
    assert_eq!(
        super::super::super::ptr(body, "/dry_run")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::super::ptr(body, "/grants_authority")?,
        &serde_json::json!(false)
    );
    assert_eq!(
        super::super::super::ptr(body, "/bundle_pin_verified")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::super::ptr(body, "/can_dispatch")?,
        &serde_json::json!(can_dispatch)
    );
    match refusal {
        Some(code) => assert_eq!(
            super::super::super::ptr(body, "/dispatch_refusal")?,
            &serde_json::json!(code)
        ),
        None => assert!(super::super::super::ptr(body, "/dispatch_refusal")?.is_null()),
    }
    Ok(())
}

fn check_viewer_403(
    env: &super::env::ServerHarness,
    payload: &serde_json::Value,
) -> super::super::super::TestResult {
    for id in ["security-audit", "flake-update"] {
        let resp = env
            .client
            .post(format!("{}/api/runbooks/{id}/preview", env.origin))
            .header("Authorization", format!("Bearer {}", env.viewer_token))
            .header("Origin", &env.origin)
            .json(payload)
            .send()?;
        assert_eq!(resp.status().as_u16(), 403, "viewer preview {id}");
        let body: serde_json::Value = resp.json()?;
        assert_eq!(
            super::super::super::ptr(&body, "/code")?,
            &serde_json::json!(EXPECTED_VIEWER_CODE)
        );
    }
    for (route, body) in [
        (
            "/api/runbooks/flake-update/dispatch",
            serde_json::json!({
                "request_id": "viewer-live-dispatch",
                "target": "onixresearch/kiln@refs/heads/main"
            }),
        ),
        (
            "/api/runbooks/flake-update/fanout",
            serde_json::json!({
                "request_id": "viewer-live-fanout",
                "targets": ["onixresearch/kiln@refs/heads/main"]
            }),
        ),
    ] {
        let resp = env
            .client
            .post(format!("{}{route}", env.origin))
            .header("Authorization", format!("Bearer {}", env.viewer_token))
            .header("Origin", &env.origin)
            .json(&body)
            .send()?;
        assert_eq!(resp.status().as_u16(), 403, "viewer {route}");
        let resp_body: serde_json::Value = resp.json()?;
        assert_eq!(
            super::super::super::ptr(&resp_body, "/code")?,
            &serde_json::json!(EXPECTED_VIEWER_CODE)
        );
    }
    Ok(())
}

pub fn check_viewer_and_worker_403(
    env: &super::env::ServerHarness,
    payload: &serde_json::Value,
) -> super::super::super::TestResult {
    check_viewer_403(env, payload)?;
    for id in ["security-audit", "flake-update"] {
        let resp = env
            .client
            .post(format!("{}/api/runbooks/{id}/preview", env.origin))
            .header("Authorization", format!("Bearer {}", env.worker_token))
            .header("Origin", &env.origin)
            .json(payload)
            .send()?;
        assert_eq!(resp.status().as_u16(), 403, "worker preview {id}");
        let body: serde_json::Value = resp.json()?;
        assert_eq!(
            super::super::super::ptr(&body, "/code")?,
            &serde_json::json!("worker_scope")
        );
    }
    Ok(())
}

pub fn check_ungranted_operators(
    env: &super::env::ServerHarness,
    payload: &serde_json::Value,
) -> super::super::super::TestResult {
    let ungranted_mut = env
        .client
        .post(format!("{}/api/runbooks/flake-update/preview", env.origin))
        .header("X-Kiln-Proxy-Key", &env.proxy_key)
        .header("X-Kiln-Principal", "tailscale:99999")
        .header("Origin", &env.origin)
        .json(payload)
        .send()?;
    assert_eq!(ungranted_mut.status().as_u16(), 200);
    let umb: serde_json::Value = ungranted_mut.json()?;
    assert_preview_flags(&umb, false, Some("runbook_grant_required"))?;

    let ungranted_ro = env
        .client
        .post(format!(
            "{}/api/runbooks/security-audit/preview",
            env.origin
        ))
        .header("X-Kiln-Proxy-Key", &env.proxy_key)
        .header("X-Kiln-Principal", "tailscale:99999")
        .header("Origin", &env.origin)
        .json(payload)
        .send()?;
    assert_eq!(ungranted_ro.status().as_u16(), 200);
    let urb: serde_json::Value = ungranted_ro.json()?;
    assert_preview_flags(&urb, true, None)
}

pub fn check_granted_and_zero_mutations(
    env: &super::env::ServerHarness,
    payload: &serde_json::Value,
) -> super::super::super::TestResult {
    for id in ["security-audit", "flake-update"] {
        let resp = env
            .client
            .post(format!("{}/api/runbooks/{id}/preview", env.origin))
            .header("Authorization", format!("Bearer {}", env.op_token))
            .header("Origin", &env.origin)
            .json(payload)
            .send()?;
        assert_eq!(resp.status().as_u16(), 200, "granted preview {id}");
        let body: serde_json::Value = resp.json()?;
        assert_preview_flags(&body, true, None)?;
    }
    for (path, key) in [
        ("/api/runs", "runs"),
        ("/api/runbooks/dispatches", "dispatches"),
        ("/api/runbooks/fanouts", "fanouts"),
    ] {
        let resp = env
            .client
            .get(format!("{}{path}", env.origin))
            .header("Authorization", format!("Bearer {}", env.op_token))
            .send()?;
        assert_eq!(resp.status().as_u16(), 200, "GET {path}");
        let body: serde_json::Value = resp.json()?;
        assert_eq!(
            super::super::super::ptr(&body, &format!("/{key}"))?,
            &serde_json::json!([])
        );
    }
    Ok(())
}
