use super::*;

#[test]
fn new_rev_triggers_single_multi_arch_speculative_plan_and_dedups_second_tick() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    let tick1_input = RolloutTickInput {
        target_rev: Some("rev-wave31-aaa".to_owned()),
        ..RolloutTickInput::default()
    };
    let report1 = fleet
        .dispatcher
        .autonomous_rollout_reconcile(&tick1_input, now_ms)?;
    assert!(!report1.speculative_skipped_duplicate);
    assert_eq!(report1.target_rev.as_deref(), Some("rev-wave31-aaa"));
    let plan1 = report1
        .speculative_plan
        .as_ref()
        .ok_or("expected speculative plan on first rev")?;
    assert_eq!(plan1.commit_sha, "rev-wave31-aaa");
    assert!(plan1.skipped.is_empty());
    assert_eq!(plan1.jobs.len(), 4);
    assert!(
        plan1
            .jobs
            .iter()
            .any(|job| job.target_arch
                == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux),
        "expected x86_64-linux speculative build job"
    );
    assert!(
        plan1.jobs.iter().any(|job| job.target_arch
            == kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
            && job.assigned_builder == "britton-mac-pro"),
        "expected aarch64-linux speculative build job on britton-mac-pro"
    );
    assert_eq!(
        fleet.dispatcher.last_speculative_rev(),
        Some("rev-wave31-aaa")
    );
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .speculative_dedup_skips_total,
        0
    );

    // Second tick on the SAME revision must be a clean no-op!
    let report2 = fleet
        .dispatcher
        .autonomous_rollout_reconcile(&tick1_input, now_ms + 5_000)?;
    assert!(report2.speculative_skipped_duplicate);
    assert!(report2.speculative_plan.is_none());
    assert!(report2.speculative_live_fleet.is_none());
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .speculative_dedup_skips_total,
        1
    );

    // Advancing to a NEW revision triggers a fresh speculative plan.
    let tick3_input = RolloutTickInput {
        target_rev: Some("rev-wave31-bbb".to_owned()),
        ..RolloutTickInput::default()
    };
    let report3 = fleet
        .dispatcher
        .autonomous_rollout_reconcile(&tick3_input, now_ms + 10_000)?;
    assert!(!report3.speculative_skipped_duplicate);
    assert_eq!(
        report3
            .speculative_plan
            .as_ref()
            .map(|p| p.commit_sha.as_str()),
        Some("rev-wave31-bbb")
    );
    assert_eq!(
        fleet.dispatcher.last_speculative_rev(),
        Some("rev-wave31-bbb")
    );
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);
    Ok(())
}

#[test]
fn default_dispatcher_tick_is_noop_and_config_gated_tick_consumes_queued_rollout() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    // Default Dispatcher has autonomous rollout disabled: tick is a clean no-op.
    assert!(!fleet.dispatcher.rollout_state().enabled);
    fleet.dispatcher.queue_rollout_tick_input(RolloutTickInput {
        target_rev: Some("rev-queued-tick".to_owned()),
        ..RolloutTickInput::default()
    });
    let _ = fleet.dispatcher.tick(now_ms)?;
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
    assert!(fleet.dispatcher.last_speculative_rev().is_none());

    // Enabling autonomous rollout causes tick() to execute the queued rollout input cleanly.
    fleet.dispatcher.set_autonomous_rollout_enabled(true);
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet.dispatcher.last_speculative_rev(),
        Some("rev-queued-tick")
    );

    // Re-queueing the same revision in a subsequent tick deduplicates cleanly.
    fleet.dispatcher.queue_rollout_tick_input(RolloutTickInput {
        target_rev: Some("rev-queued-tick".to_owned()),
        ..RolloutTickInput::default()
    });
    let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .speculative_dedup_skips_total,
        1
    );
    Ok(())
}

#[test]
fn watched_checkout_symbolic_ref_advance_plans_once_per_commit_and_dedups_ticks() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    let repo_dir = tempfile::tempdir()?;
    let git_dir = repo_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    let commit1 = "1111111111111111111111111111111111111111";
    let commit2 = "2222222222222222222222222222222222222222";
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

    fleet
        .dispatcher
        .set_watched_checkout(Some(repo_dir.path().to_path_buf()));
    assert_eq!(fleet.dispatcher.watched_checkout(), Some(repo_dir.path()));

    // Disabled autonomous rollout remains a clean no-op even when watched_checkout is set.
    let _ = fleet.dispatcher.tick(now_ms)?;
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
    assert!(fleet.dispatcher.last_speculative_rev().is_none());

    // Tick 1 (enabled): detects commit1 via symbolic ref and plans speculative builds.
    fleet.dispatcher.set_autonomous_rollout_enabled(true);
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .speculative_dedup_skips_total,
        0
    );

    // Tick 2 on same commit1: clean no-op dedup skip.
    let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .speculative_dedup_skips_total,
        1
    );

    // Advance refs/heads/main to commit2 -> Tick 3 produces a fresh multi-arch plan!
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
    let report3 = fleet
        .dispatcher
        .observe_and_tick_checkout(repo_dir.path(), now_ms + 3_000)?;
    assert!(!report3.speculative_skipped_duplicate);
    assert_eq!(report3.target_rev.as_deref(), Some(commit2));
    let plan = report3
        .speculative_plan
        .as_ref()
        .ok_or("expected speculative plan for commit2")?;
    assert_eq!(plan.commit_sha, commit2);
    assert!(
        plan.jobs
            .iter()
            .any(|job| job.target_arch
                == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux)
    );
    assert!(plan.jobs.iter().any(|job| job.target_arch
        == kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
        && job.assigned_builder == "britton-mac-pro"));
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);
    assert_eq!(fleet.dispatcher.rollout_state().vcs_watch_errors_total, 0);
    Ok(())
}

#[test]
fn watched_checkout_supports_worktree_gitdir_pointer_and_detached_head() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    let root = tempfile::tempdir()?;
    let common_git = root.path().join("canonical/.git");
    let wt_git = common_git.join("worktrees/wave32-wt");
    let checkout = root.path().join("wt-checkout");
    std::fs::create_dir_all(common_git.join("refs/heads/wave32"))?;
    std::fs::create_dir_all(&wt_git)?;
    std::fs::create_dir_all(&checkout)?;

    let wt_commit1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let detached_commit2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    std::fs::write(
        checkout.join(".git"),
        format!("gitdir: {}\n", wt_git.display()),
    )?;
    std::fs::write(wt_git.join("commondir"), "../..\n")?;
    std::fs::write(wt_git.join("HEAD"), "ref: refs/heads/wave32/feature\n")?;
    std::fs::write(
        common_git.join("refs/heads/wave32/feature"),
        format!("{wt_commit1}\n"),
    )?;

    fleet.dispatcher.set_autonomous_rollout_enabled(true);
    fleet
        .dispatcher
        .set_watched_checkout(Some(checkout.clone()));

    let _ = fleet.dispatcher.tick(now_ms)?;
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(wt_commit1));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);

    // Switch worktree HEAD to detached commit SHA -> new plan triggers once.
    std::fs::write(wt_git.join("HEAD"), format!("{detached_commit2}\n"))?;
    let report_detached = fleet
        .dispatcher
        .observe_and_tick_checkout(&checkout, now_ms + 1_000)?;
    assert!(!report_detached.speculative_skipped_duplicate);
    assert_eq!(
        report_detached
            .speculative_plan
            .as_ref()
            .map(|plan| plan.commit_sha.as_str()),
        Some(detached_commit2)
    );
    assert_eq!(
        fleet.dispatcher.last_speculative_rev(),
        Some(detached_commit2)
    );
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);

    // Duplicate tick on detached HEAD skips cleanly.
    let report_dup = fleet
        .dispatcher
        .observe_and_tick_checkout(&checkout, now_ms + 2_000)?;
    assert!(report_dup.speculative_skipped_duplicate);
    assert!(report_dup.speculative_plan.is_none());
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .speculative_dedup_skips_total,
        1
    );
    Ok(())
}

#[test]
fn watched_checkout_fails_closed_on_traversal_ref_and_oversized_head() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    let repo_dir = tempfile::tempdir()?;
    let git_dir = repo_dir.path().join(".git");
    std::fs::create_dir_all(&git_dir)?;

    // 1. Path traversal in HEAD (`ref: ../../etc/passwd`) fails closed without panicking or dispatching.
    std::fs::write(git_dir.join("HEAD"), "ref: ../../etc/passwd\n")?;
    let traversal_res = fleet
        .dispatcher
        .observe_and_tick_checkout(repo_dir.path(), now_ms);
    assert!(
        traversal_res.is_err(),
        "traversal symbolic ref must fail closed"
    );
    assert!(fleet.dispatcher.last_speculative_rev().is_none());
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
    assert_eq!(fleet.dispatcher.rollout_state().vcs_watch_errors_total, 1);

    // 2. Oversized HEAD file also fails closed cleanly inside Dispatcher::tick().
    let oversized =
        "f".repeat(crate::orchestrate::runner::cycle::vcs_watch::MAX_VCS_CONTROL_FILE_BYTES + 64);
    std::fs::write(git_dir.join("HEAD"), oversized)?;
    fleet.dispatcher.set_autonomous_rollout_enabled(true);
    fleet
        .dispatcher
        .set_watched_checkout(Some(repo_dir.path().to_path_buf()));
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    assert!(fleet.dispatcher.last_speculative_rev().is_none());
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 0);
    assert_eq!(fleet.dispatcher.rollout_state().vcs_watch_errors_total, 2);
    Ok(())
}

#[test]
fn config_reload_dynamically_enables_updates_and_disables_vcs_watched_dispatcher_tick() -> TestResult
{
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    // 1. Defaults are false / None with zero surprise side effects on tick().
    let initial = fleet.service.live_policy_snapshot();
    assert!(!initial.autonomous_rollout_enabled);
    assert_eq!(initial.autonomous_rollout_checkout, None);
    assert!(!fleet.dispatcher.rollout_state().enabled);
    assert_eq!(fleet.dispatcher.watched_checkout(), None);

    let repo_dir = tempfile::tempdir()?;
    let git_dir = repo_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    let commit1 = "cccccccccccccccccccccccccccccccccccccccc";
    let commit2 = "dddddddddddddddddddddddddddddddddddddddd";
    let commit3 = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

    // 2. Invalid checkout paths on POST /v1/config/reload fail closed with HTTP 400.
    let principal = super::super::coordinator_principal(&fleet.service.config.machine);
    for bad_checkout in ["relative/path", "/tmp/../etc", "/tmp/bad\0path", ""] {
        let req = crate::http::Request::new(
            "POST".to_owned(),
            "/v1/config/reload".to_owned(),
            None,
            serde_json::to_vec(&serde_json::json!({
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": bad_checkout
            }))?,
        );
        let resp = fleet
            .service
            .route_with_principal(&principal, &req, now_ms + 100);
        assert_eq!(
            resp.status, 400,
            "expected HTTP 400 for invalid checkout {bad_checkout:?}, got {}: {}",
            resp.status, resp.body
        );
        assert_eq!(fleet.service.live_policy_snapshot().generation, 0);
    }

    // 3. Valid POST /v1/config/reload enables VCS-watched rollout; next tick detects commit1!
    let reload_on = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": repo_dir.path().to_string_lossy()
        }),
        now_ms + 500,
    )?;
    assert_eq!(
        reload_on.pointer("/policy/autonomous_rollout_enabled"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        reload_on.pointer("/policy/autonomous_rollout_checkout"),
        Some(&serde_json::json!(repo_dir.path().to_string_lossy()))
    );
    let snap1 = fleet.service.live_policy_snapshot();
    assert_eq!(snap1.generation, 1);
    assert!(snap1.autonomous_rollout_enabled);
    assert_eq!(
        snap1.autonomous_rollout_checkout.as_deref(),
        Some(repo_dir.path().to_string_lossy().as_ref())
    );

    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    assert!(fleet.dispatcher.rollout_state().enabled);
    assert_eq!(fleet.dispatcher.watched_checkout(), Some(repo_dir.path()));
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);

    // Duplicate tick on commit1 deduplicates cleanly.
    let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .speculative_dedup_skips_total,
        1
    );

    // 4. Reload disables rollout dynamically -> advancing HEAD to commit2 does NOT plan.
    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({ "autonomous_rollout_enabled": false }),
        now_ms + 2_500,
    )?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
    let _ = fleet.dispatcher.tick(now_ms + 3_000)?;
    assert!(!fleet.dispatcher.rollout_state().enabled);
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);

    // 5. Re-enabling preserves checkout and picks up commit2 on the very next tick.
    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({ "autonomous_rollout_enabled": true }),
        now_ms + 3_500,
    )?;
    let _ = fleet.dispatcher.tick(now_ms + 4_000)?;
    assert!(fleet.dispatcher.rollout_state().enabled);
    assert_eq!(fleet.dispatcher.watched_checkout(), Some(repo_dir.path()));
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);

    // 6. Clearing checkout to null keeps enabled=true for queued intents only.
    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({ "autonomous_rollout_checkout": null }),
        now_ms + 4_500,
    )?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit3}\n"))?;
    let _ = fleet.dispatcher.tick(now_ms + 5_000)?;
    assert!(fleet.dispatcher.rollout_state().enabled);
    assert_eq!(fleet.dispatcher.watched_checkout(), None);
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 2);

    fleet.dispatcher.queue_rollout_tick_input(RolloutTickInput {
        target_rev: Some(commit3.to_owned()),
        ..RolloutTickInput::default()
    });
    let _ = fleet.dispatcher.tick(now_ms + 6_000)?;
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit3));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 3);
    Ok(())
}
