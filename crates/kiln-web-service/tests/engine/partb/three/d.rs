fn assert_rejected_approval(
    engine: &mut kiln_web_service::engine::Engine,
    request: super::super::common::helpers::Approval<'_>,
    expected_status: Option<u16>,
    expected_code: &str,
) -> crate::support::TestResult {
    let response = super::super::common::helpers::approve(engine, request)?;
    if let Some(status) = expected_status {
        assert_eq!(response.status, status);
    }
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&response)?, "/code"),
        expected_code
    );
    Ok(())
}

fn assert_unauthorized_and_stale_approvals(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    first: &str,
    revision: &str,
) -> crate::support::TestResult {
    // Viewers, automation principals and stale commits never release it.
    assert_rejected_approval(
        engine,
        super::super::common::helpers::Approval {
            run: first,
            commit: revision,
            id: "viewer:x",
            role: kiln_web_service::engine::Role::Viewer,
            key: "a1",
        },
        Some(403),
        "viewer_read_only",
    )?;
    assert_rejected_approval(
        engine,
        super::super::common::helpers::Approval {
            run: first,
            commit: revision,
            id: "automation:trigger:github",
            role: kiln_web_service::engine::Role::Operator,
            key: "a2",
        },
        Some(403),
        "untrusted_approval_unauthorized",
    )?;
    let stale_commit = "b".repeat(40);
    assert_rejected_approval(
        engine,
        super::super::common::helpers::Approval {
            run: first,
            commit: &stale_commit,
            id: "local:operator",
            role: kiln_web_service::engine::Role::Operator,
            key: "a3",
        },
        None,
        "untrusted_approval_stale_commit",
    )?;
    assert_eq!(backend.lock().dispatches, 0);
    let still = super::super::common::ops::get_run(engine, first)?;
    assert_eq!(
        super::super::common::helpers::at(&still, "/phase"),
        "awaiting_approval"
    );
    assert_eq!(
        super::super::common::helpers::at(&still, "/untrusted/state"),
        "awaiting_approval"
    );
    Ok(())
}

fn open_untrusted_pr_engine(
    root: &std::path::Path,
    profile: &mut kiln_web_service::profile::ServiceProfile,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult<(
    kiln_web_service::engine::Engine,
    kiln_web_service::automation::AutomationProfile,
)> {
    profile
        .projects
        .first_mut()
        .ok_or_else(|| "project missing".to_owned())?
        .untrusted_capable = true;
    let mut automation = super::super::common::helpers::policy(root)?;
    automation
        .triggers
        .first_mut()
        .ok_or_else(|| "trigger missing".to_owned())?
        .repository
        .untrusted_pull_requests = kiln_ci_core::untrusted::UntrustedPullRequests::Approve;
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    Ok((engine, automation))
}

// r[verify kiln.untrusted.blocked]
// r[verify kiln.untrusted.blocked.scenario.new_commit]
// r[verify kiln.untrusted.approval]
// r[verify kiln.untrusted.approval.scenario.unauthorized]
// r[verify kiln.untrusted.execution]
// r[verify kiln.untrusted.execution.scenario.retry]
#[test]
fn fork_pull_request_waits_for_operator_approval_of_its_exact_commit() -> crate::support::TestResult
{
    let (root, mut profile, revision) = crate::support::env::fixture()?;
    let backend = super::super::common::ops::new_backend();
    let (mut engine, automation) = open_untrusted_pr_engine(root.path(), &mut profile, &backend)?;
    let response = super::super::common::ops::trigger_fork_pr(
        &mut engine,
        "00000000-0000-4000-8000-0000000000a1",
        &revision,
    )?;
    assert_eq!(response.status, 202);
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&response)?, "/status"),
        "awaiting_approval"
    );
    let first = super::super::common::helpers::run_id(&response)?;
    let run = super::super::common::ops::get_run(&mut engine, &first)?;
    assert_eq!(
        super::super::common::helpers::at(&run, "/phase"),
        "awaiting_approval"
    );
    assert_eq!(
        super::super::common::helpers::at(&run, "/untrusted/state"),
        "awaiting_approval"
    );
    assert_eq!(
        super::super::common::helpers::at(&run, "/untrusted/reason"),
        "fork"
    );
    assert_eq!(backend.lock().dispatches, 0);
    assert_unauthorized_and_stale_approvals(&mut engine, &backend, &first, &revision)?;
    let next = super::super::common::helpers::advance(&profile, "next")?;
    let second =
        super::e::supersede_and_approve_second(&mut engine, &backend, &first, &revision, &next)?;
    // Untrusted runs never touch cache, and state replays across restart.
    let cache = crate::support::client::call(
        &mut engine,
        "POST",
        &format!("/api/runs/{second}/cache/restore"),
        serde_json::json!({}),
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(
        super::super::common::helpers::at(&crate::support::client::value(&cache)?, "/code"),
        "untrusted_run_cache_denied"
    );
    drop(engine);
    super::e::verify_restart_and_exact_retry(&profile, automation, &backend, &second, &next)
}
