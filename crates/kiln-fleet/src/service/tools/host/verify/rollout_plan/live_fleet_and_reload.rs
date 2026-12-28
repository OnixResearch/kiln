//! Live fleet hydration, pause/fence gating, and config reload wiring tests.

use super::harness::*;

#[test]
fn http_and_mcp_speculative_plan_live_fleet_hydrates_builders_pauses_claims_and_iroh_endpoints()
-> TestResult {
    let fleet = spawn_multi_host_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;

    // Report live healthy status on aspen1, aspen2, britton-mac-pro, and britton-desktop.
    report_healthy_machine_status(&client, "britton-desktop", "deadbeef0123456789", 10)?;
    report_healthy_machine_status(&client, "aspen1", "deadbeef0123456789", 52)?;
    report_healthy_machine_status(&client, "aspen2", "deadbeef0123456789", 41)?;
    report_healthy_machine_status(&client, "britton-mac-pro", "deadbeef0123456789", 18)?;

    // Pause aspen1 via live Kiln HTTP endpoint.
    let (pause_status, pause_body) = client.request(
        "POST",
        "/v1/machines/aspen1/pause",
        Some(&serde_json::json!({ "reason": "kernel upgrade maintenance" })),
    )?;
    assert_eq!(pause_status, 200, "pause aspen1 failed: {pause_body}");

    // Fence britton-desktop with an active live whole-machine claim.
    let (claim_status, claim_body) = client.request(
        "POST",
        "/v1/claims",
        Some(&serde_json::json!({
            "scope": "britton-desktop system",
            "purpose": "onix-deploy britton-desktop",
            "tool": "onix-deploy",
            "session": "deploy-001",
            "lease_minutes": 15
        })),
    )?;
    assert_eq!(
        claim_status, 201,
        "claim britton-desktop failed: {claim_body}"
    );

    // Request speculative-plan with use_live_fleet: true and builders OMITTED!
    let live_req = serde_json::json!({
        "use_live_fleet": true,
        "commit": {
            "repo": "onixcomputer/onix-core",
            "change_id": "kvwllrqv",
            "commit_sha": "deadbeef0123456789",
            "affected_hosts": [
                {
                    "host": "britton-mac-pro",
                    "target_arch": "aarch64-linux",
                    "priority": 50
                },
                {
                    "host": "aspen2",
                    "target_arch": "x86_64-linux",
                    "priority": 100
                },
                {
                    "host": "aspen1",
                    "target_arch": "x86_64-linux",
                    "priority": 80
                }
            ]
        },
        "cached_closures": []
    });
    let (status, body) = client.request("POST", "/v1/fleet/speculative-plan", Some(&live_req))?;
    assert_eq!(status, 200, "live speculative-plan failed: {body}");
    assert_eq!(
        body.get("job_count").and_then(serde_json::Value::as_u64),
        Some(3)
    );
    assert_eq!(
        body.get("skipped_count")
            .and_then(serde_json::Value::as_u64),
        Some(0)
    );

    let jobs = body
        .get("jobs")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing jobs array")?;
    // Both x86_64 jobs (aspen2, aspen1) MUST route to aspen2 (since aspen1 is paused and britton-desktop is fenced!).
    for idx in [0usize, 1usize] {
        let job = jobs.get(idx).ok_or("missing x86_64 job")?;
        assert_eq!(
            job.get("assigned_builder")
                .and_then(serde_json::Value::as_str),
            Some("aspen2")
        );
        assert_eq!(
            job.get("builder_iroh_endpoint_id")
                .and_then(serde_json::Value::as_str),
            Some("2222222222222222222222222222222222222222222222222222222222222222")
        );
    }
    // aarch64 job routes to britton-mac-pro with its real 64-hex Iroh EndpointId.
    let arm_job = jobs.get(2).ok_or("missing aarch64 job")?;
    assert_eq!(
        arm_job
            .get("assigned_builder")
            .and_then(serde_json::Value::as_str),
        Some("britton-mac-pro")
    );
    assert_eq!(
        arm_job
            .get("builder_iroh_endpoint_id")
            .and_then(serde_json::Value::as_str),
        Some("3333333333333333333333333333333333333333333333333333333333333333")
    );

    // live_fleet audit summary reflects paused aspen1 and claim-fenced britton-desktop.
    let hydrated = body
        .pointer("/live_fleet/builders")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing live_fleet.builders")?;
    let aspen1_row = hydrated
        .iter()
        .find(|row| row.get("machine").and_then(serde_json::Value::as_str) == Some("aspen1"))
        .ok_or("missing aspen1 row")?;
    assert_eq!(aspen1_row.get("paused"), Some(&serde_json::json!(true)));
    assert_eq!(
        aspen1_row.get("schedulable"),
        Some(&serde_json::json!(false))
    );
    let desktop_row = hydrated
        .iter()
        .find(|row| {
            row.get("machine").and_then(serde_json::Value::as_str) == Some("britton-desktop")
        })
        .ok_or("missing britton-desktop row")?;
    assert_eq!(desktop_row.get("fenced"), Some(&serde_json::json!(true)));
    assert_eq!(
        desktop_row.get("schedulable"),
        Some(&serde_json::json!(false))
    );

    // MCP kiln_speculative_plan with use_live_fleet: true and builders omitted works end-to-end.
    let mut server = super::McpServer::new(
        crate::client::ApiClient::new(&fleet.url)?,
        Some("antigravity".to_owned()),
    );
    let mcp_resp = mcp_rpc(
        &mut server,
        10,
        "tools/call",
        serde_json::json!({
            "name": "kiln_speculative_plan",
            "arguments": live_req
        }),
    )?;
    assert_eq!(
        mcp_resp.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "MCP live speculative plan failed: {mcp_resp}"
    );
    assert_eq!(
        mcp_resp.pointer("/result/structuredContent/response/job_count"),
        Some(&serde_json::json!(3))
    );
    assert_eq!(
        mcp_resp.pointer("/result/structuredContent/response/live_fleet/hydrated_builder_count"),
        Some(&serde_json::json!(4))
    );
    Ok(())
}

#[test]
fn http_and_mcp_canary_plan_watchdog_probes_and_live_fleet_gating_fail_closed() -> TestResult {
    let fleet = spawn_multi_host_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;

    report_healthy_machine_status(&client, "aspen2", "deadbeef0123456789", 41)?;
    report_healthy_machine_status(&client, "aspen1", "deadbeef0123456789", 52)?;
    report_healthy_machine_status(&client, "britton-mac-pro", "deadbeef0123456789", 18)?;

    // Pause aspen1 so live fleet gating must block Wave 1 promotion fail-closed.
    let (pause_status, pause_body) = client.request(
        "POST",
        "/v1/machines/aspen1/pause",
        Some(&serde_json::json!({ "reason": "canary hold test" })),
    )?;
    assert_eq!(pause_status, 200, "pause aspen1 failed: {pause_body}");

    // 1. Healthy watchdog probe advances Wave 0 (aspen2) to Advancing(0).
    let healthy_probe_req = serde_json::json!({
        "plan": three_wave_canary_plan(100),
        "events": [
            { "start": { "event_fence": 100 } },
            { "fence_acquired": { "event_fence": 100 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 100,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            }
        ],
        "watchdog_probes": [
            {
                "host": "aspen2",
                "systemd_units_active": true,
                "failed_units": [],
                "creds_agent_healthy": true,
                "vault_unsealed": true,
                "tailscale_reachable": true,
                "generation_digest": "sha256:gen42",
                "probe_age_secs": 4
            }
        ],
        "watchdog_policy": {
            "max_probe_age_secs": 60,
            "expected_generation_digest": "sha256:gen42",
            "max_degraded_retries": 2
        }
    });
    let (ok_status, ok_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&healthy_probe_req))?;
    assert_eq!(ok_status, 200, "healthy watchdog probe failed: {ok_body}");
    assert_eq!(
        ok_body.pointer("/state/advancing/completed_wave"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        ok_body.pointer("/watchdog_evaluations/0/outcome"),
        Some(&serde_json::json!("healthy"))
    );
    assert_eq!(
        ok_body.pointer("/watchdog_evaluations/0/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );

    // 2. Stale / mismatched-digest watchdog probe triggers immediate AutoRollback to prev_gen!
    let bad_probe_req = serde_json::json!({
        "plan": three_wave_canary_plan(200),
        "events": [
            { "start": { "event_fence": 200 } },
            { "fence_acquired": { "event_fence": 200 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 200,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            }
        ],
        "watchdog_probes": [
            {
                "host": "aspen2",
                "systemd_units_active": true,
                "failed_units": [],
                "creds_agent_healthy": true,
                "vault_unsealed": true,
                "tailscale_reachable": true,
                "generation_digest": "sha256:stale-gen41",
                "probe_age_secs": 120
            }
        ],
        "watchdog_policy": {
            "max_probe_age_secs": 60,
            "expected_generation_digest": "sha256:gen42",
            "max_degraded_retries": 2
        }
    });
    let (rb_status, rb_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&bad_probe_req))?;
    assert_eq!(rb_status, 200, "watchdog rollback failed: {rb_body}");
    assert_eq!(
        rb_body.pointer("/watchdog_evaluations/0/outcome"),
        Some(&serde_json::json!("failed"))
    );
    assert_eq!(
        rb_body.pointer("/watchdog_evaluations/0/action"),
        Some(&serde_json::json!("auto_rollback"))
    );
    assert_eq!(
        rb_body.get("rollback_hosts"),
        Some(&serde_json::json!(["aspen2"]))
    );
    assert_eq!(
        rb_body.get("halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );

    // 3. use_live_fleet: true completes Wave 0 (aspen2 healthy) and blocks Wave 1 (aspen1 paused)
    //    fail-closed BEFORE deploying aspen1!
    let live_blocked_req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(300),
        "events": [
            { "start": { "event_fence": 300 } },
            { "fence_acquired": { "event_fence": 300 } },
            {
                "host_deploy_succeeded": {
                    "event_fence": 300,
                    "wave_idx": 0,
                    "host": "aspen2"
                }
            },
            {
                "watchdog_probe_reported": {
                    "event_fence": 300,
                    "wave_idx": 0,
                    "probe": {
                        "host": "aspen2",
                        "systemd_units_active": true,
                        "creds_agent_healthy": true,
                        "vault_unsealed": true,
                        "tailscale_reachable": true,
                        "generation_digest": "sha256:gen42",
                        "probe_age_secs": 3
                    },
                    "policy": {
                        "max_probe_age_secs": 60,
                        "expected_generation_digest": "sha256:gen42"
                    }
                }
            },
            { "advance_wave": { "event_fence": 300 } }
        ]
    });
    let (live_status, live_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&live_blocked_req))?;
    assert_eq!(live_status, 200, "live canary-plan failed: {live_body}");
    assert_eq!(
        live_body.pointer("/state/aborted_and_rolled_back/failed_wave"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        live_body.pointer("/state/aborted_and_rolled_back/failed_host"),
        Some(&serde_json::json!("aspen1"))
    );
    assert_eq!(
        live_body.get("rollback_hosts"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(
        live_body.get("halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );
    assert_eq!(
        live_body.pointer("/live_fleet/blocked_hosts"),
        Some(&serde_json::json!(["aspen1"]))
    );
    let live_cmds = live_body
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing commands")?;
    assert!(
        !live_cmds.iter().any(|cmd| {
            cmd.pointer("/deploy_host/host")
                .and_then(serde_json::Value::as_str)
                == Some("aspen1")
        }),
        "paused aspen1 must NEVER receive DeployHost: {live_body}"
    );

    // 4. MCP kiln_canary_plan forwards watchdog_probes, watchdog_policy, and use_live_fleet end-to-end.
    let mut server = super::McpServer::new(
        crate::client::ApiClient::new(&fleet.url)?,
        Some("antigravity".to_owned()),
    );
    let mcp_canary = mcp_rpc(
        &mut server,
        11,
        "tools/call",
        serde_json::json!({
            "name": "kiln_canary_plan",
            "arguments": live_blocked_req
        }),
    )?;
    assert_eq!(
        mcp_canary.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "MCP live canary plan failed: {mcp_canary}"
    );
    assert_eq!(
        mcp_canary.pointer("/result/structuredContent/response/live_fleet/blocked_hosts"),
        Some(&serde_json::json!(["aspen1"]))
    );
    Ok(())
}

#[test]
fn http_canary_plan_live_fleet_blocks_fenced_and_offline_hosts_fail_closed() -> TestResult {
    let fleet = spawn_multi_host_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;

    // Only report live status for aspen2 and aspen1; leave britton-mac-pro offline (no heartbeat)!
    report_healthy_machine_status(&client, "aspen2", "deadbeef0123456789", 41)?;
    report_healthy_machine_status(&client, "aspen1", "deadbeef0123456789", 52)?;

    // Acquire an active whole-machine Kiln claim fence on aspen2 system!
    let (claim_status, claim_body) = client.request(
        "POST",
        "/v1/claims",
        Some(&serde_json::json!({
            "scope": "aspen2 system",
            "purpose": "manual deploy in progress",
            "tool": "onix-deploy",
            "session": "deploy-fence-test",
            "lease_minutes": 15
        })),
    )?;
    assert_eq!(claim_status, 201, "claim aspen2 failed: {claim_body}");

    // Wave 0 promotion onto fenced aspen2 must halt fail-closed BEFORE emitting DeployHost(aspen2).
    let req = serde_json::json!({
        "use_live_fleet": true,
        "plan": three_wave_canary_plan(400),
        "events": [
            { "start": { "event_fence": 400 } },
            { "fence_acquired": { "event_fence": 400 } }
        ]
    });
    let (status, body) = client.request("POST", "/v1/fleet/canary-plan", Some(&req))?;
    assert_eq!(status, 200, "fenced canary-plan failed: {body}");
    assert_eq!(
        body.pointer("/state/aborted_and_rolled_back/failed_wave"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        body.pointer("/state/aborted_and_rolled_back/failed_host"),
        Some(&serde_json::json!("aspen2"))
    );
    assert_eq!(
        body.get("halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave0-canary-aspen2",
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );
    assert_eq!(body.get("rollback_hosts"), Some(&serde_json::json!([])));
    assert_eq!(
        body.pointer("/live_fleet/all_hosts_promotable"),
        Some(&serde_json::json!(false))
    );
    // Both fenced aspen2 and offline britton-mac-pro appear in live_fleet.blocked_hosts.
    assert_eq!(
        body.pointer("/live_fleet/blocked_hosts"),
        Some(&serde_json::json!(["aspen2", "britton-mac-pro"]))
    );
    let cmds = body
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing commands")?;
    assert!(
        !cmds.iter().any(|cmd| cmd.get("deploy_host").is_some()),
        "no DeployHost may be emitted when wave 0 host is fenced: {body}"
    );
    Ok(())
}

#[test]
fn http_and_mcp_config_reload_wire_autonomous_rollout_and_reject_invalid_checkout() -> TestResult {
    let fleet = spawn_loopback_fleet()?;
    let initial = fleet.service.live_policy_snapshot();
    assert!(!initial.autonomous_rollout_enabled);
    assert_eq!(initial.autonomous_rollout_checkout, None);
    assert_eq!(
        initial.speculative_admission_mode,
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    assert_eq!(initial.generation, 0);

    let client = crate::client::ApiClient::new(&fleet.url)?;

    // 1. Direct HTTP POST /v1/config/reload rejects relative, traversal, and NUL paths
    //    as well as invalid speculative_admission_mode values fail-closed (HTTP 400).
    for bad_checkout in ["", "relative/path", "/tmp/../etc", "/tmp/bad\0path"] {
        let (status, body) = client.request(
            "POST",
            "/v1/config/reload",
            Some(&serde_json::json!({
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": bad_checkout
            })),
        )?;
        assert_eq!(
            status, 400,
            "expected HTTP 400 for invalid checkout {bad_checkout:?}, got {status}: {body}"
        );
        let unchanged = fleet.service.live_policy_snapshot();
        assert_eq!(unchanged.generation, 0);
        assert!(!unchanged.autonomous_rollout_enabled);
        assert_eq!(unchanged.autonomous_rollout_checkout, None);
    }
    for bad_mode in [
        serde_json::json!(""),
        serde_json::json!("live"),
        serde_json::json!("AdmitToFleetWork"),
        serde_json::json!(true),
    ] {
        let (status, body) = client.request(
            "POST",
            "/v1/config/reload",
            Some(&serde_json::json!({
                "speculative_admission_mode": bad_mode
            })),
        )?;
        assert_eq!(
            status, 400,
            "expected HTTP 400 for invalid speculative_admission_mode {bad_mode:?}, got {status}: {body}"
        );
        let unchanged = fleet.service.live_policy_snapshot();
        assert_eq!(unchanged.generation, 0);
        assert_eq!(
            unchanged.speculative_admission_mode,
            kiln_fleet_core::live_policy::SpeculativeAdmissionMode::DryRunPlanOnly
        );
    }

    // 2. MCP tools/list exposes autonomous_rollout fields and speculative_admission_mode on kiln_config_reload.
    let mut server = super::McpServer::new(client, Some("antigravity".to_owned()));
    let listed = mcp_rpc(&mut server, 1, "tools/list", serde_json::json!({}))?;
    let reload_entry = listed
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .and_then(|tools| {
            tools.iter().find(|t| {
                t.get("name").and_then(serde_json::Value::as_str) == Some("kiln_config_reload")
            })
        })
        .ok_or("missing kiln_config_reload in MCP tools/list")?;
    assert!(
        reload_entry
            .pointer("/inputSchema/properties/autonomous_rollout_enabled")
            .is_some(),
        "kiln_config_reload schema missing autonomous_rollout_enabled"
    );
    assert!(
        reload_entry
            .pointer("/inputSchema/properties/autonomous_rollout_checkout")
            .is_some(),
        "kiln_config_reload schema missing autonomous_rollout_checkout"
    );
    assert_eq!(
        reload_entry.pointer("/inputSchema/properties/speculative_admission_mode/enum"),
        Some(&serde_json::json!([
            "dry_run_plan_only",
            "admit_to_fleet_work"
        ]))
    );

    // 3. MCP kiln_config_reload enables rollout with a valid absolute checkout path and admit mode.
    let enable_call = mcp_rpc(
        &mut server,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_config_reload",
            "arguments": {
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": "/var/lib/kiln/onix-core",
                "speculative_admission_mode": "admit_to_fleet_work"
            }
        }),
    )?;
    assert_eq!(
        enable_call.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "kiln_config_reload enable failed: {enable_call}"
    );
    assert_eq!(
        enable_call.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(200))
    );
    assert_eq!(
        enable_call.pointer("/result/structuredContent/response/policy/autonomous_rollout_enabled"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        enable_call
            .pointer("/result/structuredContent/response/policy/autonomous_rollout_checkout"),
        Some(&serde_json::json!("/var/lib/kiln/onix-core"))
    );
    assert_eq!(
        enable_call.pointer("/result/structuredContent/response/policy/speculative_admission_mode"),
        Some(&serde_json::json!("admit_to_fleet_work"))
    );
    let after_enable = fleet.service.live_policy_snapshot();
    assert_eq!(after_enable.generation, 1);
    assert!(after_enable.autonomous_rollout_enabled);
    assert_eq!(
        after_enable.autonomous_rollout_checkout.as_deref(),
        Some("/var/lib/kiln/onix-core")
    );
    assert_eq!(
        after_enable.speculative_admission_mode,
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::AdmitToFleetWork
    );

    // 4. MCP kiln_config_reload can disable rollout, clear checkout back to null, and restore dry-run mode.
    let disable_call = mcp_rpc(
        &mut server,
        3,
        "tools/call",
        serde_json::json!({
            "name": "kiln_config_reload",
            "arguments": {
                "autonomous_rollout_enabled": false,
                "autonomous_rollout_checkout": null,
                "speculative_admission_mode": "dry_run_plan_only"
            }
        }),
    )?;
    assert_eq!(
        disable_call.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "kiln_config_reload disable failed: {disable_call}"
    );
    let after_disable = fleet.service.live_policy_snapshot();
    assert_eq!(after_disable.generation, 2);
    assert!(!after_disable.autonomous_rollout_enabled);
    assert_eq!(after_disable.autonomous_rollout_checkout, None);
    assert_eq!(
        after_disable.speculative_admission_mode,
        kiln_fleet_core::live_policy::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    Ok(())
}
