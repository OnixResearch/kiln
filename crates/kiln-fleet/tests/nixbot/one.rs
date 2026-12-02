fn check_well_known_endpoints(
    service: &kiln_fleet::api::Service,
) -> Result<serde_json::Value, String> {
    let discovery = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/.well-known/openid-configuration", None, None)?,
    );
    assert_eq!(discovery.status, 200, "{}", discovery.body);
    assert_eq!(
        discovery
            .body
            .get("issuer")
            .and_then(serde_json::Value::as_str),
        Some("http://britton-desktop:8095")
    );
    assert_eq!(
        discovery
            .body
            .get("jwks_uri")
            .and_then(serde_json::Value::as_str),
        Some("http://britton-desktop:8095/jwks.json")
    );

    let jwks = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/.well-known/jwks.json", None, None)?,
    );
    assert_eq!(jwks.status, 200, "{}", jwks.body);
    assert_eq!(
        jwks.body
            .pointer("/keys/0/crv")
            .and_then(serde_json::Value::as_str),
        Some("Ed25519")
    );

    let jwks_direct = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/jwks.json", None, None)?,
    );
    assert_eq!(jwks_direct.status, 200, "{}", jwks_direct.body);
    assert_eq!(jwks_direct.body, jwks.body);

    let bad_method = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req(
            "POST",
            "/.well-known/jwks.json",
            Some(serde_json::json!({})),
            None,
        )?,
    );
    assert_eq!(bad_method.status, 405, "{}", bad_method.body);
    Ok(jwks.body)
}

fn check_oidc_and_ucan_issuance(
    service: &kiln_fleet::api::Service,
    jwks_body: &serde_json::Value,
) -> Result<(), String> {
    let oidc_res = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req(
            "POST",
            "/v1/workload-identity/token",
            Some(serde_json::json!({
                "audience": "kiln-deploy",
                "format": "oidc_jwt",
                "repository": "OnixResearch/kiln",
                "revision": "0123456789abcdef",
                "branch": "main",
                "candidate_id": "cand-oidc-1",
                "attempt_id": "attempt-1",
                "fence": 7,
                "is_pull_request": false,
                "actor": "aspen3",
                "requested_ttl_secs": 180,
                "requested_capabilities": []
            })),
            None,
        )?,
    );
    assert_eq!(oidc_res.status, 200, "{}", oidc_res.body);
    let oidc_token = oidc_res
        .body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing oidc token".to_owned())?;
    let (oidc_header, oidc_claims) =
        crate::fixture::verify_jwt_against_jwks(oidc_token, jwks_body)?;
    assert_eq!(
        oidc_header.get("alg").and_then(serde_json::Value::as_str),
        Some("EdDSA")
    );
    assert_eq!(
        oidc_header.get("typ").and_then(serde_json::Value::as_str),
        Some("JWT")
    );
    assert_eq!(
        oidc_claims.get("aud").and_then(serde_json::Value::as_str),
        Some("kiln-deploy")
    );
    assert_eq!(
        oidc_claims
            .get("candidate_id")
            .and_then(serde_json::Value::as_str),
        Some("cand-oidc-1")
    );
    check_ucan_issuance(service, jwks_body)
}

fn check_ucan_issuance(
    service: &kiln_fleet::api::Service,
    jwks_body: &serde_json::Value,
) -> Result<(), String> {
    let ucan_res = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req(
            "POST",
            "/v1/workload-identity/token",
            Some(serde_json::json!({
                "audience": "nix-cache",
                "format": "ucan",
                "repository": "OnixResearch/kiln",
                "revision": "fedcba9876543210",
                "branch": "main",
                "candidate_id": "cand-ucan-2",
                "is_pull_request": false,
                "actor": "aspen1",
                "requested_capabilities": [
                    { "with": "kiln://cache/onix", "can": "nar/upload" }
                ]
            })),
            None,
        )?,
    );
    assert_eq!(ucan_res.status, 200, "{}", ucan_res.body);
    let ucan_token = ucan_res
        .body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing ucan token".to_owned())?;
    let (ucan_header, ucan_claims) =
        crate::fixture::verify_jwt_against_jwks(ucan_token, jwks_body)?;
    assert_eq!(
        ucan_header.get("typ").and_then(serde_json::Value::as_str),
        Some("ucan+jwt")
    );
    assert_eq!(
        ucan_claims
            .get("ucan_version")
            .and_then(serde_json::Value::as_str),
        Some("0.10.0")
    );
    assert_eq!(
        ucan_claims
            .pointer("/att/0/can")
            .and_then(serde_json::Value::as_str),
        Some("nar/upload")
    );
    Ok(())
}

fn check_negative_issuance(service: &kiln_fleet::api::Service) -> Result<(), String> {
    let bad_aud = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req(
            "POST",
            "/v1/workload-identity/token",
            Some(serde_json::json!({
                "audience": "rogue-audience",
                "repository": "OnixResearch/kiln",
                "revision": "abc123",
                "branch": "main",
                "candidate_id": "cand-bad-aud"
            })),
            None,
        )?,
    );
    assert_eq!(bad_aud.status, 403, "{}", bad_aud.body);
    assert_eq!(
        bad_aud.body.get("code").and_then(serde_json::Value::as_str),
        Some("workload_identity_audience")
    );

    let pr_denied = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req(
            "POST",
            "/v1/workload-identity/token",
            Some(serde_json::json!({
                "audience": "kiln-deploy",
                "repository": "OnixResearch/kiln",
                "revision": "abc123",
                "branch": "pr-42",
                "candidate_id": "cand-pr-42",
                "is_pull_request": true
            })),
            None,
        )?,
    );
    assert_eq!(pr_denied.status, 403, "{}", pr_denied.body);
    assert_eq!(
        pr_denied
            .body
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("workload_identity_pr_denied")
    );
    Ok(())
}

#[test]
fn oidc_discovery_jwks_and_ed25519_jwt_and_ucan_issuance_verify_end_to_end() -> Result<(), String> {
    let (_dir, service) = crate::fixture::test_service()?;
    let jwks_body = check_well_known_endpoints(&service)?;
    check_oidc_and_ucan_issuance(&service, &jwks_body)?;
    check_negative_issuance(&service)?;
    Ok(())
}
