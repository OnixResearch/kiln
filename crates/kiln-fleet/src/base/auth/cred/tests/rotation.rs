#[test]
fn load_or_create_persists_keys_across_reloads_with_0600_mode() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let key_path = dir
        .path()
        .join("nested")
        .join("workload-identity-keys.json");
    let now_ms = 1_750_000_000_000;

    let first = super::super::WorkloadIdentityIssuer::load_or_create(
        &key_path,
        "https://kiln.internal:8095".to_owned(),
        vec!["kiln-deploy".to_owned()],
    )?;
    assert!(key_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&key_path)
            .map_err(|error| error.to_string())?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "persisted key file must be mode 0o600");
    }

    let (token_before, _) = first.issue_token(
        &super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt),
        now_ms,
    )?;
    let reloaded = super::super::WorkloadIdentityIssuer::load_or_create(
        &key_path,
        "https://kiln.internal:8095".to_owned(),
        vec!["kiln-deploy".to_owned()],
    )?;
    assert_eq!(reloaded.kid(), first.kid());
    assert_eq!(reloaded.jwks_document()?, first.jwks_document()?);

    let claims = super::verify_jwt_with_jwks(&token_before, &reloaded.jwks_document()?)?;
    assert_eq!(
        claims.get("aud").and_then(serde_json::Value::as_str),
        Some("kiln-deploy")
    );
    Ok(())
}

#[test]
fn rotate_key_preserves_old_token_verification_and_bounds_ring() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let key_path = dir.path().join("workload-identity-keys.json");
    let now_ms = 1_750_000_000_000;

    let mut issuer = super::super::WorkloadIdentityIssuer::load_or_create(
        &key_path,
        "https://kiln.internal:8095".to_owned(),
        vec!["kiln-deploy".to_owned()],
    )?;
    let kid0 = issuer.kid().to_owned();
    let (tok0, _) = issuer.issue_token(
        &super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt),
        now_ms,
    )?;
    assert_eq!(super::jwt_header_kid(&tok0)?, kid0);

    let kid1 = issuer.rotate_key(Some(&key_path))?;
    assert_ne!(kid1, kid0);
    assert_eq!(issuer.kid(), kid1);
    let jwks_after_1 = issuer.jwks_document()?;
    assert_eq!(jwks_after_1.keys.len(), 2);
    let (tok1, _) = issuer.issue_token(
        &super::sample_request(kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt),
        now_ms.saturating_add(1),
    )?;
    assert_eq!(super::jwt_header_kid(&tok1)?, kid1);
    let _claims0 = super::verify_jwt_with_jwks(&tok0, &jwks_after_1)?;
    let _claims1 = super::verify_jwt_with_jwks(&tok1, &jwks_after_1)?;

    let reloaded = super::super::WorkloadIdentityIssuer::load_or_create(
        &key_path,
        "https://kiln.internal:8095".to_owned(),
        vec!["kiln-deploy".to_owned()],
    )?;
    assert_eq!(reloaded.kid(), kid1);
    assert_eq!(reloaded.jwks_document()?, jwks_after_1);

    let mut kids = Vec::with_capacity(5);
    kids.push(kid0);
    kids.push(kid1);
    for step in 2..=4 {
        let next_kid = issuer.rotate_key(Some(&key_path))?;
        kids.push(next_kid);
        let jwks = issuer.jwks_document()?;
        assert!(
            jwks.keys.len() <= 1_usize.saturating_add(super::super::MAX_PREVIOUS_VERIFICATION_KEYS),
            "step {step}: JWKS exceeded bound"
        );
    }
    let final_jwks = issuer.jwks_document()?;
    assert_eq!(
        final_jwks.keys.len(),
        1_usize.saturating_add(super::super::MAX_PREVIOUS_VERIFICATION_KEYS)
    );
    assert!(super::verify_jwt_with_jwks(&tok0, &final_jwks).is_err());
    let _claims_tok1 = super::verify_jwt_with_jwks(&tok1, &final_jwks)?;
    Ok(())
}

#[test]
fn load_or_create_rejects_corrupt_oversized_and_excess_previous_key_files() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let corrupt = dir.path().join("corrupt.json");
    std::fs::write(&corrupt, b"{not valid json").map_err(|error| error.to_string())?;
    assert!(
        super::super::WorkloadIdentityIssuer::load_or_create(
            &corrupt,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )
        .is_err()
    );

    let bad_hex = dir.path().join("bad-hex.json");
    std::fs::write(&bad_hex, br#"{"active_seed_hex":"zzzz"}"#)
        .map_err(|error| error.to_string())?;
    assert!(
        super::super::WorkloadIdentityIssuer::load_or_create(
            &bad_hex,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )
        .is_err()
    );

    let oversized = dir.path().join("oversized.json");
    let pad_len = usize::try_from(super::super::MAX_KEY_FILE_BYTES)
        .map_err(|error| error.to_string())?
        .saturating_add(16);
    std::fs::write(&oversized, vec![b' '; pad_len]).map_err(|error| error.to_string())?;
    assert!(
        super::super::WorkloadIdentityIssuer::load_or_create(
            &oversized,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )
        .is_err()
    );

    let valid_seed_hex = super::super::material::encode_hex(&[7u8; 32]);
    let valid_pub_hex = super::super::material::encode_hex(
        ed25519_dalek::SigningKey::from_bytes(&[9u8; 32])
            .verifying_key()
            .as_bytes(),
    );
    let too_many_prev = dir.path().join("too-many-prev.json");
    let payload = serde_json::json!({
        "schema": super::super::WORKLOAD_KEY_SCHEMA,
        "active_seed_hex": valid_seed_hex,
        "previous_public_keys_hex": [
            valid_pub_hex,
            valid_pub_hex,
            valid_pub_hex,
            valid_pub_hex
        ]
    });
    std::fs::write(
        &too_many_prev,
        serde_json::to_vec(&payload).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    assert!(
        super::super::WorkloadIdentityIssuer::load_or_create(
            &too_many_prev,
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )
        .is_err()
    );
    Ok(())
}
