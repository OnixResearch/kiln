#[test]
fn verify_rejects_digest_mismatch_and_expired_tokens() -> crate::types::CoreResult<()> {
    let record = super::super::mint_api_token_record(
        &super::mint_spec(
            super::super::TokenRole::Admin,
            alloc::vec![alloc::string::String::from("*")],
            Some(120),
        ),
        super::VALID_TOKEN_A,
        super::NOW_MS,
    )?;

    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_B,
            records: core::slice::from_ref(&record),
            action: super::super::ApiTokenAction::ReadFleet,
            repository: None,
            now_ms: super::NOW_MS + 1_000,
            revocation_snapshot: None,
        }),
        Err(ref err) if err.code == "fleet_token_invalid"
    ));

    let mut tampered = record.clone();
    tampered.digest_blake3 = "0".repeat(64);
    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: &[tampered],
            action: super::super::ApiTokenAction::ReadFleet,
            repository: None,
            now_ms: super::NOW_MS + 1_000,
            revocation_snapshot: None,
        }),
        Err(ref err) if err.code == "fleet_token_invalid"
    ));

    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: core::slice::from_ref(&record),
            action: super::super::ApiTokenAction::ReadFleet,
            repository: None,
            now_ms: record.expires_ms,
            revocation_snapshot: None,
        }),
        Err(ref err) if err.code == "fleet_token_expired"
    ));
    Ok(())
}

#[test]
fn verify_rejects_direct_and_token_id_revocation() -> crate::types::CoreResult<()> {
    let record = super::super::mint_api_token_record(
        &super::mint_spec(
            super::super::TokenRole::Admin,
            alloc::vec![alloc::string::String::from("*")],
            Some(3_600),
        ),
        super::VALID_TOKEN_A,
        super::NOW_MS,
    )?;

    let revoked = super::super::revoke_api_token(&record, super::NOW_MS + 5_000)?;
    assert_eq!(revoked.revoked_at_ms, Some(super::NOW_MS + 5_000));
    assert!(matches!(
        super::super::revoke_api_token(&revoked, super::NOW_MS + 6_000),
        Err(ref err) if err.code == "fleet_token_already_revoked"
    ));
    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: &[revoked],
            action: super::super::ApiTokenAction::ReadFleet,
            repository: None,
            now_ms: super::NOW_MS + 10_000,
            revocation_snapshot: None,
        }),
        Err(ref err) if err.code == "fleet_token_revoked"
    ));

    let by_token_snapshot = super::active_revocation_snapshot(&[&record.token_id])
        .map_err(|err| crate::support::refusal(&err.code, "snapshot", &err.message))?;
    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: core::slice::from_ref(&record),
            action: super::super::ApiTokenAction::ReadFleet,
            repository: None,
            now_ms: super::NOW_MS + 10_000,
            revocation_snapshot: Some(&by_token_snapshot),
        }),
        Err(ref err) if err.code == "fleet_token_revoked" && err.field == "token_id"
    ));
    Ok(())
}

#[test]
fn verify_rejects_owner_and_untrusted_snapshot_revocation() -> crate::types::CoreResult<()> {
    let record = super::super::mint_api_token_record(
        &super::mint_spec(
            super::super::TokenRole::Admin,
            alloc::vec![alloc::string::String::from("*")],
            Some(3_600),
        ),
        super::VALID_TOKEN_A,
        super::NOW_MS,
    )?;

    let by_owner_snapshot = super::active_revocation_snapshot(&[&record.owner])
        .map_err(|err| crate::support::refusal(&err.code, "snapshot", &err.message))?;
    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: core::slice::from_ref(&record),
            action: super::super::ApiTokenAction::ReadFleet,
            repository: None,
            now_ms: super::NOW_MS + 10_000,
            revocation_snapshot: Some(&by_owner_snapshot),
        }),
        Err(ref err) if err.code == "fleet_token_revoked" && err.field == "owner"
    ));

    let partial_snapshot =
        crate::admission::admit_revocation_snapshot(&crate::admission::RevocationSnapshotInput {
            source_id: "kiln-token-authority",
            generation: 4,
            observed_at_secs: 1_700_000_500,
            effective_from_secs: 1_700_000_000,
            expires_at_secs: 1_700_005_000,
            completeness: revocation_view_core::CompletenessObservation::Partial,
            authenticity: revocation_view_core::AuthenticityObservation::Verified,
            revoked_actors: &[],
            max_entries: 64,
            current_rv: 1,
        })
        .map_err(|err| crate::support::refusal(&err.code, "snapshot", &err.message))?;
    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: &[record],
            action: super::super::ApiTokenAction::ReadFleet,
            repository: None,
            now_ms: super::NOW_MS + 10_000,
            revocation_snapshot: Some(&partial_snapshot),
        }),
        Err(ref err) if err.code == "fleet_revocation_view_untrusted"
    ));
    Ok(())
}
