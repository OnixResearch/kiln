use super::*;

#[test]
fn rollout_loop_publishes_live_snapshot_to_service_across_ticks() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_780_000_000_000_u64;
    let commit1 = "1234567890abcdef1234567890abcdef12345678";
    let commit2 = "abcdef1234567890abcdef1234567890abcdef12";

    // Before any ticks, Service holds a clean zeroed snapshot with capacity 128.
    let initial = fleet.service.rollout_loop_snapshot();
    assert_eq!(initial.ticks_total, 0);
    assert_eq!(initial.last_tick_ms, None);
    assert_eq!(initial.last_observed_head, None);
    assert_eq!(initial.speculative_tickets_planned_total, 0);
    assert_eq!(initial.speculative_tickets_admitted_total, 0);
    assert_eq!(initial.speculative_tickets_deduped_total, 0);
    assert_eq!(initial.dedup_ring_len, 0);
    assert_eq!(
        initial.dedup_ring_capacity,
        MAX_ADMITTED_SPECULATIVE_TICKETS
    );
    assert_eq!(initial.watchdog_probes_drained_total, 0);
    assert_eq!(initial.watchdog_advances_total, 0);
    assert_eq!(initial.watchdog_rollbacks_total, 0);
    assert_eq!(initial.last_watchdog_outcome, None);
    assert_eq!(initial.transitions_total, 0);
    assert_eq!(
        initial.transition_ring_capacity,
        ROLLOUT_TRANSITION_RING_CAPACITY
    );
    assert!(initial.recent_transitions.is_empty());

    report_healthy_host(&fleet.service, "aspen1", commit1, 1, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", commit1, 1, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", commit1, 1, now_ms)?;

    let checkout_dir = tempfile::tempdir()?;
    let git_dir = checkout_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": checkout_dir.path().display().to_string(),
            "speculative_admission_mode": "admit_to_fleet_work"
        }),
        now_ms + 100,
    )?;

    // Tick 1: observes commit1, plans & admits 2 tickets.
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    let snap1 = fleet.service.rollout_loop_snapshot();
    assert_eq!(snap1.ticks_total, 1);
    assert_eq!(snap1.last_tick_ms, Some(now_ms + 1_000));
    assert_eq!(snap1.last_observed_head.as_deref(), Some(commit1));
    assert_eq!(snap1.speculative_tickets_planned_total, 2);
    assert_eq!(snap1.speculative_tickets_admitted_total, 2);
    assert_eq!(snap1.speculative_tickets_deduped_total, 0);
    assert_eq!(snap1.dedup_ring_len, 2);
    assert_eq!(snap1.dedup_ring_capacity, 128);

    // Ingest unhealthy watchdog probe + advance checkout to commit2, then tick.
    let _ = fleet.service.record_watchdog_probe(
        kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2".to_owned(),
            systemd_units_active: false,
            failed_units: vec!["onix-creds-agent.service".to_owned()],
            creds_agent_healthy: false,
            vault_unsealed: false,
            tailscale_reachable: true,
            generation_digest: Some("sha256:bad".to_owned()),
            expected_generation_digest: Some("sha256:good".to_owned()),
            probe_age_secs: 5,
            max_probe_age_secs: Some(60),
            retry_attempt: 0,
        },
        None,
        now_ms + 1_500,
    );
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
    let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
    let snap2 = fleet.service.rollout_loop_snapshot();
    assert_eq!(snap2.ticks_total, 2);
    assert_eq!(snap2.last_tick_ms, Some(now_ms + 2_000));
    assert_eq!(snap2.last_observed_head.as_deref(), Some(commit2));
    assert_eq!(snap2.speculative_tickets_planned_total, 4);
    assert_eq!(snap2.speculative_tickets_admitted_total, 4);
    assert_eq!(snap2.dedup_ring_len, 4);
    assert_eq!(snap2.watchdog_probes_drained_total, 1);
    assert_eq!(snap2.watchdog_rollbacks_total, 1);
    assert_eq!(snap2.watchdog_advances_total, 0);
    assert_eq!(snap2.last_watchdog_outcome.as_deref(), Some("failed"));

    // Ingest healthy watchdog probe, keep commit2 (dedup 2 tickets), then tick.
    let _ = fleet.service.record_watchdog_probe(
        kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2".to_owned(),
            systemd_units_active: true,
            failed_units: Vec::new(),
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some("sha256:good".to_owned()),
            expected_generation_digest: Some("sha256:good".to_owned()),
            probe_age_secs: 2,
            max_probe_age_secs: Some(60),
            retry_attempt: 0,
        },
        None,
        now_ms + 2_500,
    );
    let _ = fleet.dispatcher.tick(now_ms + 3_000)?;
    let snap3 = fleet.service.rollout_loop_snapshot();
    assert_eq!(snap3.ticks_total, 3);
    assert_eq!(snap3.speculative_tickets_deduped_total, 2);
    assert_eq!(snap3.watchdog_probes_drained_total, 2);
    assert_eq!(snap3.watchdog_rollbacks_total, 1);
    assert_eq!(snap3.watchdog_advances_total, 1);
    assert_eq!(snap3.last_watchdog_outcome.as_deref(), Some("healthy"));
    let kinds: Vec<RolloutTransitionKind> = snap3
        .recent_transitions
        .iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            RolloutTransitionKind::PolicyModeSynced,
            RolloutTransitionKind::VcsHeadObserved,
            RolloutTransitionKind::SpeculativeWorkAdmitted,
            RolloutTransitionKind::VcsHeadObserved,
            RolloutTransitionKind::SpeculativeWorkAdmitted,
            RolloutTransitionKind::WatchdogCanaryRolledBack,
            RolloutTransitionKind::WatchdogCanaryAdvanced,
        ]
    );
    assert_eq!(snap3.transitions_total, 7);
    Ok(())
}

#[test]
fn transition_audit_ring_evicts_fifo_at_64_and_suppresses_idle_and_dedup_spam() -> TestResult {
    // 1. FIFO eviction at 64 entries with monotonic 1-based seq (never resets on eviction)
    //    plus UTF-8 byte-length bounds on host/vcs_head/detail.
    let mut state = AutonomousRolloutState::default();
    let long_host = "h".repeat(200);
    let long_head = "a".repeat(200);
    let long_detail = "d".repeat(400);
    for idx in 1..=80_u64 {
        let host = if idx == 80 {
            Some(long_host.as_str())
        } else {
            Some("aspen2")
        };
        let head = if idx == 80 {
            Some(long_head.as_str())
        } else {
            None
        };
        let detail = if idx == 80 {
            long_detail.as_str()
        } else {
            "watchdog canary advance"
        };
        state.record_transition(
            1_780_000_000_000 + idx,
            RolloutTransitionKind::WatchdogCanaryAdvanced,
            host,
            head,
            detail,
        );
    }
    let evicted_snap = state.snapshot();
    assert_eq!(evicted_snap.transitions_total, 80);
    assert_eq!(
        evicted_snap.transition_ring_capacity,
        ROLLOUT_TRANSITION_RING_CAPACITY
    );
    assert_eq!(evicted_snap.recent_transitions.len(), 64);
    assert_eq!(
        evicted_snap.recent_transitions.first().map(|e| e.seq),
        Some(17)
    );
    assert_eq!(
        evicted_snap.recent_transitions.last().map(|e| e.seq),
        Some(80)
    );
    for (offset, event) in evicted_snap.recent_transitions.iter().enumerate() {
        assert_eq!(event.seq, 17 + u64::try_from(offset)?);
    }
    let last_event = evicted_snap
        .recent_transitions
        .last()
        .ok_or("missing last transition")?;
    assert_eq!(
        last_event.host.as_deref().map(str::len),
        Some(crate::gateway::core::MAX_ROLLOUT_TRANSITION_HOST_BYTES)
    );
    assert_eq!(
        last_event.vcs_head.as_deref().map(str::len),
        Some(crate::gateway::core::MAX_ROLLOUT_OBSERVED_HEAD_BYTES)
    );
    assert_eq!(
        last_event.detail.len(),
        crate::gateway::core::MAX_ROLLOUT_TRANSITION_DETAIL_BYTES
    );
    let first_json = serde_json::to_value(
        evicted_snap
            .recent_transitions
            .first()
            .ok_or("missing first transition")?,
    )?;
    assert!(
        first_json.get("vcs_head").is_none(),
        "None vcs_head must be omitted via skip_serializing_if: {first_json}"
    );
    assert_eq!(
        first_json.get("kind"),
        Some(&serde_json::json!("watchdog_canary_advanced"))
    );

    // 2. Real Dispatcher loop: dry-run planning emits PolicyModeSynced -> VcsHeadObserved
    //    -> SpeculativeTicketsPlanned, and 50 subsequent idle/deduped ticks emit ZERO spam!
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_781_000_000_000_u64;
    let commit1 = "4242424242424242424242424242424242424242";
    report_healthy_host(&fleet.service, "aspen1", commit1, 1, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", commit1, 1, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", commit1, 1, now_ms)?;

    let checkout_dir = tempfile::tempdir()?;
    let git_dir = checkout_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": checkout_dir.path().display().to_string()
        }),
        now_ms + 100,
    )?;
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;

    let snap_after_first = fleet.service.rollout_loop_snapshot();
    assert_eq!(snap_after_first.transitions_total, 3);
    let first_kinds: Vec<RolloutTransitionKind> = snap_after_first
        .recent_transitions
        .iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        first_kinds,
        vec![
            RolloutTransitionKind::PolicyModeSynced,
            RolloutTransitionKind::VcsHeadObserved,
            RolloutTransitionKind::SpeculativeTicketsPlanned,
        ]
    );
    assert_eq!(
        snap_after_first
            .recent_transitions
            .get(1)
            .and_then(|e| e.vcs_head.as_deref()),
        Some(commit1)
    );
    assert_eq!(
        snap_after_first
            .recent_transitions
            .get(2)
            .and_then(|e| e.vcs_head.as_deref()),
        Some(commit1)
    );

    // 50 repeated ticks with the same VCS head and no new probes emit ZERO transitions!
    for step in 1..=50_u64 {
        let _ = fleet.dispatcher.tick(now_ms + 1_000 + step * 1_000)?;
    }
    let snap_after_dedup = fleet.service.rollout_loop_snapshot();
    assert_eq!(snap_after_dedup.ticks_total, 51);
    assert_eq!(snap_after_dedup.transitions_total, 3);
    assert_eq!(snap_after_dedup.recent_transitions.len(), 3);

    // Reloading an unrelated policy field (autonomous_reconcile) does NOT emit PolicyModeSynced.
    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_reconcile": false
        }),
        now_ms + 60_000,
    )?;
    let _ = fleet.dispatcher.tick(now_ms + 61_000)?;
    assert_eq!(fleet.service.rollout_loop_snapshot().transitions_total, 3);

    // Disabling autonomous rollout emits PolicyModeSynced and publishes immediately.
    let _ = route_operator_post(
        &fleet.service,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_rollout_enabled": false
        }),
        now_ms + 62_000,
    )?;
    let _ = fleet.dispatcher.tick(now_ms + 63_000)?;
    for step in 1..=20_u64 {
        let _ = fleet.dispatcher.tick(now_ms + 63_000 + step * 1_000)?;
    }
    let snap_disabled = fleet.service.rollout_loop_snapshot();
    assert_eq!(snap_disabled.transitions_total, 4);
    assert_eq!(snap_disabled.recent_transitions.len(), 4);
    assert_eq!(
        snap_disabled.recent_transitions.last().map(|e| e.kind),
        Some(RolloutTransitionKind::PolicyModeSynced)
    );
    Ok(())
}

#[test]
fn rollout_loop_snapshot_with_since_seq_filters_and_detects_eviction_gaps() -> TestResult {
    // Empty ring: None omits metadata, Some(0) reports no gap.
    let empty = super::super::RolloutLoopSnapshot::default();
    let empty_unfiltered = empty.clone().with_since_seq(None);
    assert_eq!(empty_unfiltered.filtered_since_seq, None);
    assert_eq!(empty_unfiltered.cursor_gap_detected, None);
    let empty_json = serde_json::to_value(&empty_unfiltered)?;
    assert!(empty_json.get("filtered_since_seq").is_none());
    assert!(empty_json.get("cursor_gap_detected").is_none());

    let empty_zero = empty.with_since_seq(Some(0));
    assert_eq!(empty_zero.filtered_since_seq, Some(0));
    assert_eq!(empty_zero.cursor_gap_detected, Some(false));
    assert!(empty_zero.recent_transitions.is_empty());

    // Populate 5 transitions (seq 1..=5, no evictions).
    let mut state = AutonomousRolloutState::default();
    for idx in 1..=5_u64 {
        state.record_transition(
            1_000 + idx,
            RolloutTransitionKind::VcsHeadObserved,
            None,
            Some(&format!("rev-{idx}")),
            &format!("transition {idx}"),
        );
    }
    let snap5 = state.snapshot();
    let since2 = snap5.clone().with_since_seq(Some(2));
    assert_eq!(since2.transitions_total, 5);
    assert_eq!(since2.transition_ring_capacity, 64);
    assert_eq!(since2.filtered_since_seq, Some(2));
    assert_eq!(since2.cursor_gap_detected, Some(false));
    let seqs_since2: Vec<u64> = since2.recent_transitions.iter().map(|e| e.seq).collect();
    assert_eq!(seqs_since2, vec![3, 4, 5]);

    let since5 = snap5.clone().with_since_seq(Some(5));
    assert_eq!(since5.filtered_since_seq, Some(5));
    assert_eq!(since5.cursor_gap_detected, Some(false));
    assert!(since5.recent_transitions.is_empty());

    let since_max = snap5.with_since_seq(Some(u64::MAX));
    assert_eq!(since_max.filtered_since_seq, Some(u64::MAX));
    assert_eq!(since_max.cursor_gap_detected, Some(false));
    assert!(since_max.recent_transitions.is_empty());

    // Populate 75 more transitions -> 80 total, evicting seq 1..=16, retaining 17..=80.
    for idx in 6..=80_u64 {
        state.record_transition(
            1_000 + idx,
            RolloutTransitionKind::WatchdogCanaryAdvanced,
            Some("aspen2"),
            None,
            &format!("transition {idx}"),
        );
    }
    let snap80 = state.snapshot();
    assert_eq!(snap80.transitions_total, 80);
    assert_eq!(snap80.recent_transitions.len(), 64);

    // Cursor 5 < oldest (17) - 1 -> gap detected, returns retained 17..=80.
    let gapped = snap80.clone().with_since_seq(Some(5));
    assert_eq!(gapped.filtered_since_seq, Some(5));
    assert_eq!(gapped.cursor_gap_detected, Some(true));
    let gapped_seqs: Vec<u64> = gapped.recent_transitions.iter().map(|e| e.seq).collect();
    assert_eq!(gapped_seqs, (17..=80_u64).collect::<Vec<_>>());

    // Cursor 15 -> seq 16 was evicted -> gap detected.
    let gap_edge = snap80.clone().with_since_seq(Some(15));
    assert_eq!(gap_edge.cursor_gap_detected, Some(true));

    // Cursor 16 -> contiguous with oldest retained seq 17 -> NO gap!
    let contiguous = snap80.clone().with_since_seq(Some(16));
    assert_eq!(contiguous.cursor_gap_detected, Some(false));
    assert_eq!(contiguous.recent_transitions.len(), 64);

    // Cursor 78 -> NO gap, returns only 79, 80.
    let tail = snap80.with_since_seq(Some(78));
    assert_eq!(tail.cursor_gap_detected, Some(false));
    let tail_seqs: Vec<u64> = tail.recent_transitions.iter().map(|e| e.seq).collect();
    assert_eq!(tail_seqs, vec![79, 80]);
    Ok(())
}

#[test]
fn multi_host_arch_tickets_cover_every_target_host_and_support_per_host_projection() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_782_000_000_000_u64;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    let rev = "rev-k3c2-multi-host-001";
    let report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            target_rev: Some(rev.to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 1_000,
    )?;
    let x86_ticket = report
        .speculative_work_tickets
        .iter()
        .find(|t| t.arch == kiln_fleet_core::speculative_build::TargetArch::X86_64Linux)
        .ok_or("expected x86_64-linux ticket")?;
    // Every x86_64 target host MUST appear in target_attrs (not only primary_host!).
    assert_eq!(
        x86_ticket.target_hosts,
        vec![
            "aspen1".to_owned(),
            "aspen2".to_owned(),
            "britton-desktop".to_owned(),
        ]
    );
    assert_eq!(
        x86_ticket.target_attrs,
        vec![
            ".#nixosConfigurations.aspen1.config.system.build.toplevel".to_owned(),
            ".#nixosConfigurations.aspen2.config.system.build.toplevel".to_owned(),
            ".#nixosConfigurations.britton-desktop.config.system.build.toplevel".to_owned(),
        ]
    );
    // Per-host projection emits a distinct ticket for EVERY scheduled host across arches.
    let plan = report
        .speculative_plan
        .as_ref()
        .ok_or("expected speculative plan")?;
    let bridge = SpeculativeWorkAdmissionBridge::new(SpeculativeAdmissionMode::DryRunPlanOnly);
    let per_host = bridge.plan_per_host_tickets(plan);
    assert_eq!(per_host.len(), 4);
    let host_attrs: std::collections::BTreeSet<&str> =
        per_host.iter().map(|t| t.target_attr.as_str()).collect();
    for host in ["aspen1", "aspen2", "britton-desktop", "britton-mac-pro"] {
        let expected = format!(".#nixosConfigurations.{host}.config.system.build.toplevel");
        assert!(
            host_attrs.contains(expected.as_str()),
            "missing per-host ticket for {host}: {host_attrs:?}"
        );
    }
    Ok(())
}

#[test]
fn transient_admission_failure_does_not_wedge_last_speculative_rev_and_retries() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_783_000_000_000_u64;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;
    fleet
        .dispatcher
        .set_speculative_admission_mode(SpeculativeAdmissionMode::AdmitToFleetWork);

    // Simulate transient admission failure (unenrolled repo -> /v1/work/admit fails).
    let failed_rev = "rev-k3c2-transient-fail";
    let failed_report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            repo: Some("unenrolled/transient-repo".to_owned()),
            target_rev: Some(failed_rev.to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 1_000,
    )?;
    assert!(
        failed_report
            .speculative_work_tickets
            .iter()
            .all(|t| t.admission_error.is_some())
    );
    // CRITICAL: last_speculative_rev MUST NOT advance when admission failed!
    assert_eq!(fleet.dispatcher.last_speculative_rev(), None);

    // Next tick on the SAME revision with an enrolled repo MUST retry (not skip as duplicate!)
    // and advance last_speculative_rev once admission succeeds.
    let retry_report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            repo: Some("onixcomputer/onix-core".to_owned()),
            target_rev: Some(failed_rev.to_owned()),
            ..RolloutTickInput::default()
        },
        now_ms + 2_000,
    )?;
    assert!(!retry_report.speculative_skipped_duplicate);
    assert!(
        retry_report
            .speculative_work_tickets
            .iter()
            .all(|t| t.admitted && t.admission_error.is_none())
    );
    assert_eq!(fleet.dispatcher.last_speculative_rev(), Some(failed_rev));
    Ok(())
}
