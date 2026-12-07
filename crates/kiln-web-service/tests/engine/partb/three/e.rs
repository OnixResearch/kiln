fn assert_second_approved(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    second: &str,
    next: &str,
) -> crate::support::TestResult {
    // The interactive operator approves the exact new commit: it dispatches.
    let approved = super::super::common::helpers::approve(
        engine,
        super::super::common::helpers::Approval {
            run: second,
            commit: next,
            id: "local:operator",
            role: kiln_web_service::engine::Role::Operator,
            key: "a5",
        },
    )?;
    assert_eq!(approved.status, 200);
    let approved_json = crate::support::client::value(&approved)?;
    assert_eq!(
        super::super::common::helpers::at(&approved_json, "/untrusted/state"),
        "approved"
    );
    assert_eq!(
        super::super::common::helpers::at(&approved_json, "/untrusted/approved_commit"),
        next
    );
    assert_eq!(
        super::super::common::helpers::at(&approved_json, "/untrusted/counts_for_required_ci"),
        false
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

pub(super) fn supersede_and_approve_second(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    first: &str,
    revision: &str,
    next: &str,
) -> crate::support::TestResult<String> {
    // A new commit returns the pull request to blocked and supersedes the old run.
    let response = super::super::common::ops::trigger_fork_pr(
        engine,
        "00000000-0000-4000-8000-0000000000a2",
        next,
    )?;
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&response)?, "/status"),
        "awaiting_approval"
    );
    let second = super::super::common::helpers::run_id(&response)?;
    let old = super::super::common::ops::get_run(engine, first)?;
    assert_eq!(
        super::super::common::helpers::at(&old, "/error_code"),
        "untrusted_superseded"
    );
    assert_eq!(
        super::super::common::helpers::at(&old, "/untrusted/state"),
        "superseded"
    );
    let superseded = super::super::common::helpers::approve(
        engine,
        super::super::common::helpers::Approval {
            run: first,
            commit: revision,
            id: "local:operator",
            role: kiln_web_service::engine::Role::Operator,
            key: "a4",
        },
    )?;
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&superseded)?, "/code"),
        "untrusted_run_superseded"
    );
    assert_eq!(backend.lock().dispatches, 0);
    assert_second_approved(engine, backend, &second, next)?;
    Ok(second)
}

fn verify_exact_retry_and_pending_gate(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    rerun_path: &str,
    next: &str,
    pending: &str,
) -> crate::support::TestResult {
    let retry = crate::support::client::value(&crate::support::client::call(
        engine,
        "POST",
        rerun_path,
        serde_json::json!({"request_id": "r2", "mode": "exact"}),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        super::super::common::helpers::at(&retry, "/untrusted/state"),
        "approved"
    );
    assert_eq!(
        super::super::common::helpers::at(&retry, "/untrusted/approved_commit"),
        next
    );
    assert_eq!(backend.lock().dispatches, 2);
    let retry_id = super::super::common::helpers::at(&retry, "/id")
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "retry id missing".to_owned())?;
    let cache = crate::support::client::call(
        engine,
        "POST",
        &format!("/api/runs/{retry_id}/cache/publish"),
        serde_json::json!({}),
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&cache)?, "/code"),
        "untrusted_run_cache_denied"
    );
    let pending_run = super::super::common::ops::get_run(engine, pending)?;
    assert_eq!(
        super::super::common::helpers::at(&pending_run, "/phase"),
        "awaiting_approval"
    );
    assert_eq!(
        super::super::common::helpers::at(&pending_run, "/untrusted/state"),
        "awaiting_approval"
    );
    Ok(())
}

pub(super) fn verify_restart_and_exact_retry(
    profile: &kiln_web_service::profile::ServiceProfile,
    automation: kiln_web_service::automation::AutomationProfile,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    second: &str,
    next: &str,
) -> crate::support::TestResult {
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    let replayed = super::super::common::ops::get_run(&mut engine, second)?;
    assert_eq!(
        super::super::common::helpers::at(&replayed, "/untrusted/approved_by_id"),
        "local:operator"
    );
    // Retries stay untrusted at the exact approved commit: no latest-source
    // retry, and an exact retry never supersedes a newer commit's gate.
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    crate::support::env::poll(&mut engine)?;
    let rerun_path = format!("/api/runs/{second}/rerun");
    let latest_retry = crate::support::client::call(
        &mut engine,
        "POST",
        &rerun_path,
        serde_json::json!({"request_id": "r1", "mode": "latest"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&latest_retry)?, "/code"),
        "untrusted_retry_requires_exact_source"
    );
    let third = super::super::common::helpers::advance(profile, "third")?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let pending_resp = super::super::common::ops::trigger_fork_pr(
        &mut engine,
        "00000000-0000-4000-8000-0000000000a3",
        &third,
    )?;
    let pending = super::super::common::helpers::run_id(&pending_resp)?;
    verify_exact_retry_and_pending_gate(&mut engine, backend, &rerun_path, next, &pending)
}

// r[verify kiln.untrusted.execution]
#[test]
fn approval_needs_an_untrusted_capable_project_runner() -> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    automation
        .triggers
        .first_mut()
        .ok_or_else(|| "trigger missing".to_owned())?
        .repository
        .untrusted_pull_requests = kiln_ci_core::untrusted::UntrustedPullRequests::Approve;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let triggered = super::super::common::ops::trigger_fork_pr(
        &mut engine,
        "00000000-0000-4000-8000-0000000000b1",
        &revision,
    )?;
    let run = super::super::common::helpers::run_id(&triggered)?;
    let refused = super::super::common::helpers::approve(
        &mut engine,
        super::super::common::helpers::Approval {
            run: &run,
            commit: &revision,
            id: "local:operator",
            role: kiln_web_service::engine::Role::Operator,
            key: "b1",
        },
    )?;
    assert_eq!(refused.status, 409);
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&refused)?, "/code"),
        "untrusted_runner_unavailable"
    );
    let blocked = super::super::common::ops::get_run(&mut engine, &run)?;
    assert_eq!(
        super::super::common::helpers::at(&blocked, "/phase"),
        "awaiting_approval"
    );
    assert_eq!(backend.lock().dispatches, 0);
    Ok(())
}
