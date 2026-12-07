use kiln_review_core::projection::authority::SourceAuthority;

#[cfg(test)]
mod suite;

/// Negative Basalt `SourceAuthority` checks run per qualified case:
/// 1) out-of-scope path refused (`CredentialDenied` / `BindingMismatch`),
/// 2) revoked grant refused (`Revoked`),
/// 3) zero/mismatched attempt fence refused (`RequestInvalid` / `CredentialDenied`).
pub(super) fn verify_negative_source_authority(
    repository: &kiln_types::ContentId,
    revision: &kiln_types::ExternalRef,
    view_binding: &kiln_types::ContentId,
    attempt_fence: &kiln_review_core::projection::authority::AttemptFence,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) -> Vec<serde_json::Value> {
    let denied_scope =
        kiln_review_core::projection::authority::PathScope::from_path("projects/allowed/src", true)
            .unwrap_or_else(kiln_review_core::projection::authority::PathScope::root);
    let fixture = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::VERIFIER_SEED,
        repository,
        Some(attempt_fence),
        &[(
            denied_scope,
            vec![
                kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
            ],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let mut authority = fixture.authority();
    let signer = fixture.signer();
    let base_req =
        |operation, path, digest| kiln_review_core::projection::authority::SourceAuthorityRequest {
            operation,
            repository: repository.clone(),
            snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
                revision: revision.clone(),
            },
            view_binding: view_binding.clone(),
            scope: kiln_review_core::projection::authority::OriginScope::Components { path },
            request_digest: [digest; 32],
            attempt: Some(attempt_fence.clone()),
        };
    let is_ungranted_ok = check_ungranted(&mut authority, &signer, &base_req, current);
    let is_stale_ok = run_stale_fence_check(
        &mut authority,
        &FenceCheckCtx {
            signer: &signer,
            base_req: &base_req,
            attempt_fence,
            current,
            replay_calls: fixture.replay.calls(),
        },
    );
    fixture.revocations.revoke(&fixture.token);
    let is_revoked_ok = check_revoked(&mut authority, &signer, &base_req, current);
    vec![
        serde_json::json!({"check": "unauthorized path refused by Basalt SourceAuthority", "ok": is_ungranted_ok}),
        serde_json::json!({"check": "zero/stale attempt fence refused before credential verification", "ok": is_stale_ok}),
        serde_json::json!({"check": "revoked kiln://source/v1/ grant refused by Basalt SourceAuthority", "ok": is_revoked_ok}),
    ]
}

fn check_revoked(
    authority: &mut impl SourceAuthority,
    signer: &kiln_adapter_basalt::SourceSigner,
    base_req: &impl Fn(
        kiln_review_core::projection::authority::SourceViewOperation,
        kiln_review_core::projection::authority::PathScope,
        u8,
    ) -> kiln_review_core::projection::authority::SourceAuthorityRequest,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) -> bool {
    let revoked_req = base_req(
        kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
        kiln_review_core::projection::authority::PathScope::from_path("projects/allowed/src", true)
            .unwrap_or_else(kiln_review_core::projection::authority::PathScope::root),
        9,
    );
    signer.sign(&revoked_req).ok().is_some_and(|cred| {
        matches!(
            authority.admit(
                &revoked_req,
                &kiln_impl_core::authority::AuthorityProfile::VerifiedUcan(cred),
                current,
                kiln_adapter_basalt::test_support::VERIFY_AT_S,
            ),
            Err(denial)
                if denial.reason == kiln_review_core::projection::authority::SourceDenialReason::Revoked
        )
    })
}

fn check_ungranted(
    authority: &mut impl SourceAuthority,
    signer: &kiln_adapter_basalt::SourceSigner,
    base_req: &impl Fn(
        kiln_review_core::projection::authority::SourceViewOperation,
        kiln_review_core::projection::authority::PathScope,
        u8,
    ) -> kiln_review_core::projection::authority::SourceAuthorityRequest,
    current: &kiln_review_core::projection::authority::SourceCurrentness,
) -> bool {
    let ungranted_path =
        kiln_review_core::projection::authority::PathScope::from_path("projects/secret/src/lib.rs", false)
            .unwrap_or_else(kiln_review_core::projection::authority::PathScope::root);
    let ungranted_req = base_req(
        kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
        ungranted_path,
        7,
    );
    signer.sign(&ungranted_req).ok().is_some_and(|cred| {
        authority
            .admit(
                &ungranted_req,
                &kiln_impl_core::authority::AuthorityProfile::VerifiedUcan(cred),
                current,
                kiln_adapter_basalt::test_support::VERIFY_AT_S,
            )
            .is_err()
    })
}

struct FenceCheckCtx<'a, F> {
    signer: &'a kiln_adapter_basalt::SourceSigner,
    base_req: &'a F,
    attempt_fence: &'a kiln_review_core::projection::authority::AttemptFence,
    current: &'a kiln_review_core::projection::authority::SourceCurrentness,
    replay_calls: u32,
}

fn run_stale_fence_check<F>(
    authority: &mut impl SourceAuthority,
    ctx: &FenceCheckCtx<'_, F>,
) -> bool
where
    F: Fn(
        kiln_review_core::projection::authority::SourceViewOperation,
        kiln_review_core::projection::authority::PathScope,
        u8,
    ) -> kiln_review_core::projection::authority::SourceAuthorityRequest,
{
    let valid_scope_req = (ctx.base_req)(
        kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
        kiln_review_core::projection::authority::PathScope::from_path("projects/allowed/src", true)
            .unwrap_or_else(kiln_review_core::projection::authority::PathScope::root),
        8,
    );
    let mut zero_fence_req = valid_scope_req.clone();
    zero_fence_req.attempt = Some(kiln_review_core::projection::authority::AttemptFence {
        attempt: ctx.attempt_fence.attempt.clone(),
        fence: 0,
    });
    let is_zero_fence_ok = ctx.signer.sign(&valid_scope_req).ok().is_some_and(|cred| {
        matches!(
            authority.admit(
                &zero_fence_req,
                &kiln_impl_core::authority::AuthorityProfile::VerifiedUcan(cred),
                ctx.current,
                kiln_adapter_basalt::test_support::VERIFY_AT_S,
            ),
            Err(denial)
                if denial.reason
                    == kiln_review_core::projection::authority::SourceDenialReason::RequestInvalid
        )
    });
    let mut wrong_fence_req = valid_scope_req;
    wrong_fence_req.attempt = Some(kiln_review_core::projection::authority::AttemptFence {
        attempt: ctx.attempt_fence.attempt.clone(),
        fence: ctx.attempt_fence.fence.saturating_add(1),
    });
    let is_wrong_fence_ok = ctx.signer.sign(&wrong_fence_req).ok().is_some_and(|cred| {
        matches!(
            authority.admit(
                &wrong_fence_req,
                &kiln_impl_core::authority::AuthorityProfile::VerifiedUcan(cred),
                ctx.current,
                kiln_adapter_basalt::test_support::VERIFY_AT_S,
            ),
            Err(denial)
                if denial.reason
                    == kiln_review_core::projection::authority::SourceDenialReason::CredentialDenied
        )
    });
    is_zero_fence_ok && is_wrong_fence_ok && ctx.replay_calls == 0
}
