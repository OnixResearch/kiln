#[test]
fn queue_tests_and_submits_exact_combined_commit_without_transferring_source_votes()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new()?;
    let original = h.detail()?;
    let revision = super::env::text(&original, "/change/revisions/0/id")?;
    let votes = super::env::field(&original, "/change/votes")?.clone();
    h.enqueue()?;
    h.tick()?;
    let candidate = h.candidate()?;
    assert_ne!(candidate, h.fixture.source);
    h.assert_merge(&candidate, &h.fixture.target)?;
    assert_eq!(h.fixture.target()?, h.fixture.target);
    h.tick()?;
    let run_id = h.run_id()?;
    let run = h.run(&run_id)?;
    assert_eq!(super::env::text(&run, "/source_revision")?, candidate);
    assert_eq!(super::env::text(&run, "/outcome")?, "Pending");
    assert_eq!(h.fixture.target()?, h.fixture.target);
    h.finish(&candidate, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, candidate);
    let submitted = h.detail()?;
    assert_eq!(super::env::text(&submitted, "/queue/status")?, "submitted");
    assert_eq!(super::env::text(&submitted, "/change/state")?, "submitted");
    assert_eq!(
        super::env::text(&submitted, "/change/revisions/0/id")?,
        revision
    );
    assert_eq!(
        super::env::text(&submitted, "/change/revisions/0/commit")?,
        h.fixture.source
    );
    assert_eq!(super::env::field(&submitted, "/change/votes")?, &votes);
    assert_eq!(
        super::env::text(&submitted, "/change/votes/0/revision")?,
        revision
    );
    assert_eq!(
        super::env::text(&submitted, "/change/submission/result_commit")?,
        candidate
    );
    Ok(())
}

#[test]
fn failed_candidate_ci_never_advances_target() -> super::env::TestResult {
    let mut h = super::driver::Harness::new()?;
    h.enqueue()?;
    h.tick()?;
    let candidate = h.candidate()?;
    h.tick()?;
    let run_id = h.run_id()?;
    h.finish(&candidate, false)?;
    assert_eq!(
        super::env::text(&h.run(&run_id)?, "/outcome")?,
        "DomainFailure"
    );
    h.tick()?;
    let detail = h.detail()?;
    assert_eq!(super::env::text(&detail, "/queue/status")?, "blocked");
    assert_eq!(
        super::env::text(&detail, "/queue/detail")?,
        "review_queue_ci_failed"
    );
    assert_eq!(h.fixture.target()?, h.fixture.target);
    assert!(super::env::field(&detail, "/change/submission")?.is_null());
    assert_eq!(
        h.action(
            super::env::SUBMITTER,
            "cannot-prepare-failed",
            serde_json::json!({"type": "prepare_submit"}),
        )?
        .status,
        409
    );
    Ok(())
}

#[test]
fn moved_target_invalidates_old_success_and_requires_a_new_exact_candidate_run()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new()?;
    h.enqueue()?;
    h.tick()?;
    let old_candidate = h.candidate()?;
    h.tick()?;
    let old_run = h.run_id()?;
    h.finish(&old_candidate, true)?;
    let moved = advance_target_ref(&h)?;
    h.tick()?;
    let invalidated = h.detail()?;
    assert_eq!(
        super::env::text(&invalidated, "/queue/target_commit")?,
        moved
    );
    assert!(super::env::field(&invalidated, "/queue/candidate_commit")?.is_null());
    assert!(super::env::field(&invalidated, "/queue/ci_run")?.is_null());
    assert_eq!(h.fixture.target()?, moved);
    h.tick()?;
    let replacement = h.candidate()?;
    assert_ne!(replacement, old_candidate);
    h.assert_merge(&replacement, &moved)?;
    h.tick()?;
    let replacement_run = h.run_id()?;
    assert_ne!(replacement_run, old_run);
    assert_eq!(
        super::env::text(&h.run(&replacement_run)?, "/source_revision")?,
        replacement
    );
    h.tick()?;
    assert_eq!(
        h.fixture.target()?,
        moved,
        "old passing CI cannot qualify a new candidate"
    );
    assert_eq!(
        super::env::text(&h.detail()?, "/queue/status")?,
        "waiting_ci"
    );
    h.finish(&replacement, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, replacement);
    assert_eq!(
        super::env::text(&h.detail()?, "/queue/status")?,
        "submitted"
    );
    Ok(())
}

fn advance_target_ref(h: &super::driver::Harness) -> super::env::TestResult<String> {
    let repo = h.fixture.repository()?;
    let id = super::env::commit(
        &repo,
        Some(git2::Oid::from_str(&h.fixture.target)?),
        "target moves",
        &[
            ("base.txt", "base\n"),
            ("target.txt", "target\n"),
            ("later.txt", "later\n"),
        ],
    )?;
    repo.reference(super::env::MAIN, id, true, "disposable competing writer")?;
    Ok(id.to_string())
}

#[test]
fn uploading_a_new_revision_blocks_the_queued_approved_source_even_after_ci_success()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new()?;
    let original = h.detail()?;
    let original_revision = super::env::text(&original, "/change/revisions/0/id")?;
    h.enqueue()?;
    h.tick()?;
    let candidate = h.candidate()?;
    h.tick()?;
    let second = h.fixture.second.clone();
    super::env::accepted(h.action(
        super::env::AUTHOR,
        "new-revision",
        serde_json::json!({"type": "upload", "commit": second}),
    )?)?;
    h.finish(&candidate, true)?;
    h.tick()?;
    let stale = h.detail()?;
    assert_eq!(super::env::text(&stale, "/queue/status")?, "blocked");
    assert_eq!(
        super::env::text(&stale, "/queue/detail")?,
        "review_queue_authority_changed"
    );
    assert_eq!(
        super::env::text(&stale, "/queue/revision")?,
        original_revision
    );
    assert_eq!(
        super::env::text(&stale, "/change/votes/0/revision")?,
        original_revision
    );
    assert_ne!(
        super::env::text(&stale, "/change/revisions/1/id")?,
        original_revision
    );
    assert_eq!(h.fixture.target()?, h.fixture.target);
    assert!(super::env::field(&stale, "/change/submission")?.is_null());
    Ok(())
}
