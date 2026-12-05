#[test]
fn mint_and_verify_roundtrip_with_clean_snapshot() -> crate::types::CoreResult<()> {
    let spec = super::mint_spec(
        super::super::TokenRole::RepoWriter,
        alloc::vec![alloc::string::String::from("OnixResearch/kiln")],
        Some(3_600),
    );
    let record = super::super::mint_api_token_record(&spec, super::VALID_TOKEN_A, super::NOW_MS)?;
    assert_eq!(record.token_id.len(), 64);
    assert_eq!(record.digest_blake3.len(), 64);
    assert_eq!(record.created_ms, super::NOW_MS);
    assert_eq!(record.expires_ms, super::NOW_MS + 3_600_000);
    assert_eq!(record.revoked_at_ms, None);

    let snapshot = super::active_revocation_snapshot(&["some-other-revoked-actor"])
        .map_err(|err| crate::support::refusal(&err.code, "snapshot", &err.message))?;
    let verified = super::super::verify_api_token(&super::super::VerifyApiTokenInput {
        plaintext: super::VALID_TOKEN_A,
        records: core::slice::from_ref(&record),
        action: super::super::ApiTokenAction::ManageClaims,
        repository: Some("onixresearch/KILN"),
        now_ms: super::NOW_MS + 10_000,
        revocation_snapshot: Some(&snapshot),
    })?;

    assert_eq!(
        verified,
        super::super::ApiTokenAuthResult {
            token_id: record.token_id,
            owner: alloc::string::String::from("britton-desktop"),
            role: super::super::TokenRole::RepoWriter,
        }
    );

    let default_record = super::super::mint_api_token_record(
        &super::mint_spec(
            super::super::TokenRole::ReadOnly,
            alloc::vec![alloc::string::String::from("*")],
            None,
        ),
        super::VALID_TOKEN_B,
        super::NOW_MS,
    )?;
    assert_eq!(
        default_record.expires_ms,
        super::NOW_MS + super::super::DEFAULT_TOKEN_TTL_SECS * 1_000
    );
    Ok(())
}

#[test]
fn hash_api_token_validates_prefix_bounds_and_charset() -> crate::types::CoreResult<()> {
    let digest_a = super::super::hash_api_token(super::VALID_TOKEN_A)?;
    let digest_a_again = super::super::hash_api_token(super::VALID_TOKEN_A)?;
    let digest_b = super::super::hash_api_token(super::VALID_TOKEN_B)?;
    assert_eq!(digest_a, digest_a_again);
    assert_ne!(digest_a, digest_b);
    assert_eq!(digest_a.len(), 64);

    assert!(matches!(
        super::super::hash_api_token("bad_prefix_0123456789abcdef"),
        Err(ref err) if err.code == "fleet_token_prefix"
    ));

    let short = "kiln_short_123456";
    assert!(short.len() < super::super::MIN_API_TOKEN_BYTES);
    assert!(matches!(
        super::super::hash_api_token(short),
        Err(ref err) if err.code == "fleet_token_format"
    ));

    let mut long = alloc::string::String::from(super::super::API_TOKEN_PREFIX);
    long.push_str(&"a".repeat(super::super::MAX_API_TOKEN_BYTES));
    assert!(matches!(
        super::super::hash_api_token(&long),
        Err(ref err) if err.code == "fleet_token_format"
    ));

    assert!(matches!(
        super::super::hash_api_token("kiln_has space_0123456789012"),
        Err(ref err) if err.code == "fleet_token_format"
    ));
    Ok(())
}

#[test]
fn mint_rejects_invalid_specs_and_bounds() {
    let bad_ttl_low = super::mint_spec(
        super::super::TokenRole::ReadOnly,
        alloc::vec![],
        Some(super::super::MIN_TOKEN_TTL_SECS - 1),
    );
    assert!(matches!(
        super::super::mint_api_token_record(&bad_ttl_low, super::VALID_TOKEN_A, super::NOW_MS),
        Err(ref err) if err.code == "fleet_token_ttl"
    ));

    let bad_ttl_high = super::mint_spec(
        super::super::TokenRole::ReadOnly,
        alloc::vec![],
        Some(super::super::MAX_TOKEN_TTL_SECS + 1),
    );
    assert!(matches!(
        super::super::mint_api_token_record(&bad_ttl_high, super::VALID_TOKEN_A, super::NOW_MS),
        Err(ref err) if err.code == "fleet_token_ttl"
    ));

    let bad_repo_pattern = super::mint_spec(
        super::super::TokenRole::RepoWriter,
        alloc::vec![alloc::string::String::from("OnixResearch/*/*")],
        Some(120),
    );
    assert!(matches!(
        super::super::mint_api_token_record(&bad_repo_pattern, super::VALID_TOKEN_A, super::NOW_MS),
        Err(ref err) if err.code == "fleet_token_repo_pattern"
    ));

    let too_many_repos: alloc::vec::Vec<alloc::string::String> = (0
        ..=super::super::MAX_TOKEN_REPOS)
        .map(|index| alloc::format!("onix/repo-{index}"))
        .collect();
    let excess_repos = super::mint_spec(
        super::super::TokenRole::RepoWriter,
        too_many_repos,
        Some(120),
    );
    assert!(matches!(
        super::super::mint_api_token_record(&excess_repos, super::VALID_TOKEN_A, super::NOW_MS),
        Err(ref err) if err.code == "fleet_token_repos_limit"
    ));

    let bad_label = super::super::ApiTokenMintSpec {
        label: alloc::string::String::from("  leading-space"),
        owner: alloc::string::String::from("britton-desktop"),
        role: super::super::TokenRole::ReadOnly,
        allowed_repos: alloc::vec![],
        ttl_secs: Some(120),
    };
    assert!(matches!(
        super::super::mint_api_token_record(&bad_label, super::VALID_TOKEN_A, super::NOW_MS),
        Err(ref err) if err.code == "fleet_token_label"
    ));
}

#[test]
fn chaos_regression_revoked_duplicate_record_dominates_unrevoked_copy()
-> crate::types::CoreResult<()> {
    let spec = super::super::ApiTokenMintSpec {
        label: alloc::string::String::from("dup-revoked"),
        owner: alloc::string::String::from("britton-desktop"),
        role: super::super::TokenRole::ReadOnly,
        allowed_repos: alloc::vec![alloc::string::String::from("onixresearch/kiln")],
        ttl_secs: Some(3_600),
    };
    let active = super::super::mint_api_token_record(&spec, super::VALID_TOKEN_A, super::NOW_MS)?;
    let revoked = super::super::revoke_api_token(&active, super::NOW_MS + 1_000)?;
    let records = alloc::vec![active, revoked];
    let res = super::super::verify_api_token(&super::super::VerifyApiTokenInput {
        plaintext: super::VALID_TOKEN_A,
        records: &records,
        action: super::super::ApiTokenAction::ReadFleet,
        repository: Some("onixresearch/kiln"),
        now_ms: super::NOW_MS + 2_000,
        revocation_snapshot: None,
    });
    assert!(matches!(res, Err(ref err) if err.code == "fleet_token_revoked"));
    Ok(())
}
