fn prepare_mixed_candidate(
    fixture: &super::env::Fixture,
) -> (
    std::path::PathBuf,
    kiln_review_core::projection::writeback::SealedCandidate,
) {
    let (pin, overlay) = fixture.overlay("attempt-basalt");
    // Exercise Edit (shared/proto/lib.rs), Create (projects/alpha/src/created.rs),
    // Delete (projects/alpha/Cargo.toml), Rename (projects/alpha/LICENSE -> src/LICENSE),
    // and Fork (projects/alpha/src/lib.rs -> src/fork.rs).
    super::harness::ok(std::fs::write(
        overlay.join("shared/proto/lib.rs"),
        b"pub const VERSION: u32 = 9;\n",
    ));
    super::harness::ok(std::fs::write(
        overlay.join("vendor/shared/proto/lib.rs"),
        b"pub const VERSION: u32 = 9;\n",
    ));
    super::harness::ok(std::fs::write(
        overlay.join("projects/alpha/src/created.rs"),
        b"// created\n",
    ));
    super::harness::ok(std::fs::remove_file(
        overlay.join("projects/alpha/Cargo.toml"),
    ));
    super::harness::ok(std::fs::rename(
        overlay.join("projects/alpha/LICENSE"),
        overlay.join("projects/alpha/src/LICENSE"),
    ));
    super::harness::ok(std::fs::copy(
        overlay.join("projects/alpha/src/lib.rs"),
        overlay.join("projects/alpha/src/fork.rs"),
    ));
    let candidate = fixture.declared(
        &pin,
        &overlay,
        &[
            kiln_review_core::projection::writeback::Declaration::Rename {
                from: "projects/alpha/LICENSE".into(),
                to: "projects/alpha/src/LICENSE".into(),
            },
            kiln_review_core::projection::writeback::Declaration::Fork {
                from: "projects/alpha/src/lib.rs".into(),
                to: "projects/alpha/src/fork.rs".into(),
            },
        ],
    );
    (overlay, candidate)
}

fn seal_with_grants(
    fixture: &super::env::Fixture,
    overlay: &std::path::Path,
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
    grants: &[(
        kiln_review_core::projection::authority::PathScope,
        Vec<kiln_review_core::projection::authority::SourceViewOperation>,
    )],
) -> Result<git2::Oid, String> {
    let attempt = kiln_review_core::projection::authority::AttemptFence {
        attempt: candidate.attempt().clone(),
        fence: candidate.fence(),
    };
    let source_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        candidate.repository(),
        Some(&attempt),
        grants,
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let signer = source_fix.signer();
    let mut auth = source_fix.authority();
    let sign = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let mut ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign),
        current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    super::super::seal(
        &fixture.repository,
        overlay,
        &fixture.facts,
        candidate,
        &mut ctx,
    )
}

fn assert_insufficient_grants_deny_seal(
    fixture: &super::env::Fixture,
    overlay: &std::path::Path,
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    // 1. Grant lacking CreateSource on projects/alpha/src MUST deny seal.
    let err = match seal_with_grants(
        fixture,
        overlay,
        candidate,
        current,
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![
                kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
                kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
            ],
        )],
    ) {
        Ok(oid) => unreachable!("unexpected seal: {oid}"),
        Err(err) => err,
    };
    assert!(err.contains("credential-denied"), "{err}");

    // 2. Grant missing ModifySource on Rename's `from` MUST deny.
    let alpha_src =
        kiln_review_core::projection::authority::PathScope::from_path("projects/alpha/src", true)
            .unwrap_or_else(|| unreachable!("path"));
    let shared = kiln_review_core::projection::authority::PathScope::from_path("shared", true)
        .unwrap_or_else(|| unreachable!("path"));
    let err = match seal_with_grants(
        fixture,
        overlay,
        candidate,
        current,
        &[
            (
                alpha_src,
                vec![
                    kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                    kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                    kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
                ],
            ),
            (
                shared,
                vec![kiln_review_core::projection::authority::SourceViewOperation::ModifySource],
            ),
        ],
    ) {
        Ok(oid) => unreachable!("unexpected seal: {oid}"),
        Err(err) => err,
    };
    assert!(err.contains("credential-denied"), "{err}");
}

fn assert_full_grant_seal(
    fixture: &super::env::Fixture,
    overlay: &std::path::Path,
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    let full_grants = [(
        kiln_review_core::projection::authority::PathScope::root(),
        vec![
            kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
            kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
            kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
            kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
        ],
    )];
    let mut cancelled = current.clone();
    cancelled.attempt = kiln_impl_core::authority::AttemptCurrentness::Cancelled;
    let cancel_err = match seal_with_grants(fixture, overlay, candidate, &cancelled, &full_grants) {
        Ok(oid) => unreachable!("unexpected seal: {oid}"),
        Err(err) => err,
    };
    assert!(cancel_err.contains("attempt-not-current"), "{cancel_err}");

    let sealed_oid = super::harness::ok(seal_with_grants(
        fixture,
        overlay,
        candidate,
        current,
        &full_grants,
    ));
    assert!(fixture.repository.find_commit(sealed_oid).is_ok());
}

fn assert_redacted_shared_projection(
    fixture: &super::env::Fixture,
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) {
    // 4. RetrieveResult projection filters hidden paths without leaking them.
    let ceiling =
        kiln_review_core::projection::disclosure::ViewCeiling::from_definition(&fixture.definition);
    let shared_scope = kiln_review_core::projection::authority::PathScope::from_path("shared", true)
        .unwrap_or_else(|| unreachable!("path"));
    let attempt = kiln_review_core::projection::authority::AttemptFence {
        attempt: candidate.attempt().clone(),
        fence: candidate.fence(),
    };
    let shared_only_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        candidate.repository(),
        Some(&attempt),
        &[(
            shared_scope.clone(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let res_signer = shared_only_fix.signer();
    let mut res_auth = shared_only_fix.authority();
    let sign_res = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        res_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let mut res_ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut res_auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign_res),
        current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    let projected = super::harness::ok(super::super::retrieve_result(
        candidate,
        &ceiling,
        &shared_scope,
        &mut res_ctx,
    ));
    assert_eq!(projected.operations.len(), 1);
    assert_eq!(
        projected.operations.first().map(|op| op.path()),
        Some("shared/proto/lib.rs")
    );
    assert_eq!(
        projected.omitted_operations,
        candidate.operations().len() - 1
    );
}

#[test]
fn basalt_source_authority_enforces_per_operation_seal_and_redacted_result() {
    let fixture = super::env::fixture();
    let (overlay, candidate) = prepare_mixed_candidate(&fixture);
    let current = super::harness::basalt_currentness(&candidate);
    assert_insufficient_grants_deny_seal(&fixture, &overlay, &candidate, &current);
    assert_full_grant_seal(&fixture, &overlay, &candidate, &current);
    assert_redacted_shared_projection(&fixture, &candidate, &current);
}
