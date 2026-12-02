//! Unit tests for local-operator authority admission and revalidation.

use crate::guard::authz::ProtectedAuthority;

#[test]
fn local_operator_profile_admits_and_records_provenance() {
    let mut authority = crate::guard::authz::LocalOperatorAuthority::new("operator-a", false)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let request =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::ClaimAcquire);
    let profile = kiln_ci_core::authority_types::AuthorityProfile::LocalOperator {
        operator: "operator-a".into(),
    };
    let decision = authority
        .admit(
            &request,
            &profile,
            kiln_ci_core::authority_types::AttemptCurrentness::Current,
            1,
        )
        .unwrap_or_else(|denial| unreachable!("{denial:?}"));
    assert!(decision.allowed);
    assert_eq!(
        decision.provenance,
        kiln_ci_core::authority_types::AuthorityProvenance::LocalOperator
    );
    assert_eq!(decision.principal, "operator-a");
    let session = decision
        .session
        .unwrap_or_else(|| unreachable!("allowed decision requires a session"));
    authority
        .revalidate(
            session,
            &request,
            kiln_ci_core::authority_types::AttemptCurrentness::Current,
            1,
        )
        .unwrap_or_else(|denial| unreachable!("{denial:?}"));
    assert_eq!(authority.decisions().len(), 2);
    assert!(authority.decisions().iter().all(|decision| {
        decision.reason == crate::guard::authz::AuthorityDenialReason::Allowed
    }));
    let mut substituted = request.clone();
    substituted.target.push('x');
    assert_eq!(
        authority
            .revalidate(
                session,
                &substituted,
                kiln_ci_core::authority_types::AttemptCurrentness::Current,
                1
            )
            .err()
            .map(|denial| denial.reason),
        Some(crate::guard::authz::AuthorityDenialReason::BindingMismatch)
    );
}

#[test]
// r[verify kiln.implementation.authority.compatibility.scenario.role]
fn local_operator_profile_denies_roles_projection_and_missing_authority() {
    let request =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::Dispatch);
    let operator = kiln_ci_core::authority_types::AuthorityProfile::LocalOperator {
        operator: "operator-a".into(),
    };
    let mut authority = crate::guard::authz::LocalOperatorAuthority::new("operator-a", true)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        authority
            .admit(
                &request,
                &operator,
                kiln_ci_core::authority_types::AttemptCurrentness::Current,
                1
            )
            .err()
            .map(|denial| denial.reason),
        Some(crate::guard::authz::AuthorityDenialReason::ProjectionRequiresOperator)
    );
    let mut authority = crate::guard::authz::LocalOperatorAuthority::new("operator-a", false)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        authority
            .admit(
                &request,
                &kiln_ci_core::authority_types::AuthorityProfile::Missing,
                kiln_ci_core::authority_types::AttemptCurrentness::Current,
                1
            )
            .err()
            .map(|denial| denial.reason),
        Some(crate::guard::authz::AuthorityDenialReason::MissingEvidence)
    );
    let other = kiln_ci_core::authority_types::AuthorityProfile::LocalOperator {
        operator: "operator-b".into(),
    };
    assert_eq!(
        authority
            .admit(
                &request,
                &other,
                kiln_ci_core::authority_types::AttemptCurrentness::Current,
                1
            )
            .err()
            .map(|denial| denial.reason),
        Some(crate::guard::authz::AuthorityDenialReason::PrincipalMismatch)
    );
    assert_eq!(
        authority
            .admit(
                &request,
                &operator,
                kiln_ci_core::authority_types::AttemptCurrentness::Cancelled,
                1
            )
            .err()
            .map(|denial| denial.reason),
        Some(crate::guard::authz::AuthorityDenialReason::AttemptNotCurrent)
    );
}

fn admit_dispatch_session(
    dispatch: &crate::guard::authz::AuthorityRequest,
    operator: &kiln_ci_core::authority_types::AuthorityProfile,
) -> (
    crate::guard::authz::LocalOperatorAuthority,
    kiln_ci_core::authority_types::AuthoritySessionId,
) {
    let mut authority = crate::guard::authz::LocalOperatorAuthority::new("operator-a", false)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let session = authority
        .admit(
            dispatch,
            operator,
            kiln_ci_core::authority_types::AttemptCurrentness::Current,
            1,
        )
        .unwrap_or_else(|denial| unreachable!("{denial:?}"))
        .session
        .unwrap_or_else(|| unreachable!("allowed dispatch requires a session"));
    (authority, session)
}

#[test]
// r[verify kiln.implementation.authority.separation]
// r[verify kiln.implementation.authority.separation.scenario.widen]
// r[verify kiln.implementation.authority.currentness.scenario.blocked]
// r[verify kiln.implementation.authority.currentness.scenario.unavailable]
fn dispatch_session_denies_widened_and_non_current_effects() {
    let operator = kiln_ci_core::authority_types::AuthorityProfile::LocalOperator {
        operator: "operator-a".into(),
    };
    let dispatch =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::Dispatch);
    for operation in [
        kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit,
        kiln_ci_core::authority_types::ProtectedOperation::PublicationPublish,
        kiln_ci_core::authority_types::ProtectedOperation::IntegrationLand,
        kiln_ci_core::authority_types::ProtectedOperation::LifecycleComplete,
    ] {
        let (mut authority, session) = admit_dispatch_session(&dispatch, &operator);
        assert_eq!(
            authority
                .revalidate(
                    session,
                    &super::sample_request(operation),
                    kiln_ci_core::authority_types::AttemptCurrentness::Current,
                    2
                )
                .err()
                .map(|denial| denial.reason),
            Some(crate::guard::authz::AuthorityDenialReason::BindingMismatch),
            "{operation:?}"
        );
    }
    for currentness in [
        kiln_ci_core::authority_types::AttemptCurrentness::Cancelled,
        kiln_ci_core::authority_types::AttemptCurrentness::Superseded,
        kiln_ci_core::authority_types::AttemptCurrentness::FenceReplaced,
        kiln_ci_core::authority_types::AttemptCurrentness::LeaseExpired,
        kiln_ci_core::authority_types::AttemptCurrentness::Unavailable,
    ] {
        let (mut authority, session) = admit_dispatch_session(&dispatch, &operator);
        assert_eq!(
            authority
                .revalidate(session, &dispatch, currentness, 2)
                .err()
                .map(|denial| denial.reason),
            Some(crate::guard::authz::AuthorityDenialReason::AttemptNotCurrent),
            "{currentness:?}"
        );
        assert!(
            authority
                .decisions()
                .last()
                .is_some_and(|decision| !decision.allowed),
            "{currentness:?}"
        );
    }
}

#[test]
fn local_operator_profile_refuses_verified_credentials() {
    let mut authority = crate::guard::authz::LocalOperatorAuthority::new("operator-a", false)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let credential = kiln_ci_core::authority_types::AuthorityCredential::new(
        "did:key:zHolder",
        "compact.token.value",
        [7; crate::guard::authz::AUTHORITY_NONCE_BYTES],
        [9; crate::guard::authz::AUTHORITY_SIGNATURE_BYTES],
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let request =
        super::sample_request(kiln_ci_core::authority_types::ProtectedOperation::VerificationAdmit);
    assert_eq!(
        authority
            .admit(
                &request,
                &kiln_ci_core::authority_types::AuthorityProfile::VerifiedUcan(credential),
                kiln_ci_core::authority_types::AttemptCurrentness::Current,
                1
            )
            .err()
            .map(|denial| denial.reason),
        Some(crate::guard::authz::AuthorityDenialReason::VerifierUnavailable)
    );
}
