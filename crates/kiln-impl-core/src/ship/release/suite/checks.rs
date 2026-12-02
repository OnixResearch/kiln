//! Verification tests for publication plans, integration receipts and source closing.

use alloc::string::ToString;

fn admit_plan_for(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    plan: &super::super::PublicationPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let handoff = attempt.handoff.as_ref().unwrap_or_else(|| unreachable!());
    let verification = attempt
        .verification
        .as_ref()
        .unwrap_or_else(|| unreachable!());
    super::super::admit_publication_plan(work, attempt, handoff, verification, plan)
}

#[test]
// r[verify kiln.implementation.publication] r[verify kiln.implementation.publication.scenario.prepare]
fn prepares_verified_candidate_publication_with_deterministic_branch() {
    let work = super::fixtures::work();
    let attempt = super::fixtures::make_attempt(&work);
    let plan = super::fixtures::make_plan(&work, &attempt);
    let identity =
        admit_plan_for(&work, &attempt, &plan).unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        identity,
        admit_plan_for(&work, &attempt, &plan).unwrap_or_else(|_| unreachable!())
    );
}

#[test]
// r[verify kiln.implementation.source_status] r[verify kiln.implementation.source_status.scenario.close] r[verify kiln.implementation.source_status.scenario.refused]
fn admits_source_close_only_after_integration() {
    let mut work = super::fixtures::work();
    work.terminal_policy = crate::TerminalPolicy::VerifiedIntegrated;
    let mut attempt = super::fixtures::make_attempt(&work);
    let plan = super::fixtures::make_plan(&work, &attempt);
    let pull_request =
        crate::types::ExternalRef::new("github", "pull_request", "octocat/hello-world#9")
            .unwrap_or_else(|_| unreachable!());
    let integration = super::fixtures::make_integration(&plan, &pull_request);
    attempt.publication = Some(super::super::PublicationRecord {
        schema: super::super::PUBLICATION_SCHEMA.to_string(),
        plan: plan.clone(),
        phase: super::super::PublicationPhase::Integrated,
        remote_head: Some(plan.candidate.clone()),
        pull_request: Some(pull_request),
        integration: Some(integration.clone()),
        source_status: None,
    });
    let record = attempt
        .publication
        .as_ref()
        .unwrap_or_else(|| unreachable!());
    let integration_identity =
        super::super::admit_integration(&work, &attempt, record, &integration)
            .unwrap_or_else(|_| unreachable!());
    let source = work
        .aliases
        .first()
        .cloned()
        .unwrap_or_else(|| unreachable!());
    let source_plan = super::super::SourceStatusPlan {
        schema: super::super::SOURCE_STATUS_SCHEMA.to_string(),
        work_identity: plan.work_identity,
        work_revision: plan.work_revision,
        attempt: plan.attempt,
        fence: plan.fence,
        integration: integration_identity,
        source: source.clone(),
        action: super::super::SourceAction::Close,
        expected_observed_revision: work.revision,
    };
    assert!(super::super::admit_source_status_plan(&work, &attempt, &source_plan).is_ok());
    let receipt = super::super::SourceStatusReceipt {
        schema: super::super::SOURCE_STATUS_SCHEMA.to_string(),
        work_identity: source_plan.work_identity.clone(),
        work_revision: source_plan.work_revision,
        attempt: source_plan.attempt.clone(),
        fence: source_plan.fence,
        integration: source_plan.integration.clone(),
        source,
        state: "closed".to_string(),
        observed_revision: source_plan.work_revision,
    };
    assert!(
        super::super::admit_source_status_receipt(&work, &attempt, &source_plan, &receipt).is_ok()
    );
    let mut wrong = receipt;
    wrong.state = "open".to_string();
    assert!(
        super::super::admit_source_status_receipt(&work, &attempt, &source_plan, &wrong).is_err()
    );
    if let Some(publication) = &mut attempt.publication {
        publication.phase = super::super::PublicationPhase::PullRequestPublished;
    }
    assert!(super::super::admit_source_status_plan(&work, &attempt, &source_plan).is_err());
}

#[test]
// r[verify kiln.implementation.integration] r[verify kiln.implementation.integration.scenario.exact] r[verify kiln.implementation.integration.scenario.refused]
fn admits_exact_integration_for_the_published_candidate() {
    let mut work = super::fixtures::work();
    work.terminal_policy = crate::TerminalPolicy::VerifiedIntegrated;
    let attempt = super::fixtures::make_attempt(&work);
    let plan = super::fixtures::make_plan(&work, &attempt);
    let pull_request =
        crate::types::ExternalRef::new("github", "pull_request", "octocat/hello-world#9")
            .unwrap_or_else(|_| unreachable!());
    let record = super::super::PublicationRecord {
        schema: super::super::PUBLICATION_SCHEMA.to_string(),
        plan: plan.clone(),
        phase: super::super::PublicationPhase::PullRequestPublished,
        remote_head: Some(plan.candidate.clone()),
        pull_request: Some(pull_request.clone()),
        integration: None,
        source_status: None,
    };
    let receipt = super::fixtures::make_integration(&plan, &pull_request);
    assert!(super::super::admit_integration(&work, &attempt, &record, &receipt).is_ok());
    let mut wrong = receipt;
    wrong.base_ref = "other".to_string();
    assert!(super::super::admit_integration(&work, &attempt, &record, &wrong).is_err());
}

#[test]
// r[verify kiln.implementation.publication] r[verify kiln.implementation.publication.scenario.refused] r[verify kiln.implementation.publication_target] r[verify kiln.implementation.publication_target.scenario.refused]
fn refuses_unverified_or_wrong_branch_publication_plans() {
    let work = super::fixtures::work();
    let attempt = super::fixtures::make_attempt(&work);
    let mut wrong_branch = super::fixtures::make_plan(&work, &attempt);
    wrong_branch.branch = "arbitrary".to_string();
    assert!(admit_plan_for(&work, &attempt, &wrong_branch).is_err());

    let mut invalid_repository = super::fixtures::make_plan(&work, &attempt);
    invalid_repository.repository = "owner/repo/extra".to_string();
    assert!(admit_plan_for(&work, &attempt, &invalid_repository).is_err());

    let mut invalid_base = super::fixtures::make_plan(&work, &attempt);
    invalid_base.base_branch = "../main".to_string();
    assert!(admit_plan_for(&work, &attempt, &invalid_base).is_err());

    let mut substituted = super::fixtures::make_attempt(&work);
    substituted.candidate = Some(
        crate::types::ExternalRef::new("git", "commit", "other").unwrap_or_else(|_| unreachable!()),
    );
    let valid_plan = super::fixtures::make_plan(&work, &attempt);
    assert!(
        super::super::admit_publication_plan(
            &work,
            &substituted,
            attempt.handoff.as_ref().unwrap_or_else(|| unreachable!()),
            attempt
                .verification
                .as_ref()
                .unwrap_or_else(|| unreachable!()),
            &valid_plan,
        )
        .is_err()
    );

    let mut unverified = super::fixtures::make_attempt(&work);
    unverified.phase = crate::AttemptPhase::Verifying;
    let plan = super::fixtures::make_plan(&work, &unverified);
    assert!(admit_plan_for(&work, &unverified, &plan).is_err());
}
