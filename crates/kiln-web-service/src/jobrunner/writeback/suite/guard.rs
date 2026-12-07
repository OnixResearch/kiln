fn assert_narrow_and_handle_observe_refused(
    fixture: &super::env::Fixture,
    pin: &kiln_review_core::projection::materialization::WorkspacePin,
    overlay: &std::path::Path,
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    let attempt = kiln_review_core::projection::authority::AttemptFence {
        attempt: candidate.attempt().clone(),
        fence: candidate.fence(),
    };
    let shared_scope = kiln_review_core::projection::authority::PathScope::from_path("shared", true)
        .unwrap_or_else(|| unreachable!("path"));
    let narrow_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        candidate.repository(),
        Some(&attempt),
        &[(
            shared_scope.clone(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let narrow_signer = narrow_fix.signer();
    let mut narrow_auth = narrow_fix.authority();
    let sign_narrow = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        narrow_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let mut narrow_ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut narrow_auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign_narrow),
        current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };

    // 1. Narrow request.scope on observe with narrow RetrieveResult grant MUST fail.
    let mut narrow_req = fixture.observe_request(pin);
    narrow_req.scope =
        kiln_review_core::projection::authority::OriginScope::Components { path: shared_scope };
    assert!(super::super::observe(overlay, &narrow_req, &mut narrow_ctx).is_err());

    // 2. OriginScope::Handle on observe MUST fail.
    let mut handle_req = fixture.observe_request(pin);
    handle_req.scope = kiln_review_core::projection::authority::OriginScope::Handle {
        handle: kiln_review_core::projection::disclosure::OpaqueHandle::from_hex(&"11".repeat(32))
            .unwrap_or_else(|| unreachable!("handle")),
    };
    assert!(super::super::observe(overlay, &handle_req, &mut narrow_ctx).is_err());

    // 3. Root request.scope when token only grants shared/** MUST fail with credential-denied.
    let root_req = fixture.observe_request(pin);
    let err = match super::super::observe(overlay, &root_req, &mut narrow_ctx) {
        Ok(_) => unreachable!("narrow grant must not satisfy root observe"),
        Err(err) => err,
    };
    assert!(err.contains("credential-denied"), "{err}");
}

fn assert_mismatched_ceiling_refused(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    let attempt = kiln_review_core::projection::authority::AttemptFence {
        attempt: candidate.attempt().clone(),
        fence: candidate.fence(),
    };
    let shared_scope = kiln_review_core::projection::authority::PathScope::from_path("shared", true)
        .unwrap_or_else(|| unreachable!("path"));
    let full_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        candidate.repository(),
        Some(&attempt),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let full_signer = full_fix.signer();
    let mut full_auth = full_fix.authority();
    let sign_full = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        full_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let mut full_ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut full_auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign_full),
        current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    let other_def = super::harness::ok(kiln_review_core::projection::admit_definition(
        &super::harness::definition(
            "other-ceiling",
            kiln_review_core::projection::ProjectionProfile::Runnable,
            &["shared/**"],
        ),
    ));
    let other_ceiling = kiln_review_core::projection::disclosure::ViewCeiling::from_definition(&other_def);
    assert!(
        super::super::retrieve_result(candidate, &other_ceiling, &shared_scope, &mut full_ctx)
            .is_err()
    );
}

#[test]
fn observe_requires_root_retrieve_result_and_retrieve_result_checks_ceiling_definition() {
    let fixture = super::env::fixture();
    let (pin, overlay) = fixture.overlay("attempt-observe-scope");
    super::harness::ok(std::fs::write(
        overlay.join("shared/proto/lib.rs"),
        b"pub const VERSION: u32 = 2;\n",
    ));
    super::harness::ok(std::fs::write(
        overlay.join("vendor/shared/proto/lib.rs"),
        b"pub const VERSION: u32 = 2;\n",
    ));
    let candidate = fixture.declared(&pin, &overlay, &[]);
    let current = super::harness::basalt_currentness(&candidate);
    assert_narrow_and_handle_observe_refused(&fixture, &pin, &overlay, &candidate, &current);
    assert_mismatched_ceiling_refused(&candidate, &current);
}
