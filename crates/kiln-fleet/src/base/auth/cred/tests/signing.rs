#[test]
fn oidc_jwt_and_ucan_tokens_verify_strict_against_exported_jwks() -> Result<(), String> {
    let issuer = super::super::WorkloadIdentityIssuer::new_ephemeral(
        "https://kiln.internal:8095".to_owned(),
        vec!["kiln-deploy".to_owned(), "nix-cache".to_owned()],
    )?;
    assert_eq!(issuer.kid().len(), super::super::material::KID_HEX_LEN);

    let debug_text = format!("{issuer:?}");
    assert!(debug_text.contains("<redacted>"));
    assert!(debug_text.contains(issuer.kid()));

    let discovery = issuer.discovery_document()?;
    assert_eq!(discovery.issuer, "https://kiln.internal:8095");
    assert_eq!(discovery.jwks_uri, "https://kiln.internal:8095/jwks.json");
    assert_eq!(
        discovery.id_token_signing_alg_values_supported,
        vec!["EdDSA"]
    );

    let jwks = issuer.jwks_document()?;
    assert_eq!(jwks.keys.len(), 1);
    let jwk = jwks
        .keys
        .first()
        .ok_or_else(|| "missing jwk entry".to_owned())?;
    assert_eq!(jwk.kty, "OKP");
    assert_eq!(jwk.crv, "Ed25519");
    assert_eq!(jwk.alg, "EdDSA");
    assert_eq!(jwk.kid, issuer.kid());

    let now_ms = 1_750_000_000_000;
    let (oidc_jwt, prepared_oidc) = issuer.issue_token(
        &super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt),
        now_ms,
    )?;
    let oidc_claims = super::verify_jwt_with_jwks(&oidc_jwt, &jwks)?;
    assert_eq!(
        oidc_claims.get("jti").and_then(serde_json::Value::as_str),
        Some(prepared_oidc.jti.as_str())
    );
    assert_eq!(
        oidc_claims.get("aud").and_then(serde_json::Value::as_str),
        Some("kiln-deploy")
    );
    assert_eq!(
        oidc_claims
            .get("candidate_id")
            .and_then(serde_json::Value::as_str),
        Some("cand-001")
    );

    let (ucan_jwt, prepared_ucan) = issuer.issue_token(
        &super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::Ucan),
        now_ms,
    )?;
    let ucan_claims = super::verify_jwt_with_jwks(&ucan_jwt, &jwks)?;
    assert_eq!(
        ucan_claims.get("jti").and_then(serde_json::Value::as_str),
        Some(prepared_ucan.jti.as_str())
    );
    assert_eq!(
        ucan_claims
            .get("ucan_version")
            .and_then(serde_json::Value::as_str),
        Some("0.10.0")
    );
    let att_count = ucan_claims
        .get("att")
        .and_then(serde_json::Value::as_array)
        .map(Vec::len);
    assert_eq!(att_count, Some(1));
    Ok(())
}

#[test]
fn policy_refusals_and_tampered_tokens_fail_closed() -> Result<(), String> {
    let bad_issuer = super::super::WorkloadIdentityIssuer::new_ephemeral(
        "not-a-url".to_owned(),
        vec!["aws".to_owned()],
    );
    assert!(bad_issuer.is_err());

    let issuer = super::super::WorkloadIdentityIssuer::new_ephemeral(
        "http://britton-desktop:8095".to_owned(),
        vec!["kiln-deploy".to_owned()],
    )?;
    let jwks = issuer.jwks_document()?;
    let now_ms = 1_750_000_000_000;

    let mut wrong_aud =
        super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt);
    wrong_aud.audience = "untrusted-cloud".to_owned();
    let err = issuer.issue_token(&wrong_aud, now_ms);
    assert!(
        err.as_ref()
            .is_err_and(|msg| msg.starts_with("workload_identity_audience:")),
        "expected audience refusal, got {err:?}"
    );

    let mut pr_req =
        super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt);
    pr_req.is_pull_request = true;
    let pr_err = issuer.issue_token(&pr_req, now_ms);
    assert!(
        pr_err
            .as_ref()
            .is_err_and(|msg| msg.starts_with("workload_identity_pr_denied:")),
        "expected PR refusal, got {pr_err:?}"
    );

    let mut empty_ucan =
        super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::Ucan);
    empty_ucan.requested_capabilities.clear();
    let ucan_err = issuer.issue_token(&empty_ucan, now_ms);
    assert!(
        ucan_err
            .as_ref()
            .is_err_and(|msg| msg.starts_with("workload_identity_ucan_capabilities:")),
        "expected UCAN capability refusal, got {ucan_err:?}"
    );

    let (jwt, _) = issuer.issue_token(
        &super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt),
        now_ms,
    )?;
    let parts: Vec<&str> = jwt.split('.').collect();
    let header = parts.first().copied().ok_or_else(|| "header".to_owned())?;
    let payload = parts.get(1).copied().ok_or_else(|| "payload".to_owned())?;
    let sig = parts.get(2).copied().ok_or_else(|| "sig".to_owned())?;
    let flipped_first = if payload.starts_with('A') { 'B' } else { 'A' };
    let payload_rest = payload.get(1..).unwrap_or_default();
    let tampered = format!("{header}.{flipped_first}{payload_rest}.{sig}");
    assert!(super::verify_jwt_with_jwks(&tampered, &jwks).is_err());
    Ok(())
}
