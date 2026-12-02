//! Test store and synthetic Fleet/CI builders for attention aggregation tests.

pub(super) fn seed_attention_store(
    db_path: &std::path::Path,
) -> Result<
    (
        kiln_core::types::ContentId,
        kiln_core::types::ContentId,
        kiln_implementer::observation::CanonicalSnapshot,
    ),
    Box<dyn std::error::Error>,
> {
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
    let work_item = super::sample_work("onix/kiln", "Task 1 plan gate", "chg-1/t1", "1")?;
    let work_id = work_item
        .identity()
        .map_err(|err| std::io::Error::other(err.message))?;
    implementer.admit(&work_item, None)?;
    let work2 = super::sample_work("onix/other", "Task 2 unknown attempt", "chg-2/t2", "2")?;
    implementer.admit(&work2, None)?;
    let claim2 = implementer.claim_next(1_000, 60_000)?.ok_or("claim2")?;
    let attempt2_id = claim2.identity.clone();
    implementer.fail(
        &attempt2_id,
        claim2.fence,
        2_000,
        kiln_core::implementation::FailureClass::Unknown,
        "lost",
    )?;
    let plan_id = seed_plan_and_campaign(&mut implementer, db_path, &work_id)?;
    let snap = kiln_implementer::observation::ImplementationObservation::open(db_path)
        .map_err(|err| std::io::Error::other(format!("{err:?}")))?
        .snapshot()
        .map_err(|err| std::io::Error::other(format!("{err:?}")))?;
    Ok((attempt2_id, plan_id, snap))
}

fn seed_plan_and_campaign(
    implementer: &mut kiln_implementer::Implementer,
    db_path: &std::path::Path,
    work_id: &kiln_core::types::ContentId,
) -> Result<kiln_core::types::ContentId, Box<dyn std::error::Error>> {
    implementer.plan_review(&kiln_core::implementation::PlanReviewCommand::Configure {
        policy: Some(kiln_core::implementation::PlanReviewPolicy {
            schema: kiln_core::implementation::PLAN_REVIEW_POLICY_SCHEMA.to_owned(),
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            reviewers: std::collections::BTreeSet::from(["local:operator".to_owned()]),
        }),
    })?;
    let plan = kiln_core::implementation::ImplementationPlan {
        schema: kiln_core::implementation::PLAN_SCHEMA.to_owned(),
        work_identity: work_id.clone(),
        revision: 1,
        previous: None,
        author: "agent:coder".into(),
        steps: vec![kiln_core::implementation::PlanStep {
            id: "step-1".into(),
            text: "Implement pure core".into(),
        }],
    };
    let plan_id = plan
        .identity()
        .map_err(|err| std::io::Error::other(err.message))?;
    implementer.plan_review(&kiln_core::implementation::PlanReviewCommand::Propose { plan })?;
    let hash_a = super::repeat_hash("a")?;
    let hash_d = super::repeat_hash("d")?;
    let mut store = kiln_implementer::campaign::CampaignStore::open(db_path)?;
    store.start(super::sample_contract("camp-1", "onix/kiln", &hash_a))?;
    let mut cstate = store.inspect("camp-1")?.ok_or("missing camp-1")?;
    cstate.decisions.insert(
        hash_d.clone(),
        kiln_core::implementation::campaign::HumanDecisionRequest {
            identity: hash_d,
            kind: kiln_core::implementation::campaign::DecisionKind::Preference,
            member: "change:chg-1".to_owned(),
            work_identity: Some(work_id.clone()),
            decision_revision: None,
            policy_identity: hash_a,
            candidate_identity: None,
            state: kiln_core::implementation::campaign::DecisionRequestState::Outstanding,
            created_ms: 1_000,
            question: "Pick path?".to_owned(),
            options: vec!["A".into(), "B".into()],
            recommendation: Some("A".into()),
            priority: 1,
            pending_reason: None,
            resolved_answer: None,
            active_effort_ms: None,
        },
    );
    let cbytes = serde_json::to_vec(&cstate)?;
    rusqlite::Connection::open(db_path)?.execute(
        "UPDATE implementation_campaign SET version = 2, bytes = ?1 WHERE campaign_id = 'camp-1'",
        rusqlite::params![cbytes],
    )?;
    Ok(plan_id)
}

pub(super) fn sample_untrusted_run()
-> Result<crate::engine::model::RunView, Box<dyn std::error::Error>> {
    Ok(crate::engine::model::RunView {
        id: "run-untrusted".into(),
        project_id: "kiln".into(),
        source_revision: "a".repeat(40),
        canonical_tree: super::repeat_hash("b")?,
        repository: kiln_core::types::ExternalRef::new("github", "repo", "onix/kiln")
            .map_err(|err| std::io::Error::other(err.message))?,
        revision: 1,
        attempt_id: kiln_core::types::AttemptId::new("att-1")
            .map_err(|err| std::io::Error::other(err.message))?,
        outcome: kiln_core::domain::Outcome::Pending,
        phase: crate::engine::untrusted::AWAITING_APPROVAL.into(),
        execution: None,
        sequence: 0,
        nodes: Vec::new(),
        controls: kiln_core::workflow::WorkflowControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        error_code: None,
        superseded_by: None,
        superseded_revision: None,
        log_bounds: crate::engine::model::LogBounds {
            maximum_chunk_bytes: 1024,
            maximum_total_bytes: 4096,
            maximum_chunks: 4,
        },
        ordinal: 1,
        parent_run_id: None,
        auto_retry: None,
        selected_nodes: Vec::new(),
        edges: Vec::new(),
        created_at_ms: Some(1_000),
        started_at_ms: None,
        completed_at_ms: None,
        duration_ms: None,
        report_summary: serde_json::Value::Null,
        step_telemetry: Vec::new(),
        dirty_snapshot: None,
        affected: None,
        project_root: None,
        scope_identity: None,
        untrusted: Some(kiln_core::untrusted::UntrustedSummary {
            state: kiln_core::untrusted::UntrustedState::AwaitingApproval,
            reason: kiln_core::untrusted::UntrustedReason::Fork,
            pull_request: 99,
            head_repository: "fork/kiln".into(),
            source_commit: "a".repeat(40),
            approved_by: None,
            approved_by_id: None,
            approved_commit: None,
            approved_at_ms: None,
            counts_for_required_ci: false,
            superseded_by: None,
        }),
        runbook: None,
        fanout_run_id: None,
    })
}

fn sample_foreign_claims() -> Vec<super::super::triage::data::ForeignClaimView> {
    vec![
        super::super::triage::data::ForeignClaimView {
            scope: kiln_core::fleet::FleetScope {
                target: kiln_core::fleet::FleetTarget::Repository("onix/kiln".into()),
                path: kiln_core::fleet::ScopePath::Path("crates".into()),
            },
            scope_text: "onix/kiln crates".into(),
            message_id: "<1@swarm>".into(),
            author: "other-bot".into(),
            holder: "other".into(),
            date_unix_ms: 1_500,
            age_ms: 3_500,
            stale_after_ms: 60_000,
        },
        // Unrelated repo without overlap or local project must not spam inbox.
        super::super::triage::data::ForeignClaimView {
            scope: kiln_core::fleet::FleetScope {
                target: kiln_core::fleet::FleetTarget::Repository("unrelated/repo".into()),
                path: kiln_core::fleet::ScopePath::Whole,
            },
            scope_text: "unrelated/repo .".into(),
            message_id: "<2@swarm>".into(),
            author: "someone".into(),
            holder: "someone".into(),
            date_unix_ms: 1_500,
            age_ms: 3_500,
            stale_after_ms: 60_000,
        },
    ]
}

pub(super) fn sample_fleet_input(
    attempt2_id: &kiln_core::types::ContentId,
    now_ms: u64,
) -> Result<super::super::triage::data::FleetAttentionInput, Box<dyn std::error::Error>> {
    Ok(super::super::triage::data::FleetAttentionInput {
        health: super::super::triage::data::SourceHealth {
            is_configured: true,
            is_available: true,
            error: None,
        },
        decisions: vec![kiln_core::fleet::Decision {
            identity: super::repeat_hash("e")?,
            session: super::repeat_hash("f")?,
            attempt: attempt2_id.clone(),
            question: "Continue?".into(),
            raised_ms: 2_000,
            answer: None,
            closed_ms: None,
        }],
        claims: vec![kiln_core::fleet::FleetClaim {
            identity: super::repeat_hash("c")?,
            scope: kiln_core::fleet::FleetScope {
                target: kiln_core::fleet::FleetTarget::Repository("onix/kiln".into()),
                path: kiln_core::fleet::ScopePath::Whole,
            },
            holder: kiln_core::fleet::FleetAgent {
                tool: "omp".into(),
                host: "aspen3".into(),
                session: "s1".into(),
            },
            purpose: "work".into(),
            fence: 1,
            initial_fence: None,
            granted_ms: 1_000,
            expires_ms: now_ms + 60_000,
            state: kiln_core::fleet::ClaimState::Open,
            attempt: None,
            claim_mirror: kiln_core::fleet::MirrorStatus::Pending,
            release_mirror: kiln_core::fleet::MirrorStatus::Pending,
            extra_scopes: Vec::new(),
            touched: Vec::new(),
            pinned: Vec::new(),
            carved_units: Vec::new(),
            renew_count: 0,
            whole_reason: None,
        }],
        foreign_claims: sample_foreign_claims(),
        attempt_hints: std::collections::BTreeMap::new(),
    })
}

pub(super) fn degraded_fleet_input() -> super::super::triage::data::FleetAttentionInput {
    super::super::triage::data::FleetAttentionInput {
        health: super::super::triage::data::SourceHealth {
            is_configured: true,
            is_available: false,
            error: Some("fleet_unavailable".into()),
        },
        decisions: Vec::new(),
        claims: Vec::new(),
        foreign_claims: Vec::new(),
        attempt_hints: std::collections::BTreeMap::new(),
    }
}
