//! Closed-loop HTTP and Dispatcher autonomous speculative admission and watchdog canary E2E test.

use super::harness::*;

#[test]
fn closed_loop_http_and_dispatcher_autonomous_speculative_admission_and_watchdog_canary_e2e()
-> TestResult {
    const ASPEN2_GEN_DIGEST: &str =
        "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2";
    // Verbatim JSON schema emitted by `canary-cutover-aspen2.nu --probe-only --json`
    // against pre-cutover `aspen2`.
    const UNHEALTHY_ASPEN2_PROBE_JSON: &str = r#"{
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
    const HEALTHY_ASPEN2_PROBE_JSON: &str = r#"{
  "host": "aspen2",
  "systemd_units_active": true,
  "failed_units": [],
  "creds_agent_healthy": true,
  "vault_unsealed": true,
  "tailscale_reachable": true,
  "generation_digest": "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2",
  "probe_age_secs": 0,
  "max_probe_age_secs": 60
}"#;

    let fleet = spawn_e2e_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let mut dispatcher =
        crate::orchestrate::runner::cycle::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    // Seed healthy multi-arch fleet hosts over live loopback HTTP.
    report_healthy_machine_status(&client, "britton-desktop", "base-rev", 10)?;
    report_healthy_machine_status(&client, "aspen1", "base-rev", 52)?;
    report_healthy_machine_status(&client, "aspen2", "base-rev", 41)?;
    report_healthy_machine_status(&client, "britton-mac-pro", "base-rev", 18)?;

    // Create a local temp Git repo watched read-only by VcsHeadWatcher.
    let repo_dir = tempfile::tempdir()?;
    let git_dir = repo_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    let commit1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let commit2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let commit3 = "cccccccccccccccccccccccccccccccccccccccc";
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;

    let base_ms = crate::log::now_ms();

    // 1. Default mode is DryRunPlanOnly: enabling VCS rollout without changing admission mode
    //    detects commit1 and plans multi-arch tickets WITHOUT mutating Service's work queue.
    assert_eq!(
        fleet
            .service
            .live_policy_snapshot()
            .speculative_admission_mode,
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    assert_eq!(
        dispatcher.speculative_admission_mode(),
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    let (dry_reload_status, dry_reload_body) = client.request(
        "POST",
        "/v1/config/reload",
        Some(&serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": repo_dir.path().to_string_lossy()
        })),
    )?;
    assert_eq!(
        dry_reload_status, 200,
        "dry-run rollout enable failed: {dry_reload_body}"
    );
    assert_eq!(
        dry_reload_body.pointer("/policy/speculative_admission_mode"),
        Some(&serde_json::json!("dry_run_plan_only"))
    );

    let _ = dispatcher.tick(base_ms + 1_000)?;
    assert_eq!(dispatcher.last_speculative_rev(), Some(commit1));
    assert_eq!(dispatcher.rollout_state().speculative_plans_total, 1);
    assert_eq!(dispatcher.rollout_state().work_tickets_admitted_total, 0);
    assert_eq!(dispatcher.rollout_state().recent_work_tickets().len(), 2);
    assert!(
        dispatcher
            .rollout_state()
            .recent_work_tickets()
            .iter()
            .all(|ticket| ticket.dry_run && !ticket.admitted && !ticket.dedup_skipped)
    );
    let (work_status_dry, work_body_dry) = client.request("GET", "/v1/work", None)?;
    assert_eq!(work_status_dry, 200, "GET /v1/work failed: {work_body_dry}");
    assert_eq!(work_body_dry.get("work_total"), Some(&serde_json::json!(0)));

    // 2. POST /v1/config/reload enables autonomous_rollout_enabled + checkout + admit_to_fleet_work
    //    without restarting the Dispatcher.
    let (admit_reload_status, admit_reload_body) = client.request(
        "POST",
        "/v1/config/reload",
        Some(&serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": repo_dir.path().to_string_lossy(),
            "speculative_admission_mode": "admit_to_fleet_work"
        })),
    )?;
    assert_eq!(
        admit_reload_status, 200,
        "admit_to_fleet_work reload failed: {admit_reload_body}"
    );
    assert_eq!(
        admit_reload_body.pointer("/policy/speculative_admission_mode"),
        Some(&serde_json::json!("admit_to_fleet_work"))
    );

    // 3. Advance temp Git repo to commit2 -> Dispatcher::tick switches admission mode live,
    //    admits real speculative work into Service (visible via GET /v1/work), and deduplicates
    //    both immediate repeat ticks AND ring-cached revisions.
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
    let _ = dispatcher.tick(base_ms + 2_000)?;
    assert_eq!(
        dispatcher.speculative_admission_mode(),
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::AdmitToFleetWork
    );
    assert_eq!(dispatcher.last_speculative_rev(), Some(commit2));
    assert_eq!(dispatcher.rollout_state().work_tickets_admitted_total, 2);

    let (work_status_admit, work_body_admit) = client.request("GET", "/v1/work", None)?;
    assert_eq!(
        work_status_admit, 200,
        "GET /v1/work failed: {work_body_admit}"
    );
    assert_eq!(
        work_body_admit.get("work_total"),
        Some(&serde_json::json!(2)),
        "expected 2 multi-arch speculative work items admitted: {work_body_admit}"
    );
    let admitted_items = work_body_admit
        .get("ranked")
        .and_then(serde_json::Value::as_array)
        .ok_or("GET /v1/work missing ranked array")?;
    assert_eq!(admitted_items.len(), 2);
    assert!(admitted_items.iter().all(|item| {
        item.get("repository").and_then(serde_json::Value::as_str) == Some("onixcomputer/onix-core")
            && item
                .get("title")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|title| title.contains(commit2))
    }));
    assert!(admitted_items.iter().any(|item| {
        item.get("title")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|title| title.contains("x86_64-linux"))
    }));
    assert!(admitted_items.iter().any(|item| {
        item.get("title")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|title| title.contains("aarch64-linux"))
    }));

    // Second tick on the same head commit2 deduplicates cleanly with zero new work admitted.
    let _ = dispatcher.tick(base_ms + 3_000)?;
    assert_eq!(dispatcher.rollout_state().speculative_dedup_skips_total, 1);
    assert_eq!(dispatcher.rollout_state().work_tickets_admitted_total, 2);
    assert_eq!(
        dispatcher.rollout_state().work_tickets_dedup_skipped_total,
        2
    );
    let (work_status_repeat, work_body_repeat) = client.request("GET", "/v1/work", None)?;
    assert_eq!(work_status_repeat, 200);
    assert_eq!(
        work_body_repeat.get("work_total"),
        Some(&serde_json::json!(2))
    );

    // Advance to commit3 (admits 2 more -> total 4), then move HEAD back to commit2 so
    // last_speculative_rev differs and the 128-entry FIFO dedup ring blocks duplicate admission!
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit3}\n"))?;
    let _ = dispatcher.tick(base_ms + 4_000)?;
    assert_eq!(dispatcher.rollout_state().work_tickets_admitted_total, 4);
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit2}\n"))?;
    let _ = dispatcher.tick(base_ms + 5_000)?;
    assert_eq!(dispatcher.rollout_state().work_tickets_admitted_total, 4);
    assert_eq!(
        dispatcher.rollout_state().work_tickets_dedup_skipped_total,
        4
    );
    assert_eq!(dispatcher.rollout_state().dedup_ring_len(), 6);
    let (work_status_ring, work_body_ring) = client.request("GET", "/v1/work", None)?;
    assert_eq!(work_status_ring, 200);
    assert_eq!(
        work_body_ring.get("work_total"),
        Some(&serde_json::json!(4))
    );

    // 4. POST unhealthy WatchdogHealthProbe JSON (matching `canary-cutover-aspen2.nu --probe-only --json`)
    //    to POST /v1/fleet/watchdog-probe -> drain via rollout_loop -> canary promotion stays BLOCKED.
    let unhealthy_probe_val: serde_json::Value = serde_json::from_str(UNHEALTHY_ASPEN2_PROBE_JSON)?;
    let (unhealthy_post_status, unhealthy_post_body) = client.request(
        "POST",
        "/v1/fleet/watchdog-probe",
        Some(&unhealthy_probe_val),
    )?;
    assert_eq!(
        unhealthy_post_status, 200,
        "unhealthy watchdog probe POST failed: {unhealthy_post_body}"
    );
    assert_eq!(
        unhealthy_post_body.get("stored"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        unhealthy_post_body.pointer("/evaluation/action"),
        Some(&serde_json::json!("auto_rollback"))
    );

    let _ = dispatcher.tick(base_ms + 6_000)?;
    assert_eq!(
        dispatcher.rollout_state().watchdog_probes_evaluated_total,
        1
    );
    assert_eq!(dispatcher.rollout_state().watchdog_rollbacks_total, 1);
    assert_eq!(dispatcher.rollout_state().watchdog_advances_total, 0);
    assert_eq!(
        dispatcher
            .rollout_state()
            .recent_watchdog_evaluations
            .back()
            .map(|eval| (&eval.host, eval.action)),
        Some((
            &"aspen2".to_owned(),
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback
        ))
    );

    let (stored_unhealthy_status, stored_unhealthy_body) =
        client.request("GET", "/v1/fleet/watchdog-probes", None)?;
    assert_eq!(stored_unhealthy_status, 200);
    let drained_unhealthy_probe = stored_unhealthy_body
        .pointer("/probes/0/probe")
        .cloned()
        .ok_or("missing stored unhealthy probe")?;
    let blocked_canary_req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(500),
        "events": [
            { "start": { "event_fence": 500 } },
            { "fence_acquired": { "event_fence": 500 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 500,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            },
            {
                "watchdog_probe_reported": {
                    "event_fence": 500,
                    "wave_idx": 0,
                    "probe": drained_unhealthy_probe.clone(),
                    "policy": {
                        "max_probe_age_secs": 60,
                        "expected_generation_digest": ASPEN2_GEN_DIGEST,
                        "max_degraded_retries": 0
                    }
                }
            }
        ]
    });
    let (blocked_canary_status, blocked_canary_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&blocked_canary_req))?;
    assert_eq!(
        blocked_canary_status, 200,
        "blocked canary-plan failed: {blocked_canary_body}"
    );
    assert_eq!(
        blocked_canary_body.pointer("/state/aborted_and_rolled_back/failed_host"),
        Some(&serde_json::json!("aspen2")),
        "unhealthy probe must block canary promotion fail-closed: {blocked_canary_body}"
    );
    assert_eq!(
        blocked_canary_body.get("rollback_hosts"),
        Some(&serde_json::json!(["aspen2"]))
    );
    assert_eq!(
        blocked_canary_body.get("halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );
    let blocked_cmds = blocked_canary_body
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing commands in blocked canary response")?;
    assert!(
        !blocked_cmds.iter().any(|cmd| {
            cmd.pointer("/deploy_host/host")
                .and_then(serde_json::Value::as_str)
                == Some("aspen1")
        }),
        "wave1 aspen1 must NEVER receive DeployHost while aspen2 probe is unhealthy"
    );
    // Explicitly attempting AdvanceWave after the unhealthy probe is refused fail-closed (HTTP 400).
    let blocked_advance_req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(500),
        "events": [
            { "start": { "event_fence": 500 } },
            { "fence_acquired": { "event_fence": 500 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 500,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            },
            {
                "watchdog_probe_reported": {
                    "event_fence": 500,
                    "wave_idx": 0,
                    "probe": drained_unhealthy_probe,
                    "policy": {
                        "max_probe_age_secs": 60,
                        "expected_generation_digest": ASPEN2_GEN_DIGEST,
                        "max_degraded_retries": 0
                    }
                }
            },
            { "advance_wave": { "event_fence": 500 } }
        ]
    });
    let (blocked_adv_status, blocked_adv_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&blocked_advance_req))?;
    assert_eq!(
        blocked_adv_status, 400,
        "AdvanceWave after unhealthy probe must be rejected fail-closed: {blocked_adv_body}"
    );
    assert_eq!(
        blocked_adv_body.get("detail"),
        Some(&serde_json::json!("already_terminal"))
    );

    // 5. POST healthy WatchdogHealthProbe JSON to POST /v1/fleet/watchdog-probe -> drain via
    //    rollout_loop -> canary health gate PASSES and advances cleanly to wave1-aspen1!
    let healthy_probe_val: serde_json::Value = serde_json::from_str(HEALTHY_ASPEN2_PROBE_JSON)?;
    let (healthy_post_status, healthy_post_body) =
        client.request("POST", "/v1/fleet/watchdog-probe", Some(&healthy_probe_val))?;
    assert_eq!(
        healthy_post_status, 200,
        "healthy watchdog probe POST failed: {healthy_post_body}"
    );
    assert_eq!(
        healthy_post_body.get("stored"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        healthy_post_body.pointer("/evaluation/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );

    let _ = dispatcher.tick(base_ms + 7_000)?;
    assert_eq!(
        dispatcher.rollout_state().watchdog_probes_evaluated_total,
        2
    );
    assert_eq!(dispatcher.rollout_state().watchdog_rollbacks_total, 1);
    assert_eq!(dispatcher.rollout_state().watchdog_advances_total, 1);
    assert_eq!(
        dispatcher
            .rollout_state()
            .recent_watchdog_evaluations
            .back()
            .map(|eval| (&eval.host, eval.action)),
        Some((
            &"aspen2".to_owned(),
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave
        ))
    );

    let (stored_healthy_status, stored_healthy_body) =
        client.request("GET", "/v1/fleet/watchdog-probes", None)?;
    assert_eq!(stored_healthy_status, 200);
    let drained_healthy_probe = stored_healthy_body
        .pointer("/probes/0/probe")
        .cloned()
        .ok_or("missing stored healthy probe")?;
    let passing_canary_req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(501),
        "events": [
            { "start": { "event_fence": 501 } },
            { "fence_acquired": { "event_fence": 501 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 501,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            },
            {
                "watchdog_probe_reported": {
                    "event_fence": 501,
                    "wave_idx": 0,
                    "probe": drained_healthy_probe,
                    "policy": {
                        "max_probe_age_secs": 60,
                        "expected_generation_digest": ASPEN2_GEN_DIGEST,
                        "max_degraded_retries": 0
                    }
                }
            },
            { "advance_wave": { "event_fence": 501 } }
        ]
    });
    let (passing_canary_status, passing_canary_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&passing_canary_req))?;
    assert_eq!(
        passing_canary_status, 200,
        "passing canary-plan failed: {passing_canary_body}"
    );
    assert_eq!(
        passing_canary_body.pointer("/state/deploying_wave/wave_idx"),
        Some(&serde_json::json!(1)),
        "healthy probe must advance canary to wave1: {passing_canary_body}"
    );
    assert_eq!(
        passing_canary_body.get("rollback_hosts"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(
        passing_canary_body.get("halted_subsequent_waves"),
        Some(&serde_json::json!([]))
    );
    let passing_cmds = passing_canary_body
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing commands in passing canary response")?;
    assert!(
        passing_cmds.iter().any(|cmd| {
            cmd.pointer("/deploy_host/host")
                .and_then(serde_json::Value::as_str)
                == Some("aspen1")
        }),
        "wave1 aspen1 must receive DeployHost after healthy aspen2 watchdog gate passes: {passing_canary_body}"
    );
    Ok(())
}
