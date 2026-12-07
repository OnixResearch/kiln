#[test]
fn restart_recovers_same_queue_candidate_and_run_without_dispatching_or_approving_again()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new()?;
    h.enqueue()?;
    h.tick()?;
    let candidate = h.candidate()?;
    h.tick()?;
    let run = h.run_id()?;
    let before = h.detail()?;
    // Drop both persistence owners before reopening the same admitted profiles.
    let super::driver::Harness {
        fixture,
        workspace,
        engine,
        backend,
        change_id,
        now_ms,
    } = h;
    drop(workspace);
    drop(engine);
    let workspace = kiln_web_service::code_review::Workspace::new(Some(fixture.review.clone()))?;
    let engine = fixture.engine(backend.clone())?;
    let mut h = super::driver::Harness {
        fixture,
        workspace,
        engine,
        backend,
        change_id,
        now_ms,
    };
    let _notifications = h.engine.poll()?;
    h.tick()?;
    let recovered = h.detail()?;
    assert_eq!(
        super::env::text(&recovered, "/queue/id")?,
        super::env::text(&before, "/queue/id")?
    );
    assert_eq!(h.candidate()?, candidate);
    assert_eq!(h.run_id()?, run);
    assert_eq!(
        super::env::field(&recovered, "/change/votes")?,
        super::env::field(&before, "/change/votes")?
    );
    assert_eq!(h.backend.lock().dispatches, 1);
    assert_eq!(h.fixture.target()?, h.fixture.target);
    h.finish(&candidate, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, candidate);
    assert_eq!(
        super::env::text(&h.detail()?, "/queue/status")?,
        "submitted"
    );
    assert_eq!(h.backend.lock().dispatches, 1);
    Ok(())
}

#[test]
fn only_submitters_can_enqueue_and_owner_can_cancel_without_any_ci_dispatch()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new()?;
    let target = h.fixture.target.clone();
    assert_eq!(
        h.action(
            super::env::AUTHOR,
            "author-cannot-enqueue",
            serde_json::json!({"type": "enqueue", "expected_target": target}),
        )?
        .status,
        403
    );
    h.enqueue()?;
    assert_eq!(
        h.action(
            super::env::REVIEWER,
            "reviewer-cannot-dequeue",
            serde_json::json!({"type": "dequeue"}),
        )?
        .status,
        403
    );
    super::env::accepted(h.action(
        super::env::AUTHOR,
        "owner-dequeue",
        serde_json::json!({"type": "dequeue"}),
    )?)?;
    h.tick()?;
    assert_eq!(
        super::env::text(&h.detail()?, "/queue/status")?,
        "cancelled"
    );
    assert_eq!(h.fixture.target()?, h.fixture.target);
    assert_eq!(h.backend.lock().dispatches, 0);
    Ok(())
}

#[test]
fn queue_admission_requires_ci_and_explicit_integration_capability() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let mut no_ci = fixture.review.clone();
    no_ci.policy.require_ci = false;
    assert!(kiln_web_service::code_review::Workspace::new(Some(no_ci)).is_err());
    let mut no_integration = fixture.review.clone();
    no_integration
        .provider
        .capabilities
        .retain(|cap| *cap != kiln_provider_api::change_review::ReviewCapability::BuildIntegration);
    assert!(kiln_web_service::code_review::Workspace::new(Some(no_integration)).is_err());
    assert_eq!(fixture.target()?, fixture.target);
    Ok(())
}

fn assert_monorepo_scope_facts(
    h: &super::multi::Monorepo,
    candidate: &str,
    primary_id: &str,
) -> super::env::TestResult {
    let fact = |project: &str, run: &str, ordinal: u64, scope: Option<String>| {
        kiln_review_core::change_review::CiFact {
            project: project.into(),
            repository: h.fixture.review.provider.repository_id.clone(),
            revision: candidate.to_owned(),
            run_id: run.into(),
            ordinal,
            success: true,
            full_run: true,
            clean: true,
            scope_identity: scope,
            terminal: true,
            untrusted: None,
            checks: Vec::new(),
        }
    };
    let mut ci = vec![
        fact("fixture", primary_id, 100, Some(h.scope("fixture")?)),
        fact("other", "other-run", 101, Some(h.scope("other")?)),
        fact("docs", "stale-docs-run", 102, Some("0".repeat(64))),
    ];
    let stale = h.detail_with(&ci)?;
    assert_eq!(super::env::field(&stale, "/checklist/ready")?, false);
    assert_eq!(
        super::env::text(super::multi::row(&stale, "docs")?, "/state")?,
        "stale_scope"
    );
    assert_eq!(
        super::env::text(super::multi::row(&stale, "fixture")?, "/state")?,
        "passed"
    );
    assert_eq!(
        super::env::text(super::multi::row(&stale, "other")?, "/outcome")?,
        "skipped"
    );
    ci.push(fact(
        "docs",
        "current-docs-run",
        103,
        Some(h.scope("docs")?),
    ));
    let current = h.detail_with(&ci)?;
    assert_eq!(
        super::env::text(super::multi::row(&current, "docs")?, "/state")?,
        "passed"
    );
    assert_eq!(super::env::field(&current, "/checklist/ready")?, true);
    Ok(())
}

// r[verify kiln.monorepo.gating]
#[test]
fn monorepo_queue_tests_every_affected_project_at_its_current_scope() -> super::env::TestResult {
    let mut h = super::multi::Monorepo::new()?;
    let (candidate, runs) = h.start()?;
    assert_eq!(runs.len(), 2, "one candidate run per affected project");
    let dispatches = |mono: &super::multi::Monorepo, id: &str| -> super::env::TestResult<usize> {
        Ok(mono.backend(id)?.lock().dispatches)
    };
    assert_eq!(dispatches(&h, "fixture")?, 1);
    assert_eq!(dispatches(&h, "docs")?, 1);
    assert_eq!(dispatches(&h, "other")?, 0, "skipped projects never run");
    let by_project: std::collections::BTreeMap<String, serde_json::Value> = runs
        .iter()
        .map(|id| {
            let run = h.run(id)?;
            assert_eq!(super::env::text(&run, "/source_revision")?, candidate);
            Ok((super::env::text(&run, "/project_id")?, run))
        })
        .collect::<super::env::TestResult<_>>()?;
    let docs = by_project.get("docs").ok_or("docs run")?;
    assert_eq!(super::env::text(docs, "/scope_identity")?, h.scope("docs")?);
    assert_eq!(
        super::env::text(docs, "/affected/reasons/0/kind")?,
        "declared"
    );
    let primary = by_project.get("fixture").ok_or("fixture run")?;
    assert_eq!(
        super::env::text(primary, "/affected/reasons/0/kind")?,
        "path"
    );
    let primary_id = super::env::text(primary, "/id")?;
    assert_monorepo_scope_facts(&h, &candidate, &primary_id)?;
    // Real CI: the target moves only after every affected project passed.
    h.finish("fixture", true)?;
    h.tick()?;
    let waiting = h.detail_with(&[])?;
    assert_eq!(super::env::text(&waiting, "/queue/status")?, "waiting_ci");
    assert_eq!(h.fixture.target()?, h.fixture.target);
    h.finish("docs", true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, candidate);
    assert_eq!(
        super::env::text(&h.detail_with(&[])?, "/queue/status")?,
        "submitted"
    );
    assert_eq!(dispatches(&h, "other")?, 0);
    Ok(())
}

// r[verify kiln.monorepo.gating]
#[test]
fn monorepo_queue_failure_of_any_affected_project_blocks_submission() -> super::env::TestResult {
    let mut h = super::multi::Monorepo::new()?;
    let (_candidate, runs) = h.start()?;
    assert_eq!(runs.len(), 2);
    h.finish("fixture", true)?;
    h.finish("docs", false)?;
    h.tick()?;
    let detail = h.detail_with(&[])?;
    assert_eq!(super::env::text(&detail, "/queue/status")?, "blocked");
    assert_eq!(
        super::env::text(&detail, "/queue/detail")?,
        "review_queue_ci_failed"
    );
    assert_eq!(h.fixture.target()?, h.fixture.target);
    assert!(super::env::field(&detail, "/change/submission")?.is_null());
    Ok(())
}
