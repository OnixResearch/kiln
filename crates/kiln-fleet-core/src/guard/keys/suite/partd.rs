fn sample_pending_approval() -> crate::types::CoreResult<super::super::PrApprovalRecord> {
    super::super::create_pr_approval(&super::super::CreatePrApprovalInput {
        repository: "OnixResearch/kiln",
        pull_request_number: 42,
        candidate_id: "cand-sha-111",
        revision: "rev-commit-111",
        author: "external-contributor",
        association: super::super::AuthorAssociation::FirstTimeContributor,
        now_ms: super::NOW_MS,
    })
}

#[test]
fn pr_trust_evaluation_and_pending_determinism() -> crate::types::CoreResult<()> {
    let trusted = [
        super::super::AuthorAssociation::Owner,
        super::super::AuthorAssociation::Member,
        super::super::AuthorAssociation::Collaborator,
    ];
    assert!(super::super::evaluate_pr_trust(
        super::super::AuthorAssociation::Owner,
        &trusted
    ));
    assert!(super::super::evaluate_pr_trust(
        super::super::AuthorAssociation::Collaborator,
        &trusted
    ));
    assert!(!super::super::evaluate_pr_trust(
        super::super::AuthorAssociation::Contributor,
        &trusted
    ));
    assert!(!super::super::evaluate_pr_trust(
        super::super::AuthorAssociation::FirstTimeContributor,
        &trusted
    ));
    assert!(!super::super::evaluate_pr_trust(
        super::super::AuthorAssociation::None,
        &trusted
    ));
    assert!(!super::super::evaluate_pr_trust(
        super::super::AuthorAssociation::None,
        &[super::super::AuthorAssociation::None]
    ));

    let pending = sample_pending_approval()?;
    assert_eq!(pending.status, super::super::PrApprovalStatus::Pending);
    assert_eq!(pending.approval_id.len(), 64);

    let pending_dup = sample_pending_approval()?;
    assert_eq!(pending.approval_id, pending_dup.approval_id);
    Ok(())
}

#[test]
fn pr_approval_decisions_reject_unauthorized_and_toctou() -> crate::types::CoreResult<()> {
    let pending = sample_pending_approval()?;
    for role in [
        super::super::TokenRole::ReadOnly,
        super::super::TokenRole::PrAuthor,
    ] {
        assert!(matches!(
            super::super::decide_pr_approval(
                &pending,
                &super::super::DecidePrApprovalInput {
                    approver: "untrusted-reviewer",
                    approver_role: role,
                    expected_candidate_id: "cand-sha-111",
                    approve: true,
                    reason: Some("looks ok"),
                    now_ms: super::NOW_MS + 1_000,
                }
            ),
            Err(ref err) if err.code == "fleet_pr_approval_forbidden"
        ));
    }
    assert!(matches!(
        super::super::decide_pr_approval(
            &pending,
            &super::super::DecidePrApprovalInput {
                approver: "brittonr",
                approver_role: super::super::TokenRole::RepoWriter,
                expected_candidate_id: "cand-sha-222",
                approve: true,
                reason: Some("reviewed earlier push"),
                now_ms: super::NOW_MS + 1_000,
            }
        ),
        Err(ref err) if err.code == "fleet_pr_approval_candidate_mismatch"
    ));
    Ok(())
}

#[test]
fn pr_approval_decisions_approve_reject_and_block_redecide() -> crate::types::CoreResult<()> {
    let pending = sample_pending_approval()?;
    let approved = super::super::decide_pr_approval(
        &pending,
        &super::super::DecidePrApprovalInput {
            approver: "brittonr",
            approver_role: super::super::TokenRole::RepoWriter,
            expected_candidate_id: "cand-sha-111",
            approve: true,
            reason: Some("safe pure core change"),
            now_ms: super::NOW_MS + 2_000,
        },
    )?;
    assert_eq!(approved.status, super::super::PrApprovalStatus::Approved);
    assert_eq!(approved.decided_by.as_deref(), Some("brittonr"));
    assert_eq!(approved.decided_ms, Some(super::NOW_MS + 2_000));
    assert_eq!(approved.reason.as_deref(), Some("safe pure core change"));

    assert!(matches!(
        super::super::decide_pr_approval(
            &approved,
            &super::super::DecidePrApprovalInput {
                approver: "admin-user",
                approver_role: super::super::TokenRole::Admin,
                expected_candidate_id: "cand-sha-111",
                approve: false,
                reason: Some("changed mind"),
                now_ms: super::NOW_MS + 3_000,
            }
        ),
        Err(ref err) if err.code == "fleet_pr_approval_already_decided"
    ));

    let rejected = super::super::decide_pr_approval(
        &pending,
        &super::super::DecidePrApprovalInput {
            approver: "admin-user",
            approver_role: super::super::TokenRole::Admin,
            expected_candidate_id: "cand-sha-111",
            approve: false,
            reason: None,
            now_ms: super::NOW_MS + 4_000,
        },
    )?;
    assert_eq!(rejected.status, super::super::PrApprovalStatus::Rejected);
    assert_eq!(rejected.reason, None);
    Ok(())
}
