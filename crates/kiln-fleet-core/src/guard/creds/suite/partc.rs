#[test]
fn enforces_revocation_view_core_for_actor_and_candidate_id() -> crate::types::CoreResult<()> {
    let policy = super::sample_policy();
    let req = super::sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    let active_snapshot = super::active_revocation_snapshot(&["unrelated-actor"])?;
    assert!(
        super::super::prepare_workload_token(
            &policy,
            &req,
            now_ms,
            "kid-1",
            Some(&active_snapshot)
        )
        .is_ok()
    );

    let revoked_actor_snap = super::active_revocation_snapshot(&["aspen3-worker"])?;
    assert!(matches!(
        super::super::prepare_workload_token(
            &policy,
            &req,
            now_ms,
            "kid-1",
            Some(&revoked_actor_snap)
        ),
        Err(ref err) if err.code == "workload_identity_revoked" && err.field == "actor"
    ));

    let revoked_candidate_snap = super::active_revocation_snapshot(&["cand-9f8e7d6c5b4a"])?;
    assert!(matches!(
        super::super::prepare_workload_token(
            &policy,
            &req,
            now_ms,
            "kid-1",
            Some(&revoked_candidate_snap)
        ),
        Err(ref err) if err.code == "workload_identity_revoked" && err.field == "candidate_id"
    ));
    Ok(())
}

#[test]
fn rejects_expired_early_partial_and_unverified_revocation_snapshots()
-> crate::types::CoreResult<()> {
    let policy = super::sample_policy();
    let req = super::sample_oidc_request();
    let now_ms = 1_700_001_000_000;

    let active_snapshot = super::active_revocation_snapshot(&["unrelated-actor"])?;
    assert!(matches!(
        super::super::prepare_workload_token(
            &policy,
            &req,
            1_700_003_601_000,
            "kid-1",
            Some(&active_snapshot)
        ),
        Err(ref err) if err.code == "workload_identity_revocation_untrusted"
    ));
    assert!(matches!(
        super::super::prepare_workload_token(
            &policy,
            &req,
            1_699_999_999_000,
            "kid-1",
            Some(&active_snapshot)
        ),
        Err(ref err) if err.code == "workload_identity_revocation_untrusted"
    ));

    let partial_snapshot =
        crate::admission::admit_revocation_snapshot(&crate::admission::RevocationSnapshotInput {
            source_id: "kiln-workload-revocations",
            generation: 7,
            observed_at_secs: 1_700_000_050,
            effective_from_secs: 1_700_000_000,
            expires_at_secs: 1_700_003_600,
            completeness: revocation_view_core::CompletenessObservation::Partial,
            authenticity: revocation_view_core::AuthenticityObservation::Verified,
            revoked_actors: &[],
            max_entries: 64,
            current_rv: 1,
        })
        .map_err(|err| crate::support::refusal(&err.code, "snapshot", &err.message))?;
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &req, now_ms, "kid-1", Some(&partial_snapshot)),
        Err(ref err) if err.code == "workload_identity_revocation_untrusted"
    ));

    let unverified_snapshot =
        crate::admission::admit_revocation_snapshot(&crate::admission::RevocationSnapshotInput {
            source_id: "kiln-workload-revocations",
            generation: 7,
            observed_at_secs: 1_700_000_050,
            effective_from_secs: 1_700_000_000,
            expires_at_secs: 1_700_003_600,
            completeness: revocation_view_core::CompletenessObservation::Complete,
            authenticity: revocation_view_core::AuthenticityObservation::Unverified,
            revoked_actors: &[],
            max_entries: 64,
            current_rv: 1,
        })
        .map_err(|err| crate::support::refusal(&err.code, "snapshot", &err.message))?;
    assert!(matches!(
        super::super::prepare_workload_token(
            &policy,
            &req,
            now_ms,
            "kid-1",
            Some(&unverified_snapshot)
        ),
        Err(ref err) if err.code == "workload_identity_revocation_untrusted"
    ));
    Ok(())
}

#[test]
fn builds_oidc_discovery_and_ed25519_jwks_documents() -> crate::types::CoreResult<()> {
    let discovery = super::super::build_oidc_discovery("https://kiln.onix.example/")?;
    assert_eq!(discovery.issuer, "https://kiln.onix.example/");
    assert_eq!(discovery.jwks_uri, "https://kiln.onix.example/jwks.json");
    assert_eq!(
        discovery.id_token_signing_alg_values_supported,
        alloc::vec![alloc::string::String::from("EdDSA")]
    );
    assert_eq!(
        discovery.subject_types_supported,
        alloc::vec![alloc::string::String::from("public")]
    );
    assert_eq!(
        discovery.response_types_supported,
        alloc::vec![alloc::string::String::from("id_token")]
    );
    assert!(
        discovery
            .claims_supported
            .iter()
            .any(|c| c == "candidate_id")
    );
    assert!(
        discovery
            .claims_supported
            .iter()
            .any(|c| c == "ucan_version")
    );
    assert_eq!(
        super::super::build_oidc_discovery("not-a-url")
            .err()
            .map(|e| e.code),
        Some(alloc::string::String::from("workload_identity_issuer"))
    );

    let pubkey = [0x42u8; 32];
    let jwks = super::super::build_ed25519_jwks("ed25519-main", &pubkey)?;
    assert_eq!(jwks.keys.len(), 1);
    let jwk = jwks
        .keys
        .first()
        .ok_or_else(|| crate::support::refusal("test", "jwks", "missing key"))?;
    assert_eq!(jwk.kty, "OKP");
    assert_eq!(jwk.crv, "Ed25519");
    assert_eq!(jwk.key_use, "sig");
    assert_eq!(jwk.alg, "EdDSA");
    assert_eq!(jwk.kid, "ed25519-main");
    assert_eq!(jwk.x, super::super::base64url_encode(&pubkey));

    let jwk_json = serde_json::to_value(jwk)
        .map_err(|_| crate::support::refusal("test", "jwk", "serialize failed"))?;
    assert_eq!(jwk_json.get("use"), Some(&serde_json::json!("sig")));
    assert_eq!(
        super::super::build_ed25519_jwks("", &pubkey)
            .err()
            .map(|e| e.code),
        Some(alloc::string::String::from("workload_identity_kid"))
    );
    Ok(())
}

#[test]
fn assembles_three_part_compact_jws() -> crate::types::CoreResult<()> {
    let policy = super::sample_policy();
    let req = super::sample_ucan_request();
    let prepared =
        super::super::prepare_workload_token(&policy, &req, 1_700_001_000_000, "kid-1", None)?;

    let sig = [0xABu8; 64];
    let token = super::super::assemble_signed_jwt(&prepared, &sig);
    let parts: alloc::vec::Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(
        parts.first().copied(),
        Some(prepared.protected_header_b64.as_str())
    );
    assert_eq!(parts.get(1).copied(), Some(prepared.payload_b64.as_str()));
    let expected_sig = super::super::base64url_encode(&sig);
    assert_eq!(expected_sig.len(), 86);
    assert_eq!(parts.get(2).copied(), Some(expected_sig.as_str()));
    Ok(())
}
