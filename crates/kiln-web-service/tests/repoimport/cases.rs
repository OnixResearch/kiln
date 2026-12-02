use std::io::Write as _;

const SSE_TIMEOUT_SECS: u64 = 4;
const SSE_MAX_ATTEMPTS: u32 = 1500;

fn check_sse_refresh(env: &super::partc::TestEnv) -> super::parta::TestResult {
    let mut sse_stream =
        super::parta::tls_connect(env.addr, std::time::Duration::from_secs(SSE_TIMEOUT_SECS))?;
    let sse_req = format!(
        "GET /api/events HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        env.addr.port(),
        env.op_tok
    );
    sse_stream.write_all(sse_req.as_bytes())?;
    sse_stream.flush()?;
    let empty = serde_json::json!({});
    let (ref_status, ref_body) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/refresh",
        &env.op_tok,
        Some(&empty),
    )?;
    assert_eq!(ref_status, 200);
    assert_eq!(
        ref_body.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.repositories.v1")
    );
    let sse_ev = super::parta::read_sse_event(&mut sse_stream, "repositories", SSE_MAX_ATTEMPTS)?;
    assert_eq!(
        sse_ev
            .get("invalidated")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    Ok(())
}

fn check_offline_fleet(env: &mut super::partc::TestEnv, repo_id: &str) -> super::parta::TestResult {
    env.fleet.stop_and_join()?;
    let (deg_status, deg_body) =
        super::parta::http_json(env.addr, "GET", "/api/repositories", &env.op_tok, None)?;
    assert_eq!(deg_status, 200);
    assert_eq!(
        deg_body
            .pointer("/sources/fleet/configured")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        deg_body
            .pointer("/sources/fleet/available")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let deg_repos = deg_body
        .get("repositories")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing degraded repositories array")?;
    assert!(
        deg_repos
            .iter()
            .any(|rec| rec.get("identity").and_then(serde_json::Value::as_str) == Some(repo_id))
    );
    Ok(())
}

fn check_restart_and_remove(
    env: &super::partc::TestEnv,
    svc: super::partc::Service,
    repo_id: &str,
) -> super::parta::TestResult {
    drop(svc);
    let _restarted = env.spawn_service()?;
    let (after_status, after_body) =
        super::parta::http_json(env.addr, "GET", "/api/repositories", &env.op_tok, None)?;
    assert_eq!(after_status, 200);
    let has_repo = after_body
        .get("repositories")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|rec| rec.get("identity").and_then(serde_json::Value::as_str) == Some(repo_id))
        });
    assert!(has_repo);

    let remove_req = serde_json::json!({
        "reason": "retire catalog entry",
        "request_id": "req-remove-1"
    });
    let (rem_status, rem_body) = super::parta::http_json(
        env.addr,
        "POST",
        &format!("/api/repositories/{repo_id}/remove"),
        &env.op_tok,
        Some(&remove_req),
    )?;
    assert_eq!(rem_status, 200);
    assert_eq!(
        rem_body.get("action").and_then(serde_json::Value::as_str),
        Some("removed")
    );
    assert!(env.ci_repo.join("README.md").exists());
    assert!(env.source_repo.join("README.md").exists());
    assert!(env.scanned_repo.join("README.md").exists());

    let (final_status, final_body) =
        super::parta::http_json(env.addr, "GET", "/api/repositories", &env.op_tok, None)?;
    assert_eq!(final_status, 200);
    let final_repos = final_body
        .get("repositories")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing final repositories")?;
    assert!(
        !final_repos
            .iter()
            .any(|rec| rec.get("identity").and_then(serde_json::Value::as_str) == Some(repo_id))
    );
    let (proxy_status, _) = super::parta::http_json(
        env.addr,
        "GET",
        "/api/fleet/repositories",
        &env.op_tok,
        None,
    )?;
    assert_eq!(proxy_status, 503);
    Ok(())
}

#[test]
fn repository_import_mirrors_fleet_census_and_idempotent_lifecycle() -> super::parta::TestResult {
    let mut env = super::partc::TestEnv::setup()?;
    let svc = env.spawn_service()?;
    super::partd::check_role_guards(&env)?;
    super::partd::check_input_validation(&env)?;
    let repo_id = super::partd::import_canonical_and_idempotency(&env)?;
    super::partd::attach_mirrors(&env, &repo_id)?;
    super::parte::check_reconciled_catalog(&env, &repo_id)?;
    check_sse_refresh(&env)?;
    check_offline_fleet(&mut env, &repo_id)?;
    check_restart_and_remove(&env, svc, &repo_id)?;
    Ok(())
}
