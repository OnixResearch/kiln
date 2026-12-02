pub fn check_reconciled_catalog(
    env: &super::partc::TestEnv,
    repo_id: &str,
) -> super::parta::TestResult {
    let (status, body) =
        super::parta::http_json(env.addr, "GET", "/api/repositories", &env.op_tok, None)?;
    assert_eq!(status, 200);
    assert_eq!(
        body.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.repositories.v1")
    );
    assert_eq!(
        body.pointer("/sources/fleet/available")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let repos = body
        .get("repositories")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing repositories array")?;
    check_kiln_record(repos, repo_id)?;
    check_local_and_hosts(repos, &body)?;
    Ok(())
}

fn check_kiln_record(repos: &[serde_json::Value], repo_id: &str) -> super::parta::TestResult {
    let kiln_rec = repos
        .iter()
        .find(|rec| rec.get("identity").and_then(serde_json::Value::as_str) == Some(repo_id))
        .ok_or("imported kiln repo not found in GET /api/repositories")?;
    assert_eq!(
        kiln_rec
            .get("remotes")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(3)
    );
    assert_eq!(
        kiln_rec
            .get("sync_status")
            .and_then(serde_json::Value::as_str),
        Some("diverged")
    );
    assert_eq!(
        kiln_rec
            .pointer("/admission/catalog_imported")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        kiln_rec
            .pointer("/admission/ci_configured")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        kiln_rec
            .pointer("/admission/fleet_enrolled")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    Ok(())
}

fn check_local_and_hosts(
    repos: &[serde_json::Value],
    body: &serde_json::Value,
) -> super::parta::TestResult {
    let dirty_rec = repos
        .iter()
        .find(|rec| rec.get("slug").and_then(serde_json::Value::as_str) == Some("extra-local"))
        .ok_or("scanned extra-local repo missing")?;
    assert_eq!(
        dirty_rec
            .get("sync_status")
            .and_then(serde_json::Value::as_str),
        Some("dirty")
    );
    assert_eq!(
        dirty_rec
            .get("remotes")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    assert_eq!(
        dirty_rec
            .get("total_cairns")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    let clean_rec = repos
        .iter()
        .find(|rec| rec.get("slug").and_then(serde_json::Value::as_str) == Some("clean-local"))
        .ok_or("scanned clean-local repo missing")?;
    assert_eq!(
        clean_rec
            .get("sync_status")
            .and_then(serde_json::Value::as_str),
        Some("local_only")
    );
    let hosts = body
        .get("hosts")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing hosts array")?;
    let aspen1 = hosts
        .iter()
        .find(|host| host.get("machine").and_then(serde_json::Value::as_str) == Some("aspen1"))
        .ok_or("unavailable host aspen1 missing")?;
    assert_eq!(
        aspen1.get("health").and_then(serde_json::Value::as_str),
        Some("unavailable")
    );
    assert_eq!(
        aspen1.get("error").and_then(serde_json::Value::as_str),
        Some("host unreachable")
    );
    Ok(())
}
