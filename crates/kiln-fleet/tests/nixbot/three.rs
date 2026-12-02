fn create_tokens(service: &kiln_fleet::api::Service) -> Result<(String, String, String), String> {
    let created_admin = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req(
            "POST",
            "/v1/tokens",
            Some(serde_json::json!({
                "label": "ci-deployer",
                "owner": "alice",
                "role": "admin",
                "allowed_repos": ["OnixResearch/*"],
                "ttl_secs": 3600
            })),
            None,
        )?,
    );
    assert_eq!(created_admin.status, 201, "{}", created_admin.body);
    let admin_plaintext = created_admin
        .body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing admin plaintext token".to_owned())?
        .to_owned();
    assert!(admin_plaintext.starts_with("kiln_"));
    assert_eq!(admin_plaintext.len(), 5 + 48);
    assert!(
        created_admin
            .body
            .pointer("/record/digest_blake3")
            .is_none(),
        "digest_blake3 leaked in POST /v1/tokens: {}",
        created_admin.body
    );
    let admin_token_id = created_admin
        .body
        .pointer("/record/token_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing token_id".to_owned())?
        .to_owned();

    let created_ro = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req(
            "POST",
            "/v1/tokens",
            Some(serde_json::json!({
                "label": "observer-laptop",
                "owner": "bob",
                "role": "read_only",
                "allowed_repos": ["*"],
                "ttl_secs": 3600
            })),
            None,
        )?,
    );
    assert_eq!(created_ro.status, 201, "{}", created_ro.body);
    let ro_plaintext = created_ro
        .body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing read_only plaintext token".to_owned())?
        .to_owned();
    Ok((admin_plaintext, admin_token_id, ro_plaintext))
}

fn check_list_and_bearer_auth(
    service: &kiln_fleet::api::Service,
    admin_auth: &str,
    ro_auth: &str,
) -> Result<(), String> {
    let listed = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req("GET", "/v1/tokens", None, None)?,
    );
    assert_eq!(listed.status, 200, "{}", listed.body);
    let tokens = listed
        .body
        .get("tokens")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "missing tokens array".to_owned())?;
    assert_eq!(tokens.len(), 2);
    for entry in tokens {
        assert!(
            entry.get("digest_blake3").is_none(),
            "digest_blake3 leaked in GET /v1/tokens: {entry}"
        );
    }

    let remote_health = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/v1/health", None, Some(admin_auth))?,
    );
    assert_eq!(remote_health.status, 200, "{}", remote_health.body);
    assert_eq!(
        remote_health
            .body
            .get("peer")
            .and_then(serde_json::Value::as_str),
        Some("token:alice")
    );

    let ro_health = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/v1/health", None, Some(ro_auth))?,
    );
    assert_eq!(ro_health.status, 200, "{}", ro_health.body);
    let ro_forbidden = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req(
            "POST",
            "/v1/tokens",
            Some(serde_json::json!({ "label": "escalate", "owner": "bob", "role": "admin" })),
            Some(ro_auth),
        )?,
    );
    assert_eq!(ro_forbidden.status, 403, "{}", ro_forbidden.body);
    assert_eq!(
        ro_forbidden
            .body
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("fleet_token")
    );
    Ok(())
}

fn check_revocation(
    service: &kiln_fleet::api::Service,
    admin_token_id: &str,
    admin_auth: &str,
) -> Result<(), String> {
    let revoke_path = format!("/v1/tokens/{admin_token_id}/revoke");
    let revoked = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req(
            "POST",
            &revoke_path,
            Some(serde_json::json!({})),
            Some(admin_auth),
        )?,
    );
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    assert_eq!(
        revoked
            .body
            .pointer("/token/revoked_at_ms")
            .and_then(serde_json::Value::as_u64),
        Some(crate::fixture::FIXED_NOW_MS)
    );
    assert!(revoked.body.pointer("/token/digest_blake3").is_none());

    let after_revoke = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/v1/health", None, Some(admin_auth))?,
    );
    assert_eq!(after_revoke.status, 401, "{}", after_revoke.body);
    assert_eq!(
        after_revoke
            .body
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("fleet_token_revoked")
    );

    let double_revoke = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req("POST", &revoke_path, None, None)?,
    );
    assert_eq!(double_revoke.status, 409, "{}", double_revoke.body);
    assert_eq!(
        double_revoke
            .body
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("fleet_token_already_revoked")
    );

    let missing_revoke = service.handle(
        crate::fixture::LOOPBACK_IP,
        &crate::fixture::req("POST", "/v1/tokens/nonexistent-id/revoke", None, None)?,
    );
    assert_eq!(missing_revoke.status, 404, "{}", missing_revoke.body);
    Ok(())
}

#[test]
fn api_token_lifecycle_redaction_remote_bearer_auth_and_revocation() -> Result<(), String> {
    let (_dir, service) = crate::fixture::test_service()?;

    let no_auth = service.handle(
        crate::fixture::REMOTE_IP,
        &crate::fixture::req("GET", "/v1/health", None, None)?,
    );
    assert_eq!(no_auth.status, 403, "{}", no_auth.body);
    assert_eq!(
        no_auth.body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_peer")
    );

    let (admin_plaintext, admin_token_id, ro_plaintext) = create_tokens(&service)?;
    let admin_auth = format!("Bearer {admin_plaintext}");
    let ro_auth = format!("Bearer {ro_plaintext}");
    check_list_and_bearer_auth(&service, &admin_auth, &ro_auth)?;
    check_revocation(&service, &admin_token_id, &admin_auth)?;
    Ok(())
}
