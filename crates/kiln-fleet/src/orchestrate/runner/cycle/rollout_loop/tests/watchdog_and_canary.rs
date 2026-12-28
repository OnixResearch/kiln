use super::*;

#[test]
fn watchdog_probes_emit_advance_hold_and_fail_closed_auto_rollback() -> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;

    let policy = kiln_fleet_core::canary_rollout::WatchdogGatePolicy {
        max_probe_age_secs: 60,
        expected_generation_digest: Some("sha256:gen42".to_owned()),
        max_degraded_retries: 2,
    };
    let healthy = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
        host: "aspen2".to_owned(),
        systemd_units_active: true,
        failed_units: Vec::new(),
        creds_agent_healthy: true,
        vault_unsealed: true,
        tailscale_reachable: true,
        generation_digest: Some("sha256:gen42".to_owned()),
        expected_generation_digest: None,
        probe_age_secs: 5,
        max_probe_age_secs: None,
        retry_attempt: 0,
    };
    let degraded = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
        host: "aspen1".to_owned(),
        systemd_units_active: false,
        failed_units: vec!["onix-creds-agent.service".to_owned()],
        creds_agent_healthy: false,
        vault_unsealed: true,
        tailscale_reachable: true,
        generation_digest: Some("sha256:gen42".to_owned()),
        expected_generation_digest: None,
        probe_age_secs: 8,
        max_probe_age_secs: None,
        retry_attempt: 0,
    };
    let stale = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
        host: "aspen2-stale".to_owned(),
        probe_age_secs: 95,
        ..healthy.clone()
    };
    let vault_sealed = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
        host: "aspen2-sealed".to_owned(),
        vault_unsealed: false,
        ..healthy.clone()
    };
    let digest_mismatch = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
        host: "aspen2-mismatch".to_owned(),
        generation_digest: Some("sha256:wrong-gen41".to_owned()),
        ..healthy.clone()
    };

    let input = RolloutTickInput {
        watchdog_probes: vec![healthy, degraded, stale, vault_sealed, digest_mismatch],
        watchdog_policy: Some(policy),
        ..RolloutTickInput::default()
    };
    let report = fleet
        .dispatcher
        .autonomous_rollout_reconcile(&input, now_ms)?;
    assert_eq!(report.watchdog_evaluations.len(), 5);
    assert_eq!(
        report.watchdog_actions,
        vec![
            (
                "aspen2".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave,
            ),
            (
                "aspen1".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry {
                    next_attempt: 1,
                    remaining_retries: 1,
                },
            ),
            (
                "aspen2-stale".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback,
            ),
            (
                "aspen2-sealed".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback,
            ),
            (
                "aspen2-mismatch".to_owned(),
                kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback,
            ),
        ]
    );
    let state = fleet.dispatcher.rollout_state();
    assert_eq!(state.watchdog_probes_evaluated_total, 5);
    assert_eq!(state.watchdog_advances_total, 1);
    assert_eq!(state.watchdog_holds_total, 1);
    assert_eq!(state.watchdog_rollbacks_total, 3);
    assert_eq!(state.recent_watchdog_evaluations.len(), 5);

    // Verify recent_watchdog_evaluations stays strictly bounded at MAX_RETAINED_ROLLOUT_EVALUATIONS.
    for idx in 0..(MAX_RETAINED_ROLLOUT_EVALUATIONS + 10) {
        let probe = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: format!("host-{idx}"),
            systemd_units_active: true,
            failed_units: Vec::new(),
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: None,
            expected_generation_digest: None,
            probe_age_secs: 1,
            max_probe_age_secs: None,
            retry_attempt: 0,
        };
        let _ = fleet.dispatcher.autonomous_rollout_reconcile(
            &RolloutTickInput {
                watchdog_probes: vec![probe],
                ..RolloutTickInput::default()
            },
            now_ms + idx as u64,
        )?;
    }
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .recent_watchdog_evaluations
            .len(),
        MAX_RETAINED_ROLLOUT_EVALUATIONS
    );
    Ok(())
}

#[test]
fn paused_and_fenced_hosts_excluded_from_speculative_dispatch_and_halt_canary_promotion()
-> TestResult {
    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    report_healthy_host(&fleet.service, "britton-desktop", "base-rev", 10, now_ms)?;
    report_healthy_host(&fleet.service, "aspen1", "base-rev", 52, now_ms)?;
    report_healthy_host(&fleet.service, "aspen2", "base-rev", 41, now_ms)?;
    report_healthy_host(&fleet.service, "britton-mac-pro", "base-rev", 18, now_ms)?;

    // Pause aspen1 and acquire an active Kiln claim fence on britton-desktop system!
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
            "session": "deploy-fence-wave31",
            "lease_minutes": 15
        }),
        now_ms,
    )?;

    let healthy_aspen2_probe = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
        host: "aspen2".to_owned(),
        systemd_units_active: true,
        failed_units: Vec::new(),
        creds_agent_healthy: true,
        vault_unsealed: true,
        tailscale_reachable: true,
        generation_digest: Some("sha256:gen42".to_owned()),
        expected_generation_digest: None,
        probe_age_secs: 3,
        max_probe_age_secs: None,
        retry_attempt: 0,
    };
    let policy = kiln_fleet_core::canary_rollout::WatchdogGatePolicy {
        max_probe_age_secs: 60,
        expected_generation_digest: Some("sha256:gen42".to_owned()),
        max_degraded_retries: 0,
    };

    let input = RolloutTickInput {
        target_rev: Some("rev-wave31-paused-fenced".to_owned()),
        canary_plan: Some(three_wave_plan(300)),
        canary_events: vec![
            kiln_fleet_core::canary_rollout::RolloutEvent::Start { event_fence: 300 },
            kiln_fleet_core::canary_rollout::RolloutEvent::FenceAcquired { event_fence: 300 },
            kiln_fleet_core::canary_rollout::RolloutEvent::HostDeploySucceeded {
                event_fence: 300,
                wave_idx: 0,
                host: "aspen2".to_owned(),
            },
            kiln_fleet_core::canary_rollout::RolloutEvent::WatchdogProbeReported {
                event_fence: 300,
                wave_idx: 0,
                probe: healthy_aspen2_probe,
                policy: Some(policy),
            },
            kiln_fleet_core::canary_rollout::RolloutEvent::AdvanceWave { event_fence: 300 },
        ],
        ..RolloutTickInput::default()
    };

    let report = fleet
        .dispatcher
        .autonomous_rollout_reconcile(&input, now_ms)?;
    let spec_plan = report
        .speculative_plan
        .as_ref()
        .ok_or("expected speculative plan")?;
    // Neither paused `aspen1` nor fenced `britton-desktop` may EVER be assigned as a builder.
    for job in &spec_plan.jobs {
        assert_ne!(
            job.assigned_builder, "aspen1",
            "paused aspen1 must be excluded from speculative dispatch"
        );
        assert_ne!(
            job.assigned_builder, "britton-desktop",
            "fenced britton-desktop must be excluded from speculative dispatch"
        );
        match job.target_arch {
            kiln_fleet_core::speculative_build::TargetArch::X86_64Linux => {
                assert_eq!(job.assigned_builder, "aspen2");
            }
            kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux => {
                assert_eq!(job.assigned_builder, "britton-mac-pro");
            }
        }
    }

    // Canary promotion onto Wave 1 (`aspen1`, paused) must halt fail-closed BEFORE deploy!
    let canary = report
        .canary_evaluation
        .as_ref()
        .ok_or("expected canary evaluation")?;
    assert_eq!(
        canary.pointer("/state/aborted_and_rolled_back/failed_wave"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        canary.pointer("/state/aborted_and_rolled_back/failed_host"),
        Some(&serde_json::json!("aspen1"))
    );
    assert_eq!(
        canary.pointer("/live_fleet/blocked_hosts"),
        Some(&serde_json::json!(["aspen1"]))
    );
    let cmds = canary
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing commands array")?;
    assert!(
        !cmds.iter().any(|cmd| {
            cmd.pointer("/deploy_host/host")
                .and_then(serde_json::Value::as_str)
                == Some("aspen1")
        }),
        "paused aspen1 must never receive deploy_host"
    );

    // A canary rollout targeting fenced `britton-desktop` in Wave 0 halts fail-closed immediately.
    let fenced_plan = kiln_fleet_core::canary_rollout::RolloutPlan {
        rollout_id: "rollout-wave31-fenced".to_owned(),
        commit_sha: kiln_fleet_core::GitRevision::parse("rev-wave31-paused-fenced")
            .unwrap_or_else(|err| unreachable!("{err}")),
        fence_epoch: 400,
        waves: vec![kiln_fleet_core::canary_rollout::RolloutWave {
            name: "wave0-desktop".to_owned(),
            hosts: vec![kiln_fleet_core::canary_rollout::RolloutHostTarget {
                host: "britton-desktop".to_owned(),
                previous_generation: "/nix/var/nix/profiles/system-9-link".to_owned(),
            }],
            required_health_gates:
                kiln_fleet_core::canary_rollout::HealthGate::standard_fleet_gates(),
            watchdog_timeout_ms: 60_000,
        }],
    };
    let fenced_report = fleet.dispatcher.autonomous_rollout_reconcile(
        &RolloutTickInput {
            canary_plan: Some(fenced_plan),
            canary_events: vec![
                kiln_fleet_core::canary_rollout::RolloutEvent::Start { event_fence: 400 },
                kiln_fleet_core::canary_rollout::RolloutEvent::FenceAcquired { event_fence: 400 },
            ],
            ..RolloutTickInput::default()
        },
        now_ms,
    )?;
    let fenced_canary = fenced_report
        .canary_evaluation
        .as_ref()
        .ok_or("expected fenced canary evaluation")?;
    assert_eq!(
        fenced_canary.pointer("/state/aborted_and_rolled_back/failed_host"),
        Some(&serde_json::json!("britton-desktop"))
    );
    assert_eq!(
        fenced_canary.pointer("/live_fleet/blocked_hosts"),
        Some(&serde_json::json!(["britton-desktop"]))
    );
    Ok(())
}

#[test]
fn live_watchdog_probe_http_ingestion_drains_into_dispatcher_tick_for_rollback_advance_and_hold()
-> TestResult {
    const ASPEN2_GEN_DIGEST: &str =
        "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2";
    // Verbatim JSON emitted by `canary-cutover-aspen2.nu --probe-only --json`
    // against pre-cutover `aspen2`.
    const PRE_CUTOVER_ASPEN2_PROBE_JSON: &str = r#"{
  "host": "aspen2",
  "systemd_units_active": false,
  "failed_units": [],
  "creds_agent_healthy": false,
  "vault_unsealed": false,
  "tailscale_reachable": true,
  "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2",
  "probe_age_secs": 0,
  "max_probe_age_secs": 60
}"#;

    let mut fleet = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_770_000_000_000;
    let principal = super::super::coordinator_principal(&fleet.service.config.machine);

    // 1. POST verbatim pre-cutover probe to POST /v1/fleet/watchdog-probe.
    let pre_req = crate::http::Request::new(
        "POST".to_owned(),
        "/v1/fleet/watchdog-probe".to_owned(),
        None,
        PRE_CUTOVER_ASPEN2_PROBE_JSON.as_bytes().to_vec(),
    );
    let pre_resp = fleet
        .service
        .route_with_principal(&principal, &pre_req, now_ms);
    assert_eq!(
        pre_resp.status, 200,
        "pre-cutover probe POST failed: {}",
        pre_resp.body
    );
    assert_eq!(pre_resp.body.get("stored"), Some(&serde_json::json!(true)));
    assert_eq!(
        pre_resp.body.get("host"),
        Some(&serde_json::json!("aspen2"))
    );
    assert_eq!(
        pre_resp.body.pointer("/evaluation/action"),
        Some(&serde_json::json!("auto_rollback"))
    );
    assert_eq!(
        pre_resp.body.pointer("/evaluation/outcome"),
        Some(&serde_json::json!("failed"))
    );

    // GET /v1/fleet/watchdog-probes reflects the stored probe immediately.
    let get_req = crate::http::Request::new(
        "GET".to_owned(),
        "/v1/fleet/watchdog-probes".to_owned(),
        None,
        Vec::new(),
    );
    let get_resp = fleet
        .service
        .route_with_principal(&principal, &get_req, now_ms + 10);
    assert_eq!(get_resp.status, 200);
    assert_eq!(get_resp.body.get("count"), Some(&serde_json::json!(1)));
    assert_eq!(
        get_resp.body.pointer("/probes/0/probe/host"),
        Some(&serde_json::json!("aspen2"))
    );
    assert_eq!(
        get_resp.body.pointer("/probes/0/evaluation/action"),
        Some(&serde_json::json!("auto_rollback"))
    );
    assert_eq!(fleet.service.latest_watchdog_probes().len(), 1);

    // While autonomous rollout is disabled, Dispatcher::tick does NOT drain probes.
    assert!(!fleet.dispatcher.rollout_state().enabled);
    let _ = fleet.dispatcher.tick(now_ms + 500)?;
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .watchdog_probes_evaluated_total,
        0
    );

    // Enabling autonomous rollout causes the very next Dispatcher::tick to
    // drain the ingested probe and record AutoRollback in AutonomousRolloutState!
    fleet.dispatcher.set_autonomous_rollout_enabled(true);
    let _ = fleet.dispatcher.tick(now_ms + 1_000)?;
    let state_after_pre = fleet.dispatcher.rollout_state();
    assert_eq!(state_after_pre.watchdog_probes_evaluated_total, 1);
    assert_eq!(state_after_pre.watchdog_rollbacks_total, 1);
    assert_eq!(state_after_pre.watchdog_advances_total, 0);
    assert_eq!(state_after_pre.recent_watchdog_evaluations.len(), 1);
    assert_eq!(
        state_after_pre
            .recent_watchdog_evaluations
            .back()
            .map(|eval| (&eval.host, eval.action)),
        Some((
            &"aspen2".to_owned(),
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback
        ))
    );

    // Subsequent tick without new probes is a clean no-op (no double drain).
    let _ = fleet.dispatcher.tick(now_ms + 2_000)?;
    assert_eq!(
        fleet
            .dispatcher
            .rollout_state()
            .watchdog_probes_evaluated_total,
        1
    );

    // 2. POST healthy post-cutover aspen2 probe -> triggers AdvanceNextWave on next tick!
    let healthy_body = serde_json::json!({
        "host": "aspen2",
        "systemd_units_active": true,
        "failed_units": [],
        "creds_agent_healthy": true,
        "vault_unsealed": true,
        "tailscale_reachable": true,
        "generation_digest": ASPEN2_GEN_DIGEST,
        "expected_generation_digest": ASPEN2_GEN_DIGEST,
        "probe_age_secs": 0,
        "max_probe_age_secs": 60
    });
    let post_resp = route_operator_post(
        &fleet.service,
        "/v1/fleet/watchdog-probe",
        &healthy_body,
        now_ms + 3_000,
    )?;
    assert_eq!(post_resp.get("stored"), Some(&serde_json::json!(true)));
    assert_eq!(
        post_resp.pointer("/evaluation/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );
    let _ = fleet.dispatcher.tick(now_ms + 4_000)?;
    let state_after_healthy = fleet.dispatcher.rollout_state();
    assert_eq!(state_after_healthy.watchdog_probes_evaluated_total, 2);
    assert_eq!(state_after_healthy.watchdog_rollbacks_total, 1);
    assert_eq!(state_after_healthy.watchdog_advances_total, 1);
    assert_eq!(
        state_after_healthy
            .recent_watchdog_evaluations
            .back()
            .map(|eval| (&eval.host, eval.action)),
        Some((
            &"aspen2".to_owned(),
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave
        ))
    );

    // 3. POST envelope `{ "probe": ..., "policy": ... }` with transient degraded state -> HoldAndRetry.
    let hold_envelope = serde_json::json!({
        "probe": {
            "host": "aspen1",
            "systemd_units_active": false,
            "failed_units": ["onix-creds-agent.service"],
            "creds_agent_healthy": false,
            "vault_unsealed": true,
            "tailscale_reachable": true,
            "generation_digest": "sha256:gen53",
            "probe_age_secs": 4,
            "retry_attempt": 0
        },
        "policy": {
            "max_probe_age_secs": 60,
            "expected_generation_digest": "sha256:gen53",
            "max_degraded_retries": 2
        }
    });
    let hold_resp = route_operator_post(
        &fleet.service,
        "/v1/fleet/watchdog-probe",
        &hold_envelope,
        now_ms + 5_000,
    )?;
    assert_eq!(
        hold_resp.pointer("/evaluation/action"),
        Some(&serde_json::json!({
            "hold_and_retry": {
                "next_attempt": 1,
                "remaining_retries": 1
            }
        }))
    );
    let _ = fleet.dispatcher.tick(now_ms + 6_000)?;
    let state_after_hold = fleet.dispatcher.rollout_state();
    assert_eq!(state_after_hold.watchdog_probes_evaluated_total, 3);
    assert_eq!(state_after_hold.watchdog_holds_total, 1);
    assert_eq!(
        state_after_hold
            .recent_watchdog_evaluations
            .back()
            .map(|eval| (&eval.host, eval.action)),
        Some((
            &"aspen1".to_owned(),
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry {
                next_attempt: 1,
                remaining_retries: 1,
            }
        ))
    );

    // 4. Bounded WatchdogProbeInbox enforces MAX_INGESTED_WATCHDOG_PROBES by evicting oldest hosts.
    let cap = crate::gateway::core::MAX_INGESTED_WATCHDOG_PROBES;
    for idx in 0..(cap + 5) {
        let probe = kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: format!("bounded-host-{idx:03}"),
            systemd_units_active: true,
            failed_units: Vec::new(),
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: None,
            expected_generation_digest: None,
            probe_age_secs: 1,
            max_probe_age_secs: None,
            retry_attempt: 0,
        };
        let _ = fleet
            .service
            .record_watchdog_probe(probe, None, now_ms + 10_000 + idx as u64);
    }
    let latest = fleet.service.latest_watchdog_probes();
    assert_eq!(latest.len(), cap);
    assert!(
        !latest
            .iter()
            .any(|(probe, _, _)| probe.host == "bounded-host-000"),
        "oldest host must be evicted once cap is exceeded"
    );
    assert!(
        latest
            .iter()
            .any(|(probe, _, _)| probe.host == format!("bounded-host-{:03}", cap + 4)),
        "newest host must be retained"
    );
    let drained = fleet.service.drain_watchdog_probes();
    assert_eq!(drained.len(), cap);
    assert!(fleet.service.drain_watchdog_probes().is_empty());
    Ok(())
}

#[test]
fn autonomous_rollout_step_executes_watchdog_auto_rollback_and_advance_next_wave() -> TestResult {
    // 1. AutoRollback transitions active canary rollout to AbortedAndRolledBack
    //    and pauses the failing host under autonomous_reconcile.
    let mut fleet_rb = spawn_multi_arch_dispatcher()?;
    let now_ms = 1_784_000_000_000_u64;
    fleet_rb
        .dispatcher
        .attach_active_canary_rollout(three_wave_plan(700), 700)?;
    let _ = route_operator_post(
        &fleet_rb.service,
        "/v1/config/reload",
        &serde_json::json!({
            "autonomous_reconcile": true,
            "autonomous_rollout_enabled": true
        }),
        now_ms,
    )?;
    let _ = fleet_rb.service.record_watchdog_probe(
        kiln_fleet_core::canary_rollout::WatchdogHealthProbe {
            host: "aspen2".to_owned(),
            systemd_units_active: false,
            failed_units: vec!["onix-creds-agent.service".to_owned()],
            creds_agent_healthy: false,
            vault_unsealed: false,
            tailscale_reachable: true,
            generation_digest: Some("sha256:bad".to_owned()),
            expected_generation_digest: Some("sha256:good".to_owned()),
            probe_age_secs: 2,
            max_probe_age_secs: Some(60),
            retry_attempt: 0,
        },
        None,
        now_ms + 500,
    );
    let _ = fleet_rb.dispatcher.tick(now_ms + 1_000)?;
    let rb_state = fleet_rb.dispatcher.rollout_state();
    assert_eq!(rb_state.watchdog_auto_rollbacks_executed_total, 1);
    assert!(rb_state.watchdog_paused_hosts.contains("aspen2"));
    let active_rb = rb_state
        .active_canary_rollout
        .as_ref()
        .ok_or("expected active canary rollout")?;
    assert!(
        matches!(
            &active_rb.machine.state,
            kiln_fleet_core::canary_rollout::RolloutState::AbortedAndRolledBack {
                failed_host,
                ..
            } if failed_host == "aspen2"
        ),
        "expected AbortedAndRolledBack for aspen2, got {:?}",
        active_rb.machine.state
    );
    assert!(
        rb_state
            .recent_executed_watchdog_actions
            .back()
            .is_some_and(|exec| exec.host == "aspen2" && exec.host_paused)
    );

    // 2. AdvanceNextWave steps the active canary rollout from wave 0 -> wave 1 (aspen1).
    let mut fleet_adv = spawn_multi_arch_dispatcher()?;
    fleet_adv
        .dispatcher
        .attach_active_canary_rollout(three_wave_plan(701), 701)?;
    fleet_adv.dispatcher.set_autonomous_rollout_enabled(true);
    let _ = fleet_adv.service.record_watchdog_probe(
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
        now_ms + 500,
    );
    let _ = fleet_adv.dispatcher.tick(now_ms + 1_000)?;
    let adv_state = fleet_adv.dispatcher.rollout_state();
    assert_eq!(adv_state.watchdog_wave_advances_executed_total, 1);
    let active_adv = adv_state
        .active_canary_rollout
        .as_ref()
        .ok_or("expected active canary rollout")?;
    assert!(
        matches!(
            &active_adv.machine.state,
            kiln_fleet_core::canary_rollout::RolloutState::DeployingWave { wave_idx: 1 }
        ),
        "expected wave 0 -> wave 1 advance, got {:?}",
        active_adv.machine.state
    );
    assert!(active_adv.emitted_commands.iter().any(|cmd| matches!(
        cmd,
        kiln_fleet_core::canary_rollout::RolloutCommand::DeployHost { wave_idx: 1, host, .. }
            if host == "aspen1"
    )));
    Ok(())
}
