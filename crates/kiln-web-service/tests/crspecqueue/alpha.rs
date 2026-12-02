// r[verify kiln.review.queue.speculative.window]
// r[verify kiln.review.queue.speculative.window.scenario.three]
#[test]
fn window_of_three_starts_every_candidate_ci_before_the_first_submit_and_lands_in_order()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new(super::env::window(1, 3), 3)?;
    h.enqueue_all()?;
    h.tick()?;
    let target = h.fixture.target.clone();
    assert_eq!(h.fixture.target()?, target, "nothing lands before CI");
    let candidates: Vec<String> = (0..3)
        .map(|i| h.candidate(i))
        .collect::<super::env::TestResult<_>>()?;
    let runs: Vec<String> = (0..3)
        .map(|i| h.run_id(i))
        .collect::<super::env::TestResult<_>>()?;
    assert_eq!(
        runs.iter().collect::<std::collections::BTreeSet<_>>().len(),
        3
    );
    // Candidate k is stacked on candidate k-1, rooted at the exact target.
    let mut base = target.clone();
    for (index, candidate) in candidates.iter().enumerate() {
        assert_eq!(h.parents(candidate)?, (base.clone(), h.source(index)?));
        assert_eq!(h.status(index)?, "waiting_ci");
        assert_eq!(
            super::env::text(&h.queue(index, "/chain")?, "/root_target")?,
            target
        );
        assert_eq!(
            h.queue(index, "/chain/predecessors")?
                .as_array()
                .ok_or("predecessors")?
                .len(),
            index
        );
        assert_eq!(
            super::env::text(&h.queue(index, "")?, "/target_commit")?,
            base
        );
        let run = h.run(runs.get(index).ok_or("run")?)?;
        assert_eq!(super::env::text(&run, "/source_revision")?, *candidate);
        assert_eq!(super::env::text(&run, "/outcome")?, "Pending");
        base = candidate.clone();
    }
    // Every candidate CI run is admitted before anything submits.
    for (index, candidate) in candidates.iter().enumerate() {
        assert!(super::env::field(&h.detail(index)?, "/change/submission")?.is_null());
        h.finish(candidate, true)?;
        h.tick()?;
        assert_eq!(h.fixture.target()?, *candidate, "lands in queue order");
        assert_eq!(h.status(index)?, "submitted");
        let detail = h.detail(index)?;
        assert_eq!(super::env::text(&detail, "/change/state")?, "submitted");
        assert_eq!(
            super::env::text(&detail, "/change/submission/result_commit")?,
            *candidate
        );
        for later in index + 1..3 {
            assert_ne!(h.status(later)?, "submitted");
        }
    }
    assert_eq!(h.backend.lock().dispatches, 3, "no candidate re-tested");
    Ok(())
}

// r[verify kiln.review.queue.speculative.failure]
// r[verify kiln.review.queue.speculative.failure.scenario.middle]
// r[verify kiln.review.queue.speculative.chain.scenario.late]
#[test]
fn failing_middle_entry_ejects_only_itself_and_later_entry_rebuilds_with_fresh_ci()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new(super::env::window(1, 3), 3)?;
    h.enqueue_all()?;
    h.tick()?;
    let first = h.candidate(0)?;
    let middle = h.candidate(1)?;
    let stale = h.candidate(2)?;
    let stale_run = h.run_id(2)?;
    let stale_chain = super::env::text(&h.queue(2, "/chain")?, "/id")?;
    h.finish(&first, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, first);
    h.finish(&middle, false)?;
    h.tick()?;
    assert_eq!(h.status(1)?, "blocked");
    assert_eq!(
        super::env::text(&h.detail(1)?, "/queue/detail")?,
        "review_queue_ci_failed"
    );
    assert_eq!(h.status(0)?, "submitted", "earlier entry unaffected");
    // Only the failing entry is ejected; the later one is rebuilt on the
    // landed target without the failing candidate, with fresh CI.
    assert_ne!(h.status(2)?, "blocked");
    let rebuilt = h.candidate(2)?;
    assert_ne!(rebuilt, stale);
    assert_eq!(h.parents(&rebuilt)?, (first.clone(), h.source(2)?));
    assert_eq!(
        super::env::text(&h.queue(2, "/chain")?, "/root_target")?,
        first
    );
    assert!(
        h.queue(2, "/superseded_chains")?
            .as_array()
            .ok_or("superseded")?
            .contains(&serde_json::json!(stale_chain))
    );
    let fresh_run = h.run_id(2)?;
    assert_ne!(fresh_run, stale_run);
    assert_eq!(
        super::env::text(&h.run(&fresh_run)?, "/source_revision")?,
        rebuilt
    );
    // The superseded run was already dispatched; its late success is ignored.
    h.finish(&stale, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, first, "superseded success never lands");
    assert_eq!(h.status(2)?, "waiting_ci");
    assert_eq!(h.candidate(2)?, rebuilt);
    h.finish(&rebuilt, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, rebuilt);
    assert_eq!(h.status(2)?, "submitted");
    assert!(super::env::field(&h.detail(1)?, "/change/submission")?.is_null());
    let repo = h.fixture.repository()?;
    assert!(
        !repo.graph_descendant_of(
            git2::Oid::from_str(&rebuilt)?,
            git2::Oid::from_str(&h.source(1)?)?
        )?,
        "failing source never reaches the target"
    );
    Ok(())
}
