use super::*;

#[test]
fn speculative_work_bridge_emits_deterministic_multi_arch_tickets_and_dedups_repeat_ticks()
-> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    // Default mode must be DryRunPlanOnly.
    assert_eq!(
        fleet.dispatcher.speculative_admission_mode(),
        SpeculativeAdmissionMode::DryRunPlanOnly
    );

    let rev = "rev-wave35-multi-arch-001";
    let input = RolloutTickInput {
        target_rev: Some(rev.to_owned()),
        ..RolloutTickInput::default()
    };

    // Tick 1: emits distinct deterministic tickets for x86_64-linux and aarch64-linux.
    let report1 = fleet
        .dispatcher
        .autonomous_rollout_reconcile(&input, now_ms)?;
    assert!(!report1.speculative_skipped_duplicate);
    assert_eq!(report1.speculative_work_tickets.len(), 2);

    let x86_ticket = report1
        .speculative_work_tickets
        .first()
        .ok_or("expected x86_64-linux ticket")?;
    let arm_ticket = report1
        .speculative_work_tickets
        .get(1)
        .ok_or("expected aarch64-linux ticket")?;

    assert_eq!(
        x86_ticket.ticket_key,
        format!("onixcomputer/onix-core:{rev}:x86_64-linux")
    );
    assert_eq!(x86_ticket.commit_sha.as_str(), rev);
    assert_eq!(
        x86_ticket.arch,
        kiln_fleet_core::speculative_build::TargetArch::X86_64Linux
    );
    assert!(!x86_ticket.assigned_builder.is_empty());
    assert!(x86_ticket.target_attr.starts_with(".#nixosConfigurations."));
    assert!(!x86_ticket.iroh_peers.is_empty());
    assert!(x86_ticket.dry_run);
    assert!(!x86_ticket.admitted);
    assert!(!x86_ticket.dedup_skipped);
    assert!(x86_ticket.work_id.is_none());
    assert!(x86_ticket.admission_error.is_none());

    assert_eq!(
        arm_ticket.ticket_key,
        format!("onixcomputer/onix-core:{rev}:aarch64-linux")
    );
    assert_eq!(arm_ticket.commit_sha.as_str(), rev);
    assert_eq!(
        arm_ticket.arch,
        kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
    );
    assert_eq!(arm_ticket.assigned_builder, "britton-mac-pro");
    assert_eq!(
        arm_ticket.target_attr,
        ".#nixosConfigurations.britton-mac-pro.config.system.build.toplevel"
    );
    assert_eq!(
        arm_ticket.iroh_peers,
        vec!["3333333333333333333333333333333333333333333333333333333333333333".to_owned()]
    );
    assert!(arm_ticket.dry_run);
    assert!(!arm_ticket.admitted);
    assert!(!arm_ticket.dedup_skipped);

    // JSON serialization round-trip preserves SpeculativeWorkTicket losslessly.
    let encoded = serde_json::to_string(arm_ticket)?;
    let decoded: SpeculativeWorkTicket = serde_json::from_str(&encoded)?;
    assert_eq!(&decoded, arm_ticket);

    let state1 = fleet.dispatcher.rollout_state();
    assert_eq!(state1.recent_work_tickets().len(), 2);
    assert_eq!(state1.dedup_ring_len(), 2);
    assert_eq!(state1.work_tickets_admitted_total, 0);
    assert_eq!(state1.work_tickets_dedup_skipped_total, 0);

    // DryRunPlanOnly must NEVER mutate Service work queue.
    let work_after_dry = route_operator_get(&fleet.service, "/v1/work", now_ms + 100)?;
    assert_eq!(
        work_after_dry.get("work_total"),
        Some(&serde_json::json!(0))
    );

    // Tick 2 on the SAME commit deduplicates cleanly (`dedup_skipped` increments, 0 admissions).
    let report2 = fleet
        .dispatcher
        .autonomous_rollout_reconcile(&input, now_ms + 5_000)?;
    assert!(report2.speculative_skipped_duplicate);
    assert_eq!(report2.speculative_work_tickets.len(), 2);
    for ticket in &report2.speculative_work_tickets {
        assert!(ticket.dry_run);
        assert!(!ticket.admitted);
        assert!(ticket.dedup_skipped);
    }
    let state2 = fleet.dispatcher.rollout_state();
    assert_eq!(state2.work_tickets_admitted_total, 0);
    assert_eq!(state2.work_tickets_dedup_skipped_total, 2);
    assert_eq!(state2.recent_work_tickets().len(), 2);
    Ok(())
}

#[test]
fn watched_checkout_advance_generates_fresh_tickets_while_preserving_commit1_in_dedup_ring()
-> TestResult {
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

    fleet.dispatcher.set_autonomous_rollout_enabled(true);
    fleet
        .dispatcher
        .set_watched_checkout(Some(repo_dir.path().to_path_buf()));

    // Tick 1: observes commit1 -> records 2 tickets in dedup ring and history.
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    let c1_x86 = SpeculativeWorkAdmissionBridge::ticket_key(
        "onixcomputer/onix-core",
        commit1,
        kiln_fleet_core::speculative_build::TargetArch::X86_64Linux,
    );
    let c1_arm = SpeculativeWorkAdmissionBridge::ticket_key(
        "onixcomputer/onix-core",
        commit1,
        kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
    );
    assert!(
        fleet
            .dispatcher
            .rollout_state()
            .has_dedup_ticket_key(&c1_x86)
    );
    assert!(
        fleet
            .dispatcher
            .rollout_state()
            .has_dedup_ticket_key(&c1_arm)
    );
    assert_eq!(
        fleet.dispatcher.rollout_state().recent_work_tickets().len(),
        2
    );

    // Tick 2 on same commit1: dedup_skipped increments by 2.
    let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .work_tickets_dedup_skipped_total,
        2
    );

    // Advance checkout to commit2 -> generates fresh tickets while preserving commit1 in ring!
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
    let report2 = fleet
        .dispatcher
        .observe_and_tick_checkout(repo_dir.path(), now_ms + 3_000)?;
    assert_eq!(report2.speculative_work_tickets.len(), 2);
    assert!(
        report2
            .speculative_work_tickets
            .iter()
            .all(|ticket| ticket.commit_sha.as_str() == commit2 && !ticket.dedup_skipped)
    );
    let c2_x86 = SpeculativeWorkAdmissionBridge::ticket_key(
        "onixcomputer/onix-core",
        commit2,
        kiln_fleet_core::speculative_build::TargetArch::X86_64Linux,
    );
    let c2_arm = SpeculativeWorkAdmissionBridge::ticket_key(
        "onixcomputer/onix-core",
        commit2,
        kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
    );
    let state_after_c2 = fleet.dispatcher.rollout_state();
    assert_eq!(state_after_c2.dedup_ring_len(), 4);
    assert_eq!(state_after_c2.recent_work_tickets().len(), 4);
    assert!(state_after_c2.has_dedup_ticket_key(&c1_x86));
    assert!(state_after_c2.has_dedup_ticket_key(&c1_arm));
    assert!(state_after_c2.has_dedup_ticket_key(&c2_x86));
    assert!(state_after_c2.has_dedup_ticket_key(&c2_arm));

    // Re-observing commit1 after commit2 MUST still deduplicate via the bounded ring!
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;
    let report_reobserved = fleet
        .dispatcher
        .observe_and_tick_checkout(repo_dir.path(), now_ms + 4_000)?;
    assert!(!report_reobserved.speculative_skipped_duplicate);
    assert_eq!(report_reobserved.speculative_work_tickets.len(), 2);
    for ticket in &report_reobserved.speculative_work_tickets {
        assert_eq!(ticket.commit_sha.as_str(), commit1);
        assert!(ticket.dedup_skipped);
        assert!(!ticket.admitted);
    }
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .work_tickets_dedup_skipped_total,
        4
    );
    assert_eq!(
        fleet.dispatcher.rollout_state().recent_work_tickets().len(),
        4
    );

    // Verify bounded dedup ring & history strictly enforce MAX_ADMITTED_SPECULATIVE_TICKETS.
    for idx in 0..(MAX_ADMITTED_SPECULATIVE_TICKETS / 2 + 10) {
        let rev = format!("rev-bound-{idx:04}");
        let _ = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                target_rev: Some(rev),
                ..RolloutTickInput::default()
            },
            now_ms + 10_000 + idx as u64,
        )?;
    }
    let bounded_state = fleet.dispatcher.rollout_state();
    assert_eq!(
        bounded_state.dedup_ring_len(),
        MAX_ADMITTED_SPECULATIVE_TICKETS
    );
    assert_eq!(
        bounded_state.recent_work_tickets().len(),
        MAX_ADMITTED_SPECULATIVE_TICKETS
    );
    assert!(
        !bounded_state.has_dedup_ticket_key(&c1_x86),
        "oldest keys must evict FIFO once ring reaches MAX_ADMITTED_SPECULATIVE_TICKETS"
    );
    Ok(())
}

#[test]
fn paused_fenced_and_offline_builders_never_receive_speculative_work_tickets() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    // Report aspen1, aspen2, britton-desktop, britton-mac-pro healthy first.
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    // Pause aspen1 and fence britton-desktop via active Kiln claim.
    let _ = route_operator_post(
        &fleet.service,
        "/v1/machines/aspen1/pause",
        &serde_json::json!({ "reason": "maintenance window" }),
        now_ms,
    )?;
    let _ = route_operator_post(
        &fleet.service,
        "/v1/claims",
        &serde_json::json!({
            "scope": "britton-desktop system",
            "purpose": "manual deploy hold",
            "tool": "onix-deploy",
            "session": "deploy-fence-wave35",
            "lease_minutes": 15
        }),
        now_ms,
    )?;

    let report1 = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some("rev-wave35-partial-degraded".to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 1_000,
    )?;
    assert_eq!(report1.speculative_work_tickets.len(), 2);
    let x86_ticket = report1
        .speculative_work_tickets
        .iter()
        .find(|t| t.arch == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux)
        .ok_or("expected x86_64-linux ticket on healthy aspen2")?;
    assert_eq!(x86_ticket.assigned_builder, "aspen2");
    assert_eq!(
        x86_ticket.iroh_peers,
        vec!["2222222222222222222222222222222222222222222222222222222222222222".to_owned()]
    );
    for ticket in &report1.speculative_work_tickets {
        assert_ne!(ticket.assigned_builder, "aspen1");
        assert_ne!(ticket.assigned_builder, "britton-desktop");
    }

    // Now pause aspen2 as well -> ZERO healthy unpaused unfenced x86_64 builders remain!
    let _ = route_operator_post(
        &fleet.service,
        "/v1/machines/aspen2/pause",
        &serde_json::json!({ "reason": "canary hold" }),
        now_ms + 2_000,
    )?;
    let report2 = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some("rev-wave35-no-x86-builders".to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 3_000,
    )?;
    // Only aarch64-linux (britton-mac-pro) may receive a ticket!
    assert_eq!(report2.speculative_work_tickets.len(), 1);
    let only_ticket = report2
        .speculative_work_tickets
        .first()
        .ok_or("expected aarch64-linux ticket")?;
    assert_eq!(
        only_ticket.arch,
        kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux
    );
    assert_eq!(only_ticket.assigned_builder, "britton-mac-pro");

    // Fresh fleet where x86_64 hosts are offline (never reported healthy) and only
    // britton-mac-pro is online: offline builders never receive work tickets.
    let mut offline_fleet = spawn_multi_arch_dispatcher()?;
    report_healthy_host(
        &offline_fleet.service,
        "britton-mac-pro",
        "base-rev",
        18,
        now_ms,
    )?;
    let offline_report = offline_fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some("rev-wave35-offline-x86".to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 4_000,
    )?;
    assert_eq!(offline_report.speculative_work_tickets.len(), 1);
    assert_eq!(
        offline_report
            .speculative_work_tickets
            .first()
            .map(|t| (t.arch, t.assigned_builder.as_str())),
        Some((
            kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
            "britton-mac-pro"
        ))
    );
    Ok(())
}

#[test]
fn dry_run_default_never_mutates_service_work_queue_while_admit_mode_is_idempotent_and_fail_closed()
-> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    // 1. DryRunPlanOnly default: generates tickets with ZERO mutations to Service work queue.
    let dry_report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some("rev-wave35-dry-only".to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 1_000,
    )?;
    assert_eq!(dry_report.speculative_work_tickets.len(), 2);
    assert!(
        dry_report
            .speculative_work_tickets
            .iter()
            .all(|t| t.dry_run && !t.admitted && !t.dedup_skipped)
    );
    let work_after_dry = route_operator_get(&fleet.service, "/v1/work", now_ms + 1_100)?;
    assert_eq!(
        work_after_dry.get("work_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        fleet.dispatcher.rollout_state().work_tickets_admitted_total,
        0
    );

    // 2. Explicit opt-in AdmitToFleetWork cleanly admits non-duplicate work items into Service!
    fleet
        .dispatcher
        .set_speculative_admission_mode(SpeculativeAdmissionMode::AdmitToFleetWork);
    assert_eq!(
        fleet.dispatcher.speculative_admission_mode(),
        SpeculativeAdmissionMode::AdmitToFleetWork
    );

    let rev_admit = "rev-wave35-admit-001";
    let admit_report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some(rev_admit.to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 2_000,
    )?;
    assert_eq!(admit_report.speculative_work_tickets.len(), 2);
    for ticket in &admit_report.speculative_work_tickets {
        assert!(!ticket.dry_run);
        assert!(ticket.admitted);
        assert!(!ticket.dedup_skipped);
        assert!(ticket.work_id.is_some());
        assert!(ticket.admission_error.is_none());
    }
    assert_eq!(
        fleet.dispatcher.rollout_state().work_tickets_admitted_total,
        2
    );

    let work_after_admit = route_operator_get(&fleet.service, "/v1/work", now_ms + 2_100)?;
    assert_eq!(
        work_after_admit.get("work_total"),
        Some(&serde_json::json!(2))
    );

    // 3. Immediate repeat on rev_admit deduplicates cleanly with ZERO new work items.
    let repeat_report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some(rev_admit.to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 3_000,
    )?;
    assert_eq!(repeat_report.speculative_work_tickets.len(), 2);
    assert!(
        repeat_report
            .speculative_work_tickets
            .iter()
            .all(|t| !t.dry_run && !t.admitted && t.dedup_skipped)
    );
    assert_eq!(
        fleet.dispatcher.rollout_state().work_tickets_admitted_total,
        2
    );
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .work_tickets_dedup_skipped_total,
        2
    );
    let work_after_repeat = route_operator_get(&fleet.service, "/v1/work", now_ms + 3_100)?;
    assert_eq!(
        work_after_repeat.get("work_total"),
        Some(&serde_json::json!(2))
    );

    // 4. Fresh Dispatcher sharing the same Service (simulating restart with empty in-memory ring)
    //    converges idempotently via Service's durable SQLite duplicate detection!
    let mut restarted_dispatcher = Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    restarted_dispatcher.set_pressure_sampling_enabled(false);
    restarted_dispatcher.set_speculative_admission_mode(SpeculativeAdmissionMode::AdmitToFleetWork);
    let restart_report = restarted_dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some(rev_admit.to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 4_000,
    )?;
    assert_eq!(restart_report.speculative_work_tickets.len(), 2);
    assert!(
        restart_report
            .speculative_work_tickets
            .iter()
            .all(|t| !t.dry_run && !t.admitted && t.dedup_skipped && t.work_id.is_some())
    );
    assert_eq!(
        restarted_dispatcher
            .rollout_state()
            .work_tickets_admitted_total,
        0
    );
    assert_eq!(
        restarted_dispatcher
            .rollout_state()
            .work_tickets_dedup_skipped_total,
        2
    );
    let work_after_restart = route_operator_get(&fleet.service, "/v1/work", now_ms + 4_100)?;
    assert_eq!(
        work_after_restart.get("work_total"),
        Some(&serde_json::json!(2))
    );

    // 5. Unenrolled repository fails closed without panicking or losing prior dedup ring safety!
    let err_report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            repo: Some("unenrolled/external-repo".to_owned()),
            target_rev: Some("rev-wave35-unenrolled".to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 5_000,
    )?;
    assert_eq!(err_report.speculative_work_tickets.len(), 2);
    for ticket in &err_report.speculative_work_tickets {
        assert!(!ticket.dry_run);
        assert!(!ticket.admitted);
        assert!(!ticket.dedup_skipped);
        assert!(
            ticket.admission_error.is_some(),
            "expected fail-closed admission_error for unenrolled repo"
        );
    }
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .work_tickets_admission_errors_total,
        2
    );
    // Prior rev_admit keys MUST remain protected in the dedup ring!
    let recheck_admit = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some(rev_admit.to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 6_000,
    )?;
    assert_eq!(recheck_admit.speculative_work_tickets.len(), 2);
    assert!(
        recheck_admit
            .speculative_work_tickets
            .iter()
            .all(|t| !t.admitted && t.dedup_skipped)
    );
    let work_final = route_operator_get(&fleet.service, "/v1/work", now_ms + 6_100)?;
    assert_eq!(work_final.get("work_total"), Some(&serde_json::json!(2)));
    Ok(())
}

#[test]
fn config_reload_dynamically_switches_speculative_admission_mode_without_restart() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    let repo_dir = tempfile::tempdir()?;
    let git_dir = repo_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    let commit1 = "1010101010101010101010101010101010101010";
    let commit2 = "2020202020202020202020202020202020202020";
    let commit3 = "3030303030303030303030303030303030303030";
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

    // 1. Default admission mode is DryRunPlanOnly.
    assert_eq!(
        fleet
            .service
            .live_policy_snapshot()
            .speculative_admission_mode,
        SpeculativeAdmissionMode::DryRunPlanOnly
    );
    assert_eq!(
        fleet.dispatcher.speculative_admission_mode(),
        SpeculativeAdmissionMode::DryRunPlanOnly
    );

    // 2. Enable rollout without changing speculative_admission_mode -> plans dry-run only.
    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": repo_dir.path().to_string_lossy()
        }),
        now_ms + 500,
    )?;
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    assert_eq!(
        fleet.dispatcher.speculative_admission_mode(),
        SpeculativeAdmissionMode::DryRunPlanOnly
    );
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit1));
    assert_eq!(fleet.dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(
        fleet.dispatcher.rollout_state().work_tickets_admitted_total,
        0
    );
    let work_after_dry = route_operator_get(&fleet.service, "/v1/work", now_ms + 1_100)?;
    assert_eq!(
        work_after_dry.get("work_total"),
        Some(&serde_json::json!(0))
    );

    // 3. Hot-reload speculative_admission_mode to admit_to_fleet_work without restart.
    let reload_admit = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "speculative_admission_mode": "admit_to_fleet_work"
        }),
        now_ms + 1_500,
    )?;
    assert_eq!(
        reload_admit.pointer("/policy/speculative_admission_mode"),
        Some(&serde_json::json!("admit_to_fleet_work"))
    );
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
    let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
    assert_eq!(
        fleet.dispatcher.speculative_admission_mode(),
        SpeculativeAdmissionMode::AdmitToFleetWork
    );
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit2));
    assert_eq!(
        fleet.dispatcher.rollout_state().work_tickets_admitted_total,
        2
    );
    let work_after_admit = route_operator_get(&fleet.service, "/v1/work", now_ms + 2_100)?;
    assert_eq!(
        work_after_admit.get("work_total"),
        Some(&serde_json::json!(2))
    );

    // 4. Hot-reload back to dry_run_plan_only -> next commit plans without mutating work queue.
    let reload_dry = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "speculative_admission_mode": "dry_run_plan_only"
        }),
        now_ms + 2_500,
    )?;
    assert_eq!(
        reload_dry.pointer("/policy/speculative_admission_mode"),
        Some(&serde_json::json!("dry_run_plan_only"))
    );
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit3}\n"))?;
    let _ = fleet.dispatcher.tick(now_ms + 3_000)?;
    assert_eq!(
        fleet.dispatcher.speculative_admission_mode(),
        SpeculativeAdmissionMode::DryRunPlanOnly
    );
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(commit3));
    assert_eq!(
        fleet.dispatcher.rollout_state().work_tickets_admitted_total,
        2
    );
    let work_after_back_to_dry = route_operator_get(&fleet.service, "/v1/work", now_ms + 3_100)?;
    assert_eq!(
        work_after_back_to_dry.get("work_total"),
        Some(&serde_json::json!(2))
    );
    Ok(())
}
