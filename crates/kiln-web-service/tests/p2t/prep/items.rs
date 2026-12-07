pub struct WorksBundle {
    pub work_verified: kiln_impl_core::ImplementationWork,
    pub work_verified_id: kiln_types::ContentId,
    pub attempt1_id: kiln_types::ContentId,
    pub fence1: u64,
    pub cand_ref: kiln_types::ExternalRef,
    pub attempt2_id: kiln_types::ContentId,
    pub work_old_id: kiln_types::ContentId,
    pub work_plan_id: kiln_types::ContentId,
    pub plan_v1_id: kiln_types::ContentId,
}

fn build_verified_work(
    base_ref: &kiln_types::ExternalRef,
) -> Result<kiln_impl_core::ImplementationWork, Box<dyn std::error::Error>> {
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "local:operator".to_owned(),
        repository: "onix/kiln".to_owned(),
        project: "kiln".to_owned(),
        base: Some(base_ref.clone()),
        title: "Verified candidate unit".to_owned(),
        requested_outcome: "ship verified change".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "a1".into(),
            statement: "tests pass".into(),
        }],
        dependencies: Vec::new(),
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: super::external_ref("cairn", "task", "chg-p2/t1")?,
            native_id: "chg-p2/t1".into(),
            version: super::content_hash("1")?,
        }],
        permitted_paths: vec!["crates".into()],
        permitted_effects: std::collections::BTreeSet::new(),
        verification_profile: super::content_hash("9")?,
        budget: kiln_impl_core::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 2,
    })
}

fn seed_plan_review_work(
    implementer: &mut kiln_implementer::Implementer,
    work_verified: &kiln_impl_core::ImplementationWork,
) -> Result<(kiln_types::ContentId, kiln_types::ContentId), Box<dyn std::error::Error>>
{
    let _configured =
        implementer.plan_review(&kiln_impl_core::PlanReviewCommand::Configure {
            policy: Some(kiln_impl_core::PlanReviewPolicy {
                schema: kiln_impl_core::PLAN_REVIEW_POLICY_SCHEMA.to_owned(),
                repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
                reviewers: std::collections::BTreeSet::from(["local:operator".to_owned()]),
            }),
        })?;
    let work_plan = kiln_impl_core::ImplementationWork {
        title: "Plan review unit".to_owned(),
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: super::external_ref("cairn", "task", "chg-p2/t4")?,
            native_id: "chg-p2/t4".into(),
            version: super::content_hash("a")?,
        }],
        ..work_verified.clone()
    };
    let work_plan_id = work_plan
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _admitted = implementer.admit(&work_plan, None)?;
    let plan_v1 = kiln_impl_core::ImplementationPlan {
        schema: kiln_impl_core::PLAN_SCHEMA.to_owned(),
        work_identity: work_plan_id.clone(),
        revision: 1,
        previous: None,
        author: "agent:coder".into(),
        steps: vec![
            kiln_impl_core::PlanStep {
                id: "step-1".into(),
                text: "Implement core".into(),
            },
            kiln_impl_core::PlanStep {
                id: "step-2".into(),
                text: "Add negative tests".into(),
            },
        ],
    };
    let plan_v1_id = plan_v1
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _proposed = implementer
        .plan_review(&kiln_impl_core::PlanReviewCommand::Propose { plan: plan_v1 })?;
    Ok((work_plan_id, plan_v1_id))
}

fn seed_unverified_and_superseded(
    implementer: &mut kiln_implementer::Implementer,
    work_verified: &kiln_impl_core::ImplementationWork,
) -> Result<(kiln_types::ContentId, kiln_types::ContentId), Box<dyn std::error::Error>>
{
    let work_unverified = kiln_impl_core::ImplementationWork {
        title: "Unrecorded metrics unit".to_owned(),
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: super::external_ref("cairn", "task", "chg-p2/t2")?,
            native_id: "chg-p2/t2".into(),
            version: super::content_hash("5")?,
        }],
        priority: 1,
        ..work_verified.clone()
    };
    let _admitted = implementer.admit(&work_unverified, None)?;
    let claim2 = implementer
        .claim_next(2_000, 60_000)?
        .ok_or("missing claim2")?;
    let attempt2_id = claim2.identity;

    let work_old = kiln_impl_core::ImplementationWork {
        title: "Superseded unit".to_owned(),
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: super::external_ref("cairn", "task", "chg-p2/t3")?,
            native_id: "chg-p2/t3".into(),
            version: super::content_hash("6")?,
        }],
        ..work_verified.clone()
    };
    let work_old_id = work_old
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _admitted = implementer.admit(&work_old, None)?;
    let work_new = kiln_impl_core::ImplementationWork {
        revision: 2,
        requested_outcome: "updated outcome".to_owned(),
        ..work_old
    };
    let _superseded = implementer.admit_with_supersession(
        &work_new,
        None,
        kiln_impl_core::SupersessionRule::AbortActive,
        2_500,
    )?;
    Ok((attempt2_id, work_old_id))
}

pub fn seed_works_and_plan(
    implementer: &mut kiln_implementer::Implementer,
) -> Result<WorksBundle, Box<dyn std::error::Error>> {
    let base_ref = super::external_ref("git", "commit", &"1".repeat(40))?;
    let cand_ref = super::external_ref("git", "commit", &"2".repeat(40))?;
    let work_verified = build_verified_work(&base_ref)?;
    let work_verified_id = work_verified
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _admitted = implementer.admit(&work_verified, None)?;
    let (attempt1_id, fence1) = super::receipt::verify_first_attempt(
        implementer,
        &work_verified,
        &work_verified_id,
        &base_ref,
        &cand_ref,
    )?;
    let (attempt2_id, work_old_id) = seed_unverified_and_superseded(implementer, &work_verified)?;
    let (work_plan_id, plan_v1_id) = seed_plan_review_work(implementer, &work_verified)?;
    Ok(WorksBundle {
        work_verified,
        work_verified_id,
        attempt1_id,
        fence1,
        cand_ref,
        attempt2_id,
        work_old_id,
        work_plan_id,
        plan_v1_id,
    })
}
