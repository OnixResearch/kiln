use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use crate::{
    ClusterKek, EnvelopeEntropy, MAX_AUDIT_EVENTS, SecretAcl, SecretAuditAction,
    SecretAuditOutcome, SecretCatalog, SecretError, SecretId, SecretPlaintext, SecretScope,
    open_secret, seal_secret, seal_secret_with_entropy,
};

fn test_kek(seed: u8) -> ClusterKek {
    ClusterKek::from_bytes([seed; 32])
}

fn shared_id() -> Result<SecretId, SecretError> {
    SecretId::new(SecretScope::Shared, "postgres", "db-password")
}

fn machine_id(host: &str) -> Result<SecretId, SecretError> {
    SecretId::new(
        SecretScope::Machine(host.to_string()),
        "wireguard",
        "private-key",
    )
}

fn acl_for(machines: &[&str], units: &[&str]) -> SecretAcl {
    SecretAcl {
        allowed_machines: machines.iter().map(|s| (*s).to_string()).collect(),
        allowed_units: units.iter().map(|s| (*s).to_string()).collect(),
        max_lease_secs: 900,
        allow_offline_cache: false,
    }
}

#[test]
fn round_trip_seal_and_open_succeeds() -> Result<(), SecretError> {
    let kek = test_kek(0x42);
    let id = shared_id()?;
    let plaintext = b"super-secret-postgres-password-123!";
    let envelope = seal_secret(&kek, &id, 1, plaintext, 1_700_000_000_000)?;
    let opened = open_secret(&kek, &id, &envelope)?;
    assert_eq!(opened.as_bytes(), plaintext);
    Ok(())
}

#[test]
fn tampered_ciphertext_and_wrong_kek_are_rejected() -> Result<(), SecretError> {
    let kek = test_kek(0x11);
    let wrong_kek = test_kek(0x22);
    let id = shared_id()?;
    let envelope = seal_secret(&kek, &id, 1, b"top-secret", 100)?;

    // Wrong KEK rejected.
    assert!(matches!(
        open_secret(&wrong_kek, &id, &envelope),
        Err(SecretError::Crypto(_))
    ));

    // Single bit flip in ciphertext rejected.
    let mut tampered_ct = envelope.clone();
    if let Some(first) = tampered_ct.ciphertext.first_mut() {
        *first ^= 0x01;
    }
    assert!(matches!(
        open_secret(&kek, &id, &tampered_ct),
        Err(SecretError::Crypto(_))
    ));

    // Single bit flip in wrapped DEK rejected.
    let mut tampered_dek = envelope.clone();
    if let Some(first) = tampered_dek.wrapped_dek.first_mut() {
        *first ^= 0x80;
    }
    assert!(matches!(
        open_secret(&kek, &id, &tampered_dek),
        Err(SecretError::Crypto(_))
    ));

    // Tampered ciphertext even if commitment recomputed still fails AEAD tag.
    let mut recomputed = tampered_ct;
    recomputed.ciphertext_blake3 = crate::envelope::compute_ciphertext_blake3(&recomputed);
    assert!(matches!(
        open_secret(&kek, &id, &recomputed),
        Err(SecretError::Crypto(_))
    ));
    Ok(())
}

#[test]
fn wrong_aad_secret_id_or_version_is_rejected() -> Result<(), SecretError> {
    let kek = test_kek(0x33);
    let id_a = shared_id()?;
    let id_b = SecretId::new(SecretScope::Shared, "postgres", "other-password")?;
    let envelope = seal_secret(&kek, &id_a, 1, b"bound-to-a-v1", 500)?;

    // Opening under another SecretId fails AAD binding.
    assert!(matches!(
        open_secret(&kek, &id_b, &envelope),
        Err(SecretError::Crypto(_))
    ));

    // Mutating version breaks AAD binding.
    let mut wrong_ver = envelope.clone();
    wrong_ver.version = 2;
    assert!(matches!(
        open_secret(&kek, &id_a, &wrong_ver),
        Err(SecretError::Crypto(_))
    ));

    // Even if aad_blake3 & ciphertext_blake3 are forged for v2, AEAD rejects!
    let mut forged = envelope;
    forged.version = 2;
    forged.aad_blake3 = crate::envelope::compute_aad_blake3(&id_a, 2);
    forged.ciphertext_blake3 = crate::envelope::compute_ciphertext_blake3(&forged);
    assert!(matches!(
        open_secret(&kek, &id_a, &forged),
        Err(SecretError::Crypto(_))
    ));
    Ok(())
}

#[test]
fn secret_id_validation_rejects_traversal_and_bad_slugs() {
    assert!(SecretId::parse("shared/postgres/password").is_ok());
    assert!(SecretId::parse("machine:aspen3/wireguard/key.priv").is_ok());

    for bad in [
        "",
        "shared/postgres",
        "shared/postgres/a/b",
        "shared/../password",
        "shared/postgres/..secret",
        "shared/.hidden/password",
        "unknown:host/a/b",
        "machine:/a/b",
        "shared/bad space/file",
        "shared/bad\\slash/file",
        "shared/a/",
    ] {
        assert!(SecretId::parse(bad).is_err(), "expected reject for `{bad}`");
    }
}

#[test]
fn catalog_acl_machine_unit_revocation_and_version_rollback() -> Result<(), SecretError> {
    let kek = test_kek(0x77);
    let mut catalog = SecretCatalog::new();
    let id = shared_id()?;
    let acl = acl_for(&["aspen2", "aspen3"], &["postgres.service"]);

    let env1 = seal_secret(&kek, &id, 1, b"pw-v1", 1_000)?;
    let notif1 = catalog.put_or_rotate(id.clone(), env1, acl.clone(), "britton", 1_000)?;
    assert_eq!(notif1.version, 1);
    assert!(notif1.affected_machines.contains("aspen2"));
    assert!(notif1.affected_machines.contains("aspen3"));
    assert!(notif1.affected_units.contains("postgres.service"));

    // Authorized fetch succeeds.
    let fetched = catalog.authorize_fetch(&id, "aspen3", "postgres.service", 1_100)?;
    assert_eq!(fetched.envelope.version, 1);
    assert_eq!(
        open_secret(&kek, &id, &fetched.envelope)?.as_bytes(),
        b"pw-v1"
    );

    // Wrong unit denied + audited.
    let err = catalog.authorize_fetch(&id, "aspen3", "nginx.service", 1_200);
    assert!(matches!(err, Err(SecretError::Unauthorized(_))));

    // Wrong machine denied + audited.
    let err = catalog.authorize_fetch(&id, "rogue-host", "postgres.service", 1_300);
    assert!(matches!(err, Err(SecretError::Unauthorized(_))));

    // Version rollback (v1 again) rejected.
    let rollback = seal_secret(&kek, &id, 1, b"pw-rollback", 1_400)?;
    assert!(matches!(
        catalog.put_or_rotate(id.clone(), rollback, acl.clone(), "britton", 1_400),
        Err(SecretError::VersionMismatch {
            expected: 2,
            provided: 1
        })
    ));

    // Version skip (v3 instead of v2) rejected.
    let skip = seal_secret(&kek, &id, 3, b"pw-skip", 1_400)?;
    assert!(matches!(
        catalog.put_or_rotate(id.clone(), skip, acl.clone(), "britton", 1_400),
        Err(SecretError::VersionMismatch {
            expected: 2,
            provided: 3
        })
    ));

    // Monotonic rotation to v2 succeeds.
    let env2 = seal_secret(&kek, &id, 2, b"pw-v2", 1_500)?;
    let notif2 = catalog.put_or_rotate(id.clone(), env2, acl, "britton", 1_500)?;
    assert_eq!(notif2.version, 2);

    // Revoke aspen3 -> instant denial!
    catalog.revoke_machine("aspen3", "britton", "compromised", 1_600)?;
    assert!(catalog.is_machine_revoked("aspen3"));
    let err = catalog.authorize_fetch(&id, "aspen3", "postgres.service", 1_700);
    assert!(matches!(err, Err(SecretError::MachineRevoked(_))));

    // aspen2 still allowed!
    let ok2 = catalog.authorize_fetch(&id, "aspen2", "postgres.service", 1_750)?;
    assert_eq!(open_secret(&kek, &id, &ok2.envelope)?.as_bytes(), b"pw-v2");

    // Restore aspen3 -> allowed again!
    assert!(catalog.restore_machine("aspen3", "britton", 1_800)?);
    let ok3 = catalog.authorize_fetch(&id, "aspen3", "postgres.service", 1_900)?;
    assert_eq!(open_secret(&kek, &id, &ok3.envelope)?.as_bytes(), b"pw-v2");

    // Machine-scoped secret strictly binds to owner machine.
    let mid = machine_id("aspen2")?;
    let macl = SecretAcl {
        allowed_machines: BTreeSet::new(),
        allowed_units: ["wg-quick@wg0.service".to_string()].into_iter().collect(),
        max_lease_secs: 600,
        allow_offline_cache: true,
    };
    let menv = seal_secret(&kek, &mid, 1, b"wg-key-aspen2", 2_000)?;
    let mnotif = catalog.put_or_rotate(mid.clone(), menv, macl, "britton", 2_000)?;
    assert_eq!(
        mnotif.affected_machines,
        ["aspen2".to_string()].into_iter().collect()
    );
    assert!(
        catalog
            .authorize_fetch(&mid, "aspen2", "wg-quick@wg0.service", 2_100)
            .is_ok()
    );
    assert!(matches!(
        catalog.authorize_fetch(&mid, "aspen3", "wg-quick@wg0.service", 2_100),
        Err(SecretError::Unauthorized(_))
    ));

    // Audit log recorded allowed + denied events.
    let events = catalog.audit_log(100);
    assert!(events.iter().any(|e| e.action == SecretAuditAction::Put));
    assert!(events.iter().any(|e| e.action == SecretAuditAction::Rotate));
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.outcome, SecretAuditOutcome::Denied { reason } if reason == "unit_not_authorized"))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.outcome, SecretAuditOutcome::Denied { reason } if reason == "machine_revoked"))
    );
    Ok(())
}

#[test]
fn audit_ring_buffer_is_strictly_bounded() -> Result<(), SecretError> {
    let kek = test_kek(0x55);
    let mut catalog = SecretCatalog::new();
    let id = shared_id()?;
    let acl = acl_for(&["aspen2"], &["app.service"]);
    let env = seal_secret_with_entropy(
        &kek,
        &id,
        1,
        b"bounded",
        10,
        EnvelopeEntropy {
            dek: [0x11; 32],
            nonce: [0x22; 12],
            dek_nonce: [0x33; 12],
        },
    )?;
    catalog.put_or_rotate(id.clone(), env, acl, "britton", 10)?;

    let total_fetches = MAX_AUDIT_EVENTS + 250;
    for i in 0..total_fetches {
        let ts = 100 + u64::try_from(i).unwrap_or(0);
        let _ = catalog.authorize_fetch(&id, "aspen2", "app.service", ts)?;
    }

    assert_eq!(catalog.audit_len(), MAX_AUDIT_EVENTS);
    let log = catalog.audit_log(MAX_AUDIT_EVENTS + 100);
    assert_eq!(log.len(), MAX_AUDIT_EVENTS);
    let first_seq = log.first().map(|e| e.seq).unwrap_or(0);
    let last_seq = log.last().map(|e| e.seq).unwrap_or(0);
    assert_eq!(
        last_seq.saturating_sub(first_seq).saturating_add(1),
        u64::try_from(MAX_AUDIT_EVENTS).unwrap_or(0)
    );
    Ok(())
}

#[test]
fn debug_and_serialize_never_leak_plaintext_or_kek() -> Result<(), SecretError> {
    let kek = test_kek(0x9a);
    let marker = "SUPER_UNIQUE_PLAINTEXT_SENTINEL_99887766";
    let pt = SecretPlaintext::new(marker.as_bytes().to_vec());
    let pt_dbg = format!("{pt:?}");
    assert!(!pt_dbg.contains(marker));
    assert!(pt_dbg.contains("REDACTED"));

    let kek_dbg = format!("{kek:?}");
    assert!(!kek_dbg.contains("9a"));
    assert!(kek_dbg.contains("REDACTED"));

    let id = shared_id()?;
    let env = seal_secret(&kek, &id, 1, marker.as_bytes(), 42)?;
    let env_dbg = format!("{env:?}");
    assert!(!env_dbg.contains(marker));
    assert!(env_dbg.contains("REDACTED"));

    let mut catalog = SecretCatalog::new();
    let acl = acl_for(&["aspen2"], &["app.service"]);
    catalog.put_or_rotate(id, env, acl, "britton", 42)?;

    let catalog_json =
        serde_json::to_string(&catalog).map_err(|err| SecretError::validation(err.to_string()))?;
    assert!(!catalog_json.contains(marker));

    let metadata_json = serde_json::to_string(&catalog.list_metadata())
        .map_err(|err| SecretError::validation(err.to_string()))?;
    assert!(!metadata_json.contains(marker));
    assert!(!metadata_json.contains("wrapped_dek"));
    assert!(!metadata_json.contains("ciphertext\""));

    let audit_json = serde_json::to_string(&catalog.audit_log(100))
        .map_err(|err| SecretError::validation(err.to_string()))?;
    assert!(!audit_json.contains(marker));

    // Also verify catalog validates cleanly after JSON round-trip.
    let round_tripped: SecretCatalog = serde_json::from_str(&catalog_json)
        .map_err(|err| SecretError::validation(err.to_string()))?;
    round_tripped.validate()?;
    assert_eq!(round_tripped, catalog);

    // KEK hex parsing round-trip.
    let kek_hex = kek.to_hex();
    let parsed_kek = ClusterKek::from_raw_or_hex(kek_hex.as_bytes())?;
    assert_eq!(parsed_kek.as_bytes(), kek.as_bytes());
    assert!(ClusterKek::from_raw_or_hex(&[0_u8; 32]).is_err());

    let _: Vec<u8> = Vec::new();
    Ok(())
}

#[test]
fn empty_and_oversized_plaintexts_and_invalid_acls() -> Result<(), SecretError> {
    let kek = test_kek(0xab);
    let id = shared_id()?;

    // Empty plaintext round-trips cleanly.
    let env = seal_secret(&kek, &id, 1, b"", 1)?;
    let opened = open_secret(&kek, &id, &env)?;
    assert!(opened.is_empty());

    // Oversized plaintext (> 1 MiB) is rejected.
    let huge = alloc::vec![0x5a_u8; crate::MAX_PLAINTEXT_BYTES + 1];
    assert!(matches!(
        seal_secret(&kek, &id, 1, &huge, 1),
        Err(SecretError::Validation(_))
    ));

    // Empty allowed_units is rejected (fail-closed).
    let mut catalog = SecretCatalog::new();
    let no_units = SecretAcl {
        allowed_machines: ["aspen2".to_string()].into_iter().collect(),
        allowed_units: BTreeSet::new(),
        max_lease_secs: 60,
        allow_offline_cache: false,
    };
    assert!(matches!(
        catalog.put_or_rotate(id.clone(), env.clone(), no_units, "britton", 1),
        Err(SecretError::Validation(_))
    ));

    // Shared secret with empty allowed_machines is rejected.
    let no_machines = SecretAcl {
        allowed_machines: BTreeSet::new(),
        allowed_units: ["app.service".to_string()].into_iter().collect(),
        max_lease_secs: 60,
        allow_offline_cache: false,
    };
    assert!(matches!(
        catalog.put_or_rotate(id.clone(), env.clone(), no_machines, "britton", 1),
        Err(SecretError::Validation(_))
    ));

    // Zero lease is rejected.
    let zero_lease = SecretAcl {
        allowed_machines: ["aspen2".to_string()].into_iter().collect(),
        allowed_units: ["app.service".to_string()].into_iter().collect(),
        max_lease_secs: 0,
        allow_offline_cache: false,
    };
    assert!(matches!(
        catalog.put_or_rotate(id.clone(), env, zero_lease, "britton", 1),
        Err(SecretError::Validation(_))
    ));

    // Display / parse round-trip.
    let formatted = format!("{id}");
    assert_eq!(SecretId::parse(&formatted)?, id);
    let mid = machine_id("aspen2")?;
    assert_eq!(SecretId::parse(&format!("{mid}"))?, mid);
    Ok(())
}
