fn revise_head_source(h: &super::driver::Harness) -> super::env::TestResult<String> {
    let repo = h.fixture.repository()?;
    let parent = git2::Oid::from_str(&h.source(0)?)?;
    Ok(super::env::commit(
        &repo,
        Some(parent),
        "revised",
        &[("base.txt", "base\n"), ("first.txt", "revised\n")],
    )?
    .to_string())
}

// r[verify kiln.review.queue.speculative.failure]
#[test]
fn window_shrinks_after_ejection_cancels_queued_runs_and_grows_after_landing()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new(super::env::window(1, 2), 3)?;
    h.enqueue_all()?;
    h.tick()?;
    assert!(
        h.queue(2, "/candidate_commit")?.is_null(),
        "outside the window"
    );
    let head = h.candidate(0)?;
    let stale = h.candidate(1)?;
    let stale_run = h.run_id(1)?;
    assert_eq!(
        super::env::text(&h.run(&stale_run)?, "/outcome")?,
        "Pending"
    );
    // A new head revision revokes its queued authorization while the second
    // candidate's run still waits for the project slot (not dispatched).
    let revised = revise_head_source(&h)?;
    super::env::accepted(h.action(
        0,
        super::env::AUTHOR,
        "revise",
        serde_json::json!({"type": "upload", "commit": revised}),
    )?)?;
    h.tick()?;
    assert_eq!(h.status(0)?, "blocked");
    assert_eq!(
        super::env::text(&h.detail(0)?, "/queue/detail")?,
        "review_queue_authority_changed"
    );
    assert_eq!(
        super::env::text(&h.run(&stale_run)?, "/outcome")?,
        "Cancelled",
        "undispatched superseded candidate run is cancelled"
    );
    let rebuilt = h.candidate(1)?;
    assert_ne!(rebuilt, stale);
    assert_eq!(
        h.parents(&rebuilt)?,
        (h.fixture.target.clone(), h.source(1)?)
    );
    h.tick()?;
    assert!(
        h.queue(2, "/candidate_commit")?.is_null(),
        "window shrank to one after the ejection"
    );
    // The ejected head's still-running CI result is ignored.
    h.finish(&head, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, h.fixture.target);
    h.finish(&rebuilt, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, rebuilt);
    h.tick()?;
    let last = h.candidate(2)?;
    assert_eq!(h.parents(&last)?, (rebuilt, h.source(2)?));
    h.finish(&last, true)?;
    h.tick()?;
    assert_eq!(h.fixture.target()?, last);
    assert!(super::env::field(&h.detail(0)?, "/change/submission")?.is_null());
    Ok(())
}

// r[verify kiln.review.queue.speculative.chain]
// r[verify kiln.review.queue.speculative.chain.scenario.restart]
#[test]
fn restart_mid_window_keeps_candidates_and_runs_without_duplicate_dispatch()
-> super::env::TestResult {
    let mut h = super::driver::Harness::new(super::env::window(1, 3), 3)?;
    h.enqueue_all()?;
    h.tick()?;
    let candidates: Vec<String> = (0..3)
        .map(|i| h.candidate(i))
        .collect::<super::env::TestResult<_>>()?;
    let runs: Vec<String> = (0..3)
        .map(|i| h.run_id(i))
        .collect::<super::env::TestResult<_>>()?;
    let chains: Vec<serde_json::Value> = (0..3)
        .map(|i| h.queue(i, "/chain"))
        .collect::<super::env::TestResult<_>>()?;
    let operations = h.fixture.operation_requests()?;
    let dispatches = h.backend.lock().dispatches;
    let mut h = h.restart()?;
    h.tick()?;
    for index in 0..3 {
        assert_eq!(h.candidate(index)?, *candidates.get(index).ok_or("c")?);
        assert_eq!(h.run_id(index)?, *runs.get(index).ok_or("r")?);
        assert_eq!(
            h.queue(index, "/chain")?,
            *chains.get(index).ok_or("chain")?
        );
    }
    assert_eq!(h.fixture.operation_requests()?, operations);
    assert_eq!(h.backend.lock().dispatches, dispatches);
    for (index, candidate) in candidates.iter().enumerate() {
        h.finish(candidate, true)?;
        h.tick()?;
        assert_eq!(h.fixture.target()?, *candidate);
        // Restart again after each landing, before the next candidate's result.
        h = h.restart()?;
        h.tick()?;
        assert_eq!(h.status(index)?, "submitted");
        for later in index + 1..3 {
            assert_eq!(h.candidate(later)?, *candidates.get(later).ok_or("c")?);
            assert_eq!(h.run_id(later)?, *runs.get(later).ok_or("r")?);
        }
    }
    assert_eq!(
        h.backend.lock().dispatches,
        3,
        "each candidate dispatched once"
    );
    // Three builds plus three submits; restarts never redispatch an operation.
    assert_eq!(h.fixture.operation_requests()?, operations + 3);
    Ok(())
}

fn fetch_root_view(
    workspace: &kiln_web_service::code_review::Workspace,
    now_ms: i64,
) -> super::env::TestResult<serde_json::Value> {
    super::env::accepted(workspace.response(
        "GET",
        "/api/code-review",
        &[],
        kiln_web_service::code_review::RequestContext {
            role: kiln_web_service::engine::Role::Viewer,
            principal: super::env::SUBMITTER,
            now_ms,
            ci: &[],
        },
    ))
}

// r[verify kiln.review.queue.speculative.window_projection]
// r[verify kiln.review.queue.speculative.window_projection.scenario.exposed]
#[test]
fn code_review_api_projects_speculative_queue_windows_and_omits_serial_bounds()
-> super::env::TestResult {
    let mut speculative = super::driver::Harness::new(super::env::window(1, 3), 2)?;
    let initial = fetch_root_view(&speculative.workspace, 100)?;
    let windows = super::env::field(&initial, "/queue_windows")?
        .as_array()
        .ok_or("queue_windows")?;
    assert_eq!(windows.len(), 1);
    let first = windows.first().ok_or("first window")?;
    assert_eq!(super::env::field(first, "/target_ref")?, "refs/heads/main");
    assert_eq!(super::env::field(first, "/mode")?, "speculative");
    assert_eq!(super::env::field(first, "/depth")?, 3);
    assert_eq!(
        super::env::field(first, "/bounds")?,
        &serde_json::json!({"floor": 1, "ceiling": 3, "increase": 1, "decrease": 1})
    );
    // Ejecting an incompatible entry shrinks the recorded depth and surfaces it in /api/code-review.
    speculative.enqueue_all()?;
    speculative.tick()?;
    let candidate = speculative.candidate(0)?;
    speculative.finish(&candidate, false)?;
    speculative.tick()?;
    let shrunk = fetch_root_view(&speculative.workspace, 200)?;
    assert_eq!(super::env::field(&shrunk, "/queue_windows/0/depth")?, 2);
    assert_eq!(
        super::env::field(&shrunk, "/queue_windows/0/mode")?,
        "speculative"
    );
    // Serial mode omits speculative window claims rather than fabricating defaults.
    let serial_harness = super::driver::Harness::new(super::env::serial(), 1)?;
    let serial_view = fetch_root_view(&serial_harness.workspace, 100)?;
    let serial_windows = super::env::field(&serial_view, "/queue_windows")?
        .as_array()
        .ok_or("serial queue_windows")?;
    assert_eq!(serial_windows.len(), 1);
    let serial_first = serial_windows.first().ok_or("first serial window")?;
    assert_eq!(
        super::env::field(serial_first, "/target_ref")?,
        "refs/heads/main"
    );
    assert_eq!(super::env::field(serial_first, "/mode")?, "serial");
    assert!(serial_first.get("depth").is_none());
    assert!(serial_first.get("bounds").is_none());
    Ok(())
}
