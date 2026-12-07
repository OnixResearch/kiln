fn basalt_currentness(
    revision: &kiln_types::ExternalRef,
) -> kiln_review_core::projection::authority::SourceCurrentness {
    kiln_review_core::projection::authority::SourceCurrentness {
        generation: kiln_adapter_basalt::test_support::GENERATION,
        revocation_generation: 0,
        snapshot: kiln_review_core::projection::authority::SnapshotObservation {
            revision: revision.clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
    }
}

fn assert_denied_input_creates_no_store(
    fixture: &super::harness::Fixture,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    // Denied profile (Discover only, no PrepareWorkspace) creates NO directories!
    let denied_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        plan.repository(),
        None,
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::Discover],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let denied_signer = denied_fix.signer();
    let mut denied_auth = denied_fix.authority();
    let uncreated_store = fixture.root.path().join("uncreated-store");
    let sign_denied = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        denied_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let mut ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut denied_auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign_denied),
        current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    let err =
        match super::super::prepare_input(&uncreated_store, plan, &fixture.repository, &mut ctx) {
            Ok(path) => unreachable!("unexpected ok: {path:?}"),
            Err(err) => err,
        };
    assert!(err.contains("credential-denied"), "{err}");
    assert!(!uncreated_store.exists());
}

fn prepare_authorized_input(
    fixture: &super::harness::Fixture,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    let input_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        plan.repository(),
        None,
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let input_signer = input_fix.signer();
    let mut input_auth = input_fix.authority();
    let sign_in = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        input_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let mut in_ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut input_auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign_in),
        current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    super::harness::ok(super::super::prepare_input(
        &fixture.store,
        plan,
        &fixture.repository,
        &mut in_ctx,
    ));
}

fn assert_overlay_attempt_and_revocation(
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    pin_ok: &kiln_review_core::projection::materialization::WorkspacePin,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    let fence = kiln_review_core::projection::authority::AttemptFence {
        attempt: pin_ok.attempt.clone(),
        fence: pin_ok.fence,
    };
    let overlay_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        plan.repository(),
        Some(&fence),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let overlay_signer = overlay_fix.signer();
    let mut overlay_auth = overlay_fix.authority();
    let sign_ov = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        overlay_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let mut cancelled = current.clone();
    cancelled.attempt = kiln_impl_core::authority::AttemptCurrentness::Cancelled;
    let mut cancel_ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut overlay_auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign_ov),
        current: &cancelled,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    let err = match super::super::prepare_overlay(store, plan, pin_ok, &mut cancel_ctx) {
        Ok(path) => unreachable!("unexpected ok: {path:?}"),
        Err(err) => err,
    };
    assert!(err.contains("attempt-not-current"), "{err}");
    assert!(!store.join(super::super::record::OVERLAYS).exists());

    let mut ov_ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut overlay_auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign_ov),
        current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    super::harness::ok(super::super::prepare_overlay(
        store,
        plan,
        pin_ok,
        &mut ov_ctx,
    ));

    overlay_fix.revocations.revoke(&overlay_fix.token);
    let err = match super::super::prepare_overlay(store, plan, pin_ok, &mut ov_ctx) {
        Ok(path) => unreachable!("unexpected ok: {path:?}"),
        Err(err) => err,
    };
    assert!(err.contains("revoked"), "{err}");
}

#[test]
fn basalt_source_authority_gates_materialization_before_creating_directories() {
    let fixture = super::harness::fixture();
    let plan = super::harness::fixture_plan(&fixture);
    let attempt = super::harness::content("attempt-auth");
    let pin_ok = super::harness::derive_pin(&plan, &attempt, 1);
    let current = basalt_currentness(plan.source());

    assert_denied_input_creates_no_store(&fixture, &plan, &current);
    prepare_authorized_input(&fixture, &plan, &current);
    assert_overlay_attempt_and_revocation(&fixture.store, &plan, &pin_ok, &current);
    super::harness::release(fixture);
}
