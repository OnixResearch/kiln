use std::os::unix::fs::PermissionsExt as _;

pub fn check_role_guards(env: &super::partc::TestEnv) -> super::parta::TestResult {
    let (wk_get, _) =
        super::parta::http_json(env.addr, "GET", "/api/repositories", &env.wk_tok, None)?;
    assert_eq!(wk_get, 403);
    let wk_body = serde_json::json!({
        "provider": "github", "role": "mirror",
        "url": "OnixResearch/kiln", "request_id": "wk-1"
    });
    let (wk_post, _) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/import",
        &env.wk_tok,
        Some(&wk_body),
    )?;
    assert_eq!(wk_post, 403);
    let (vw_get, _) =
        super::parta::http_json(env.addr, "GET", "/api/repositories", &env.vw_tok, None)?;
    assert_eq!(vw_get, 200);
    let vw_body = serde_json::json!({
        "provider": "github", "role": "mirror",
        "url": "OnixResearch/kiln", "request_id": "vw-1"
    });
    let (vw_post, _) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/import",
        &env.vw_tok,
        Some(&vw_body),
    )?;
    assert_eq!(vw_post, 403);
    let (vw_refresh, _) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/refresh",
        &env.vw_tok,
        None,
    )?;
    assert_eq!(vw_refresh, 403);
    Ok(())
}

pub fn check_input_validation(env: &super::partc::TestEnv) -> super::parta::TestResult {
    let cases = [
        (
            serde_json::json!({
                "provider": "gitea", "role": "mirror",
                "url": "https://user:secret@gitea.example.org/org/repo", "request_id": "bad-cred"
            }),
            Some("embedded_credentials"),
        ),
        (
            serde_json::json!({
                "provider": "radicle", "role": "canonical",
                "url": "rad:not-valid", "request_id": "bad-rid"
            }),
            None,
        ),
        (
            serde_json::json!({
                "provider": "gitea", "role": "mirror",
                "url": "https://127.0.0.1/org/repo", "request_id": "bad-ssrf"
            }),
            Some("ssrf_ip_literal_rejected"),
        ),
        (
            serde_json::json!({
                "provider": "github", "role": "mirror",
                "url": "OnixResearch/kiln", "unexpected": true, "request_id": "bad-field"
            }),
            None,
        ),
    ];
    for (payload, expected_code) in cases {
        let (status, body) = super::parta::http_json(
            env.addr,
            "POST",
            "/api/repositories/import",
            &env.op_tok,
            Some(&payload),
        )?;
        assert_eq!(status, 400);
        if let Some(code) = expected_code {
            assert_eq!(
                body.get("code").and_then(serde_json::Value::as_str),
                Some(code)
            );
        }
    }
    Ok(())
}

fn check_import_idempotency(
    env: &super::partc::TestEnv,
    rad_import: &serde_json::Value,
) -> super::parta::TestResult {
    let (rep_status, rep_body) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/import",
        &env.op_tok,
        Some(rad_import),
    )?;
    assert_eq!(rep_status, 200);
    assert_eq!(
        rep_body
            .get("already_recorded")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let conflict_req = serde_json::json!({
        "provider": "github", "role": "mirror",
        "url": "OnixResearch/kiln", "request_id": "req-import-rad-1"
    });
    let (conf_status, conf_body) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/import",
        &env.op_tok,
        Some(&conflict_req),
    )?;
    assert_eq!(conf_status, 409);
    assert_eq!(
        conf_body.get("code").and_then(serde_json::Value::as_str),
        Some("request_id_conflict")
    );
    Ok(())
}

pub fn import_canonical_and_idempotency(
    env: &super::partc::TestEnv,
) -> super::parta::TestResult<String> {
    let rad_import = serde_json::json!({
        "provider": "radicle", "role": "canonical",
        "url": "rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5",
        "label": "Kiln Core", "request_id": "req-import-rad-1"
    });
    let (imp_status, imp_body) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/import",
        &env.op_tok,
        Some(&rad_import),
    )?;
    assert_eq!(imp_status, 201);
    assert_eq!(
        imp_body.get("action").and_then(serde_json::Value::as_str),
        Some("imported")
    );
    assert_eq!(
        imp_body
            .get("already_recorded")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let repo_id = imp_body
        .pointer("/repository/identity")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing repository identity")?
        .to_owned();
    assert_eq!(repo_id.len(), 64);

    let store_meta = std::fs::symlink_metadata(env.state_dir.join("repositories.json"))?;
    assert_eq!(store_meta.permissions().mode() & 0o7777, 0o600);
    assert!(!env.ci_repo.join(".git/refs/remotes/rad").exists());
    check_import_idempotency(env, &rad_import)?;
    Ok(repo_id)
}

pub fn attach_mirrors(env: &super::partc::TestEnv, repo_id: &str) -> super::parta::TestResult {
    let mirrors_path = format!("/api/repositories/{repo_id}/mirrors");
    let gh_req = serde_json::json!({
        "provider": "github", "role": "mirror",
        "url": "OnixResearch/kiln", "default_ref": "main",
        "request_id": "req-mirror-gh-1"
    });
    let (gh_status, gh_body) =
        super::parta::http_json(env.addr, "POST", &mirrors_path, &env.op_tok, Some(&gh_req))?;
    assert_eq!(gh_status, 200);
    assert_eq!(
        gh_body.get("action").and_then(serde_json::Value::as_str),
        Some("mirror_attached")
    );
    let gt_req = serde_json::json!({
        "provider": "gitea", "role": "mirror",
        "url": "https://gitea.example.org/onix/kiln",
        "attach_to": repo_id, "request_id": "req-mirror-gt-1"
    });
    let (gt_status, _) = super::parta::http_json(
        env.addr,
        "POST",
        "/api/repositories/import",
        &env.op_tok,
        Some(&gt_req),
    )?;
    assert_eq!(gt_status, 200);

    let dup_req = serde_json::json!({
        "provider": "github", "role": "canonical",
        "url": "OnixResearch/kiln-other", "request_id": "req-dup-canon"
    });
    let (dup_status, dup_body) =
        super::parta::http_json(env.addr, "POST", &mirrors_path, &env.op_tok, Some(&dup_req))?;
    assert_eq!(dup_status, 409);
    assert_eq!(
        dup_body.get("code").and_then(serde_json::Value::as_str),
        Some("duplicate_canonical_remote")
    );
    Ok(())
}
