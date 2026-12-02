use alloc::string::ToString;

#[test]
fn claim_renew_witnesses() {
    let author = super::token_caller(crate::tokens::TokenRole::PrAuthor, &[]);
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let base = crate::surface::attest::ClaimRenewInput {
        identity: super::VALID_HEX,
        fence: 1,
        is_open: true,
        expires_ms: Some(2_000),
        now_ms: 1_000,
        holder_host: None,
    };

    let bad_hex = crate::surface::attest::ClaimRenewInput {
        identity: "not-hex",
        ..base
    };
    let bad_fence = crate::surface::attest::ClaimRenewInput { fence: 0, ..base };
    let closed = crate::surface::attest::ClaimRenewInput {
        is_open: false,
        ..base
    };
    let expired = crate::surface::attest::ClaimRenewInput {
        expires_ms: Some(1_000),
        ..base
    };
    let wrong_host = crate::surface::attest::ClaimRenewInput {
        holder_host: Some("other-host"),
        ..base
    };
    let own_host = crate::surface::attest::ClaimRenewInput {
        fence: 2,
        holder_host: Some("worker-1"),
        ..base
    };

    assert_eq!(
        crate::surface::attest::prove_claim_renew(&admin, &bad_hex),
        Err(crate::surface::attest::ActionBlock::InvalidClaimIdentity)
    );
    assert_eq!(
        crate::surface::attest::prove_claim_renew(&admin, &bad_fence),
        Err(crate::surface::attest::ActionBlock::ClaimInvalidFence)
    );
    assert_eq!(
        crate::surface::attest::prove_claim_renew(&admin, &closed),
        Err(crate::surface::attest::ActionBlock::ClaimNotOpen)
    );
    assert_eq!(
        crate::surface::attest::prove_claim_renew(&admin, &expired),
        Err(crate::surface::attest::ActionBlock::ClaimExpired)
    );
    assert_eq!(
        crate::surface::attest::prove_claim_renew(&author, &wrong_host),
        Err(crate::surface::attest::ActionBlock::ClaimHolderMismatch)
    );
    assert!(crate::surface::attest::prove_claim_renew(&author, &own_host).is_ok());
}

#[test]
fn claim_release_session_and_token_witnesses() {
    let ro = super::token_caller(crate::tokens::TokenRole::ReadOnly, &[]);
    let author = super::token_caller(crate::tokens::TokenRole::PrAuthor, &[]);
    let scoped = alloc::vec!["onixresearch/kiln".to_string()];
    let writer_scoped = super::token_caller(crate::tokens::TokenRole::RepoWriter, &scoped);
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);

    assert!(
        crate::surface::attest::prove_claim_release(
            &admin,
            super::VALID_HEX,
            2,
            true,
            Some("other-host")
        )
        .is_ok()
    );
    assert!(matches!(
        crate::surface::attest::prove_session_renew(&ro, "sess-1"),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert!(crate::surface::attest::prove_session_renew(&author, "sess-1").is_ok());
    assert!(matches!(
        crate::surface::attest::prove_token_revoke(&writer_scoped, "tok-1", false),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert_eq!(
        crate::surface::attest::prove_token_revoke(&admin, "tok-1", true),
        Err(crate::surface::attest::ActionBlock::TokenAlreadyRevoked)
    );
    assert!(crate::surface::attest::prove_token_revoke(&admin, "tok-1", false).is_ok());
}

#[test]
fn pr_approval_decision_witnesses() {
    let author = super::token_caller(crate::tokens::TokenRole::PrAuthor, &[]);
    let scoped = alloc::vec!["onixresearch/kiln".to_string()];
    let writer_scoped = super::token_caller(crate::tokens::TokenRole::RepoWriter, &scoped);
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let base = crate::surface::attest::PrApprovalDecisionInput {
        approval_id: "apr-1",
        repository: None,
        candidate_id: "cand-1",
        is_pending: true,
        approve: true,
        reason: None,
    };

    assert!(matches!(
        crate::surface::attest::prove_pr_approval_decision(&author, &base),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    let decided = crate::surface::attest::PrApprovalDecisionInput {
        is_pending: false,
        ..base
    };
    let ok_input = crate::surface::attest::PrApprovalDecisionInput {
        repository: Some("onixresearch/kiln"),
        reason: Some("looks good"),
        ..base
    };
    assert_eq!(
        crate::surface::attest::prove_pr_approval_decision(&admin, &decided),
        Err(crate::surface::attest::ActionBlock::PrApprovalAlreadyDecided)
    );
    assert!(crate::surface::attest::prove_pr_approval_decision(&writer_scoped, &ok_input).is_ok());
}

#[test]
fn work_admit_witnesses() {
    let scoped = alloc::vec!["onixresearch/kiln".to_string()];
    let writer_scoped = super::token_caller(crate::tokens::TokenRole::RepoWriter, &scoped);
    let admit = crate::surface::attest::WorkAdmitInput {
        repository: "onixresearch/kiln",
        is_enrolled_dispatchable: true,
        title: "Fix bug",
        priority: 50,
        budget_attempts: 2,
    };
    let out_of_scope = crate::surface::attest::WorkAdmitInput {
        repository: "other/repo",
        ..admit
    };
    let unenrolled = crate::surface::attest::WorkAdmitInput {
        is_enrolled_dispatchable: false,
        ..admit
    };

    assert_eq!(
        crate::surface::attest::prove_work_admit(&writer_scoped, &out_of_scope),
        Err(crate::surface::attest::ActionBlock::RepositoryOutOfScope)
    );
    assert_eq!(
        crate::surface::attest::prove_work_admit(&writer_scoped, &unenrolled),
        Err(crate::surface::attest::ActionBlock::WorkRepositoryUnenrolled)
    );
    assert!(crate::surface::attest::prove_work_admit(&writer_scoped, &admit).is_ok());
}

#[test]
fn work_mutation_witnesses() {
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    assert_eq!(
        crate::surface::attest::prove_work_reprioritize(
            &admin,
            super::VALID_HEX,
            "onixresearch/kiln",
            50,
            50
        ),
        Err(crate::surface::attest::ActionBlock::WorkPriorityUnchanged)
    );
    assert!(
        crate::surface::attest::prove_work_reprioritize(
            &admin,
            super::VALID_HEX,
            "onixresearch/kiln",
            50,
            90
        )
        .is_ok()
    );
    assert_eq!(
        crate::surface::attest::prove_work_budget_reset(
            &admin,
            super::VALID_HEX,
            "onixresearch/kiln",
            3,
            10
        ),
        Err(crate::surface::attest::ActionBlock::WorkBudgetAlreadyMaxed { max: 10 })
    );
    assert!(
        crate::surface::attest::prove_work_budget_reset(
            &admin,
            super::VALID_HEX,
            "onixresearch/kiln",
            2,
            4
        )
        .is_ok()
    );
    assert!(
        crate::surface::attest::prove_work_promote_fleet(
            &admin,
            super::VALID_HEX,
            "onixresearch/kiln"
        )
        .is_ok()
    );
    assert!(
        crate::surface::attest::prove_work_cancel(&admin, super::VALID_HEX, "onixresearch/kiln")
            .is_ok()
    );
}
