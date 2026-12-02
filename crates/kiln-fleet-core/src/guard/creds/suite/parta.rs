#[test]
fn base64url_encode_matches_rfc4648_vectors_and_urlsafe_alphabet() {
    let vectors: [(&[u8], &str); 10] = [
        (b"", ""),
        (b"f", "Zg"),
        (b"fo", "Zm8"),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg"),
        (b"fooba", "Zm9vYmE"),
        (b"foobar", "Zm9vYmFy"),
        (&[0xfb], "-w"),
        (&[0xff], "_w"),
        (&[0xfb, 0xff, 0xbf], "-_-_"),
    ];
    for (raw, expected) in vectors {
        let encoded = super::super::base64url_encode(raw);
        assert_eq!(encoded, expected);
        assert!(!encoded.contains('='));
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
        assert_eq!(
            super::base64url_decode_for_test(&encoded).as_deref(),
            Some(raw)
        );
    }
}

#[test]
fn prepares_valid_oidc_jwt_with_exact_claims_and_header() -> crate::types::CoreResult<()> {
    let policy = super::sample_policy();
    let req = super::sample_oidc_request();
    let now_ms = 1_700_001_000_500;

    let prepared =
        super::super::prepare_workload_token(&policy, &req, now_ms, "ed25519-key-2026", None)?;
    assert_eq!(prepared.claims.iss, "https://kiln.onix.example");
    assert_eq!(prepared.claims.aud, "https://vault.onix.example");
    assert_eq!(
        prepared.claims.sub,
        "repo:OnixResearch/kiln:branch:main:candidate:cand-9f8e7d6c5b4a:actor:aspen3-worker"
    );
    assert_eq!(prepared.claims.iat, 1_700_001_000);
    assert_eq!(prepared.claims.nbf, 1_700_001_000);
    assert_eq!(
        prepared.claims.exp,
        1_700_001_000 + super::super::DEFAULT_WORKLOAD_TOKEN_TTL_SECS
    );
    assert_eq!(
        prepared.expires_ms,
        now_ms + super::super::DEFAULT_WORKLOAD_TOKEN_TTL_SECS * 1_000
    );
    assert_eq!(prepared.claims.jti, prepared.jti);
    assert_eq!(prepared.jti.len(), 64);
    assert_eq!(prepared.claims.repository, req.repository);
    assert_eq!(prepared.claims.revision, req.revision);
    assert_eq!(prepared.claims.branch, req.branch);
    assert_eq!(prepared.claims.candidate_id, req.candidate_id);
    assert_eq!(prepared.claims.attempt_id, req.attempt_id);
    assert_eq!(prepared.claims.fence, req.fence);
    assert_eq!(prepared.claims.actor, req.actor);
    assert!(!prepared.claims.is_pull_request);
    assert_eq!(prepared.claims.ucan_version, None);
    assert!(prepared.claims.att.is_empty());
    assert_eq!(
        prepared.signing_input,
        alloc::format!("{}.{}", prepared.protected_header_b64, prepared.payload_b64)
    );

    let header_bytes = super::base64url_decode_for_test(&prepared.protected_header_b64)
        .ok_or_else(|| crate::support::refusal("test", "header", "decode failed"))?;
    let header_json: serde_json::Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| crate::support::refusal("test", "header", "json failed"))?;
    assert_eq!(header_json.get("alg"), Some(&serde_json::json!("EdDSA")));
    assert_eq!(header_json.get("typ"), Some(&serde_json::json!("JWT")));
    assert_eq!(
        header_json.get("kid"),
        Some(&serde_json::json!("ed25519-key-2026"))
    );

    let payload_bytes = super::base64url_decode_for_test(&prepared.payload_b64)
        .ok_or_else(|| crate::support::refusal("test", "payload", "decode failed"))?;
    let decoded_claims: super::super::WorkloadTokenClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| crate::support::refusal("test", "payload", "json failed"))?;
    assert_eq!(decoded_claims, prepared.claims);
    Ok(())
}

#[test]
fn prepares_valid_ucan_token_and_enforces_capability_bounds() -> crate::types::CoreResult<()> {
    let policy = super::sample_policy();
    let req = super::sample_ucan_request();
    let now_ms = 1_700_001_000_000;

    let prepared = super::super::prepare_workload_token(&policy, &req, now_ms, "ucan-key-1", None)?;
    assert_eq!(
        prepared.claims.ucan_version.as_deref(),
        Some(super::super::UCAN_SPEC_VERSION)
    );
    assert_eq!(prepared.claims.att, req.requested_capabilities);
    assert_eq!(prepared.claims.exp, 1_700_001_000 + 120);
    assert_eq!(prepared.expires_ms, now_ms + 120_000);

    let header_bytes = super::base64url_decode_for_test(&prepared.protected_header_b64)
        .ok_or_else(|| crate::support::refusal("test", "header", "decode failed"))?;
    let header_json: serde_json::Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| crate::support::refusal("test", "header", "json failed"))?;
    assert_eq!(header_json.get("alg"), Some(&serde_json::json!("EdDSA")));
    assert_eq!(header_json.get("typ"), Some(&serde_json::json!("ucan+jwt")));
    assert_eq!(
        header_json.get("kid"),
        Some(&serde_json::json!("ucan-key-1"))
    );

    let mut empty_caps = req.clone();
    empty_caps.requested_capabilities.clear();
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &empty_caps, now_ms, "ucan-key-1", None),
        Err(ref err) if err.code == "workload_identity_ucan_capabilities"
    ));

    let mut too_many_caps = req.clone();
    too_many_caps.requested_capabilities = (0..=super::super::MAX_UCAN_CAPABILITIES)
        .map(|idx| super::super::UcanCapability {
            with: alloc::format!("kiln:resource:{idx}"),
            can: alloc::string::String::from("read"),
        })
        .collect();
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &too_many_caps, now_ms, "ucan-key-1", None),
        Err(ref err) if err.code == "workload_identity_ucan_capabilities"
    ));

    let mut bad_cap = req;
    bad_cap.requested_capabilities = alloc::vec![super::super::UcanCapability {
        with: alloc::string::String::new(),
        can: alloc::string::String::from("read"),
    }];
    assert!(matches!(
        super::super::prepare_workload_token(&policy, &bad_cap, now_ms, "ucan-key-1", None),
        Err(ref err) if err.code == "workload_identity_input"
    ));
    Ok(())
}
