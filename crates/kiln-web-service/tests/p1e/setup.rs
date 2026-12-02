pub struct SeededFixture {
    pub work_plan_id: kiln_core::types::ContentId,
    pub plan_id: kiln_core::types::ContentId,
    pub work_unknown_id: kiln_core::types::ContentId,
    pub attempt_id: kiln_core::types::ContentId,
    pub fence: u64,
}

fn content_hash(ch: &str) -> Result<kiln_core::types::ContentId, Box<dyn std::error::Error>> {
    kiln_core::types::ContentId::from_blake3_hex(ch.repeat(64))
        .map_err(|error| std::io::Error::other(format!("{error:?}")).into())
}

fn build_plan_work()
-> Result<kiln_core::implementation::ImplementationWork, Box<dyn std::error::Error>> {
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "local:operator".to_owned(),
        repository: "onix/kiln".to_owned(),
        project: "kiln".to_owned(),
        base: None,
        title: "Plan blocked unit".to_owned(),
        requested_outcome: "deliver".to_owned(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "a1".into(),
            statement: "verified".into(),
        }],
        dependencies: Vec::new(),
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: kiln_core::types::ExternalRef::new("cairn", "task", "chg-plan/t1")
                .map_err(|error| std::io::Error::other(format!("{error:?}")))?,
            native_id: "chg-plan/t1".into(),
            version: content_hash("1")?,
        }],
        permitted_paths: vec!["crates".into()],
        permitted_effects: std::collections::BTreeSet::new(),
        verification_profile: content_hash("9")?,
        budget: kiln_core::implementation::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
    })
}

fn start_campaign(db_path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut store = kiln_implementer::campaign::CampaignStore::open(db_path)?;
    let hash_a = content_hash("a")?;
    let _started = store.start(kiln_core::implementation::campaign::CampaignContract {
        schema: kiln_core::implementation::campaign::CAMPAIGN_SCHEMA.to_owned(),
        campaign_id: "camp-p1".to_owned(),
        revision: 1,
        repository: "onix/other".to_owned(),
        members: vec![kiln_core::implementation::campaign::MemberBinding {
            selector: kiln_core::implementation::campaign::MemberSelector::WholeChange {
                change: "chg-unk".to_owned(),
            },
            prerequisite_inclusion: false,
            profile: kiln_core::implementation::campaign::WorkflowProfile::SpecDriven,
            profile_version: hash_a.clone(),
            policy: hash_a.clone(),
            repository_instructions: hash_a.clone(),
            integration_policy: hash_a.clone(),
            goal: kiln_core::implementation::campaign::CompletionGoal::VerifiedCandidate,
            required_checks: Vec::new(),
            required_reviews: Vec::new(),
            context: Vec::new(),
        }],
        max_concurrency: 1,
        max_outstanding_decisions: 4,
        parent_budget_id: hash_a.clone(),
        agent_definition: hash_a,
        require_one_writer_per_repository: true,
    })?;
    Ok(())
}

fn propose_plan(
    implementer: &mut kiln_implementer::Implementer,
    work_plan_id: &kiln_core::types::ContentId,
) -> Result<kiln_core::types::ContentId, Box<dyn std::error::Error>> {
    let _configured =
        implementer.plan_review(&kiln_core::implementation::PlanReviewCommand::Configure {
            policy: Some(kiln_core::implementation::PlanReviewPolicy {
                schema: kiln_core::implementation::PLAN_REVIEW_POLICY_SCHEMA.to_owned(),
                repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
                reviewers: std::collections::BTreeSet::from(["local:operator".to_owned()]),
            }),
        })?;
    let plan = kiln_core::implementation::ImplementationPlan {
        schema: kiln_core::implementation::PLAN_SCHEMA.to_owned(),
        work_identity: work_plan_id.clone(),
        revision: 1,
        previous: None,
        author: "agent:coder".into(),
        steps: vec![kiln_core::implementation::PlanStep {
            id: "s1".into(),
            text: "Build core".into(),
        }],
    };
    let plan_id = plan
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _proposed =
        implementer.plan_review(&kiln_core::implementation::PlanReviewCommand::Propose { plan })?;
    Ok(plan_id)
}

pub fn seed_implementer_and_campaign(
    db_path: &std::path::Path,
) -> Result<SeededFixture, Box<dyn std::error::Error>> {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from([
            "onix/kiln".to_owned(),
            "onix/other".to_owned(),
        ]),
        actors: std::collections::BTreeSet::from(["local:operator".to_owned()]),
    };
    let mut implementer = kiln_implementer::Implementer::open_with_local_operator(
        db_path,
        enrollment,
        "local:operator",
    )?;
    let work_plan_item = build_plan_work()?;
    let work_plan_id = work_plan_item
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _admitted = implementer.admit(&work_plan_item, None)?;

    let work_unknown = kiln_core::implementation::ImplementationWork {
        repository: "onix/other".to_owned(),
        title: "Unknown termination unit".to_owned(),
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: kiln_core::types::ExternalRef::new("cairn", "task", "chg-unk/t2")
                .map_err(|error| std::io::Error::other(format!("{error:?}")))?,
            native_id: "chg-unk/t2".into(),
            version: content_hash("2")?,
        }],
        ..work_plan_item
    };
    let work_unknown_id = work_unknown
        .identity()
        .map_err(|error| std::io::Error::other(error.message))?;
    let _admitted = implementer.admit(&work_unknown, None)?;
    let claim = implementer
        .claim_next(1_000, 60_000)?
        .ok_or("missing claim")?;
    let attempt_id = claim.identity.clone();
    let fence = claim.fence;
    implementer.fail(
        &attempt_id,
        fence,
        2_000,
        kiln_core::implementation::FailureClass::Unknown,
        "ambiguous",
    )?;
    let plan_id = propose_plan(&mut implementer, &work_plan_id)?;
    start_campaign(db_path)?;
    Ok(SeededFixture {
        work_plan_id,
        plan_id,
        work_unknown_id,
        attempt_id,
        fence,
    })
}
