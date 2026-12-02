fn issue_oidc_token(
    service: &kiln_fleet::api::Service,
    candidate_id: &str,
) -> Result<String, String> {
    let res = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req(
            "POST",
            "/v1/workload-identity/token",
            Some(serde_json::json!({
                "audience": "kiln-deploy",
                "format": "oidc_jwt",
                "repository": "OnixResearch/kiln",
                "revision": "1234567890abcdef",
                "branch": "main",
                "candidate_id": candidate_id,
                "is_pull_request": false,
                "actor": "aspen3"
            })),
            None,
        )?,
    );
    assert_eq!(res.status, 200, "{}", res.body);
    res.body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing jwt for {candidate_id}"))
}

fn fetch_jwks(service: &kiln_fleet::api::Service) -> Result<serde_json::Value, String> {
    let jwks = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/.well-known/jwks.json", None, None)?,
    );
    assert_eq!(jwks.status, 200, "{}", jwks.body);
    Ok(jwks.body)
}

fn verify_rotated_service(
    service_v2: &kiln_fleet::api::Service,
    kid_v1: &str,
    jwt_before_restart: &str,
) -> Result<(), String> {
    let jwks_v2 = fetch_jwks(service_v2)?;
    assert_eq!(
        jwks_v2
            .pointer("/keys/0/kid")
            .and_then(serde_json::Value::as_str),
        Some(kid_v1)
    );
    let (_h, _c) = crate::fixture::verify_jwt_against_jwks(jwt_before_restart, &jwks_v2)?;

    let rotated_kid = service_v2.rotate_workload_identity_key()?;
    assert_ne!(rotated_kid, kid_v1);
    let jwks_rotated = fetch_jwks(service_v2)?;
    assert_eq!(
        jwks_rotated
            .get("keys")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    let (_h2, _c2) = crate::fixture::verify_jwt_against_jwks(jwt_before_restart, &jwks_rotated)?;

    let jwt_after_rotate = issue_oidc_token(service_v2, "cand-persist-2")?;
    let (rotated_header, _claims) =
        crate::fixture::verify_jwt_against_jwks(&jwt_after_rotate, &jwks_rotated)?;
    assert_eq!(
        rotated_header
            .get("kid")
            .and_then(serde_json::Value::as_str),
        Some(rotated_kid.as_str())
    );
    Ok(())
}

#[test]
fn workload_identity_jwks_persists_across_service_restart_and_key_rotation() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    crate::fixture::write_enrollment(dir.path())?;

    let service_v1 = crate::fixture::build_service_in(dir.path())?;
    let jwks_v1 = fetch_jwks(&service_v1)?;
    let kid_v1 = jwks_v1
        .pointer("/keys/0/kid")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing initial kid".to_owned())?
        .to_owned();
    let jwt_before_restart = issue_oidc_token(&service_v1, "cand-persist-1")?;
    drop(service_v1);

    let service_v2 = crate::fixture::build_service_in(dir.path())?;
    verify_rotated_service(&service_v2, &kid_v1, &jwt_before_restart)?;
    Ok(())
}
