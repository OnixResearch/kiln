//! Unit tests for payload framing, request binding, and redaction.

#[test]
// r[verify kiln.implementation.authority.payload]
// r[verify kiln.implementation.authority.payload.scenario.fields]
fn payload_v2_binds_every_field_with_length_framing() {
    let launch = crate::types::ContentId::from_blake3_hex("ab".repeat(32))
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let digest = |operation, incarnation, effect, target, parts: &[&str]| {
        crate::guard::authz::payload_digest_v2(operation, incarnation, effect, target, parts)
    };
    let publish = kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish;
    let target = "refs/heads/kiln@absent";
    let base = digest(publish, Some(&launch), "effect-1", target, &["ab", "c"]);
    let variants = [
        digest(
            kiln_ci_core::authority_types::ProtectedOperation::IntegrationLand,
            Some(&launch),
            "effect-1",
            target,
            &["ab", "c"],
        ),
        digest(publish, None, "effect-1", target, &["ab", "c"]),
        digest(publish, Some(&launch), "effect-2", target, &["ab", "c"]),
        digest(
            publish,
            Some(&launch),
            "effect-1",
            "refs/heads/kiln@0123",
            &["ab", "c"],
        ),
        digest(publish, Some(&launch), "effect-1", target, &["a", "bc"]),
        digest(publish, Some(&launch), "effect-1", target, &["ab", "c", ""]),
    ];
    for variant in variants {
        assert_ne!(variant, base);
    }
    assert_eq!(
        digest(publish, Some(&launch), "effect-1", target, &["ab", "c"]),
        base,
        "a fresh invocation of the same effect recomputes the same digest"
    );
}

#[test]
// r[verify kiln.implementation.authority.binding.scenario.candidate]
fn authority_request_is_bounded_and_candidate_exact() {
    for operation in kiln_ci_core::authority_types::ProtectedOperation::ALL {
        let request = super::sample_request(operation);
        request
            .validate()
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(request.identity().is_ok());
    }
    let mut missing_candidate =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit);
    missing_candidate.candidate = [0; crate::guard::authz::AUTHORITY_DIGEST_BYTES];
    assert_eq!(
        missing_candidate.validate().err().map(|error| error.code),
        Some("authority_request_candidate".into())
    );
    let mut extra_candidate =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::Dispatch);
    extra_candidate.candidate = [1; crate::guard::authz::AUTHORITY_DIGEST_BYTES];
    assert_eq!(
        extra_candidate.validate().err().map(|error| error.code),
        Some("authority_request_candidate".into())
    );
    let mut empty =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::Dispatch);
    empty.target.clear();
    assert_eq!(
        empty.validate().err().map(|error| error.code),
        Some("authority_request_field".into())
    );
    let mut version =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::Dispatch);
    version.work_version = 0;
    assert_eq!(
        version.validate().err().map(|error| error.code),
        Some("authority_request_version".into())
    );
}

#[test]
// r[verify kiln.implementation.authority.binding.scenario.substitution]
fn authority_request_identity_changes_with_every_bound_field() {
    let original =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::CandidateSubmit);
    let baseline = original.digest_hex();
    let mut alterations = alloc::vec::Vec::new();
    let mut altered = original.clone();
    altered.project.push('x');
    alterations.push(altered);
    let mut altered = original.clone();
    altered.work.push('x');
    alterations.push(altered);
    let mut altered = original.clone();
    altered.work_version += 1;
    alterations.push(altered);
    let mut altered = original.clone();
    altered.attempt.push('x');
    alterations.push(altered);
    let mut altered = original.clone();
    altered.fence += 1;
    alterations.push(altered);
    let mut altered = original.clone();
    altered.request_digest[0] ^= 1;
    alterations.push(altered);
    let mut altered = original.clone();
    altered.target.push('x');
    alterations.push(altered);
    let mut altered = original.clone();
    altered.candidate[0] ^= 1;
    alterations.push(altered);
    for altered in alterations {
        assert_ne!(altered.digest_hex(), baseline);
    }
}

#[test]
fn denial_decision_is_bounded_and_credential_free() {
    let request = super::sample_request(
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
    );
    let decision = crate::guard::authz::AuthorityDecision::deny(
        &request,
        crate::guard::authz::AuthorityDenialReason::CredentialDenied,
    );
    assert!(!decision.allowed);
    assert_eq!(
        decision.operation,
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish
    );
    assert_eq!(
        decision.boundary,
        crate::guard::authz::EnforcementBoundary::Publication
    );
    assert_eq!(
        decision.effect,
        crate::guard::authz::AuthorityEffect::Publication
    );
    assert_eq!(
        decision.provenance,
        kiln_ci_core::authority_types::AuthorityProvenance::None
    );
    assert!(decision.session.is_none());
    assert_eq!(decision.request_identity, request.digest_hex());
    assert_eq!(decision.digest_hex().len(), 64);
    let encoded = serde_json::to_string(&decision).unwrap_or_else(|error| unreachable!("{error}"));
    assert!(!encoded.contains("compact_token"));
    assert!(!encoded.contains("holder_signature"));
}

#[test]
fn credential_profile_redacts_and_validates() {
    let credential = kiln_ci_core::authority_types::AuthorityCredential::new(
        "did:key:zHolder",
        "compact.token.value",
        [7; crate::guard::authz::AUTHORITY_NONCE_BYTES],
        [9; crate::guard::authz::AUTHORITY_SIGNATURE_BYTES],
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let profile = kiln_ci_core::authority_types::AuthorityProfile::VerifiedUcan(credential);
    let debug = alloc::format!("{profile:?}");
    assert!(debug.contains("did:key:zHolder"));
    assert!(!debug.contains("compact.token.value"));
    assert!(
        kiln_ci_core::authority_types::AuthorityCredential::new("", "token", [0; 32], [0; 64])
            .is_err()
    );
    assert!(
        kiln_ci_core::authority_types::AuthorityCredential::new("did:key:z", "", [0; 32], [0; 64])
            .is_err()
    );
}
