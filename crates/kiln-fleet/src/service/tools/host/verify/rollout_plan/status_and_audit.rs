//! Unified rollout status and transition audit ring E2E tests.

use super::harness::*;

#[test]
fn unified_rollout_status_http_mcp_client_and_rbac_end_to_end() -> TestResult {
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
    let base_ms = crate::log::now_ms();
    let fleet = spawn_e2e_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let mut mcp = super::McpServer::new(client.clone(), Some("antigravity".to_owned()));

    // 1. MCP tools/list advertises `kiln_rollout_status` with read-only annotations.
    let listed = mcp_rpc(&mut mcp, 1, "tools/list", serde_json::json!({}))?;
    let tools = listed
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .ok_or("tools/list missing result.tools")?;
    let status_tool = tools
        .iter()
        .find(|t| t.get("name").and_then(serde_json::Value::as_str) == Some("kiln_rollout_status"))
        .ok_or("missing kiln_rollout_status in MCP tools/list")?;
    assert_eq!(
        status_tool.pointer("/annotations/readOnlyHint"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        status_tool.pointer("/annotations/destructiveHint"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        status_tool.pointer("/annotations/idempotentHint"),
        Some(&serde_json::json!(true))
    );

    // 2. Method & query fail-closed guards on /v1/fleet/rollout/status.
    let bad_method = fleet.service.route(
        "britton-desktop",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/rollout/status".to_owned(),
            None,
            b"{}".to_vec(),
        ),
        base_ms,
    );
    assert_eq!(bad_method.status, 405);

    let bad_query = fleet.service.route(
        "britton-desktop",
        &crate::http::Request::new(
            "GET".to_owned(),
            "/v1/fleet/rollout/status".to_owned(),
            Some("extra=1".to_owned()),
            Vec::new(),
        ),
        base_ms,
    );
    assert_eq!(bad_query.status, 400);

    // 3. Before any ticks: HTTP (`ApiClient::rollout_status`) and MCP (`kiln_rollout_status`)
    //    both return valid `"kiln.fleet-rollout-status.v1"` defaults.
    let (init_status, init_body) = client.rollout_status()?;
    assert_eq!(
        init_status, 200,
        "initial rollout_status failed: {init_body}"
    );
    assert_eq!(
        init_body.get("schema"),
        Some(&serde_json::json!("kiln.fleet-rollout-status.v1"))
    );
    assert_eq!(
        init_body.pointer("/policy/generation"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/policy/autonomous_rollout_enabled"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        init_body.pointer("/policy/autonomous_rollout_checkout"),
        Some(&serde_json::json!(null))
    );
    assert_eq!(
        init_body.pointer("/policy/speculative_admission_mode"),
        Some(&serde_json::json!("dry_run_plan_only"))
    );
    assert_eq!(
        init_body.pointer("/loop_state/ticks_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/last_tick_ms"),
        Some(&serde_json::json!(null))
    );
    assert_eq!(
        init_body.pointer("/loop_state/last_observed_head"),
        Some(&serde_json::json!(null))
    );
    assert_eq!(
        init_body.pointer("/loop_state/speculative_tickets_planned_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/speculative_tickets_admitted_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/speculative_tickets_deduped_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/dedup_ring_len"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/dedup_ring_capacity"),
        Some(&serde_json::json!(128))
    );
    assert_eq!(
        init_body.pointer("/loop_state/watchdog_probes_drained_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/watchdog_advances_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/watchdog_rollbacks_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/last_watchdog_outcome"),
        Some(&serde_json::json!(null))
    );
    assert_eq!(
        init_body.pointer("/loop_state/transitions_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/loop_state/transition_ring_capacity"),
        Some(&serde_json::json!(64))
    );
    assert_eq!(
        init_body.pointer("/loop_state/recent_transitions"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(
        init_body.pointer("/watchdog_inbox/count"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        init_body.pointer("/watchdog_inbox/max_hosts"),
        Some(&serde_json::json!(64))
    );
    assert_eq!(
        init_body.pointer("/fleet_summary/active_work_count"),
        Some(&serde_json::json!(0))
    );
    assert!(
        init_body
            .pointer("/fleet_summary/host_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            >= 3
    );

    // 4. RBAC & Auth:
    //    - `read_only` Bearer token is authorized on GET /v1/fleet/rollout/status (200).
    //    - invalid Bearer token is rejected (401).
    //    - unauthenticated unknown non-loopback peer is rejected (403).
    let (tok_status, tok_body) = client.request(
        "POST",
        "/v1/tokens",
        Some(&serde_json::json!({
            "label": "rollout-observer",
            "owner": "observer@onix.dev",
            "role": "read_only",
            "allowed_repos": ["*"],
            "ttl_secs": 3600
        })),
    )?;
    assert_eq!(tok_status, 201, "create read_only token failed: {tok_body}");
    let ro_token = tok_body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing plaintext read_only token")?
        .to_owned();

    let ro_client = crate::client::ApiClient::new(&fleet.url)?.with_bearer_token(Some(ro_token));
    let (ro_status, ro_body) = ro_client.rollout_status()?;
    assert_eq!(
        ro_status, 200,
        "read_only token must be authorized on GET /v1/fleet/rollout/status: {ro_body}"
    );
    assert_eq!(
        ro_body.get("schema"),
        Some(&serde_json::json!("kiln.fleet-rollout-status.v1"))
    );

    let bad_tok_client = crate::client::ApiClient::new(&fleet.url)?
        .with_bearer_token(Some("kiln_invalid_unauthenticated_token".to_owned()));
    let (bad_tok_status, _) = bad_tok_client.rollout_status()?;
    assert_eq!(
        bad_tok_status, 401,
        "invalid Bearer token must be rejected with 401"
    );

    let untrusted_peer: std::net::IpAddr = "198.51.100.42".parse()?;
    let peer_resp = fleet.service.handle(
        untrusted_peer,
        &crate::http::Request::new(
            "GET".to_owned(),
            "/v1/fleet/rollout/status".to_owned(),
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        peer_resp.status, 403,
        "unauthenticated non-loopback peer must be rejected: {}",
        peer_resp.body
    );

    // 5. Seed multi-arch builders, enable autonomous rollout + admit_to_fleet_work via
    //    POST /v1/config/reload, run a real VCS head tick + repeat dedup tick + watchdog
    //    probe ingestion/drain, and verify HTTP, ApiClient::rollout_status, and MCP
    //    kiln_rollout_status all reflect live state!
    let commit1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    report_healthy_machine_status(&client, "aspen1", commit1, 1)?;
    report_healthy_machine_status(&client, "aspen2", commit1, 1)?;
    report_healthy_machine_status(&client, "britton-mac-pro", commit1, 1)?;

    let checkout_dir = tempfile::tempdir()?;
    let git_dir = checkout_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;
    let checkout_str = checkout_dir.path().display().to_string();

    let (reload_status, reload_body) = client.request(
        "POST",
        "/v1/config/reload",
        Some(&serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": checkout_str,
            "speculative_admission_mode": "admit_to_fleet_work"
        })),
    )?;
    assert_eq!(reload_status, 200, "config reload failed: {reload_body}");

    let mut dispatcher = crate::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    let tick1_ms = base_ms + 1_000;
    let _ = dispatcher.tick(tick1_ms)?;

    let (after_tick1_status, after_tick1_body) = client.rollout_status()?;
    assert_eq!(after_tick1_status, 200);
    assert_eq!(
        after_tick1_body.pointer("/policy/generation"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        after_tick1_body.pointer("/policy/autonomous_rollout_enabled"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        after_tick1_body.pointer("/policy/autonomous_rollout_checkout"),
        Some(&serde_json::json!(checkout_str))
    );
    assert_eq!(
        after_tick1_body.pointer("/policy/speculative_admission_mode"),
        Some(&serde_json::json!("admit_to_fleet_work"))
    );
    assert_eq!(
        after_tick1_body.pointer("/loop_state/ticks_total"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        after_tick1_body.pointer("/loop_state/last_tick_ms"),
        Some(&serde_json::json!(tick1_ms))
    );
    assert_eq!(
        after_tick1_body.pointer("/loop_state/last_observed_head"),
        Some(&serde_json::json!(commit1))
    );
    assert_eq!(
        after_tick1_body.pointer("/loop_state/speculative_tickets_planned_total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        after_tick1_body.pointer("/loop_state/speculative_tickets_admitted_total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        after_tick1_body.pointer("/loop_state/speculative_tickets_deduped_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        after_tick1_body.pointer("/loop_state/dedup_ring_len"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        after_tick1_body.pointer("/fleet_summary/active_work_count"),
        Some(&serde_json::json!(2))
    );

    // Queue an unhealthy watchdog probe via POST /v1/fleet/watchdog-probe and verify
    // it appears immediately in `watchdog_inbox` BEFORE drain.
    let unhealthy_probe: serde_json::Value = serde_json::from_str(UNHEALTHY_ASPEN2_PROBE_JSON)?;
    let (probe1_status, _) =
        client.request("POST", "/v1/fleet/watchdog-probe", Some(&unhealthy_probe))?;
    assert_eq!(probe1_status, 200);

    let (queued_status, queued_body) = ro_client.rollout_status()?;
    assert_eq!(queued_status, 200);
    assert_eq!(
        queued_body.pointer("/watchdog_inbox/count"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        queued_body.pointer("/watchdog_inbox/probes/0/evaluation/action"),
        Some(&serde_json::json!("auto_rollback"))
    );
    assert_eq!(
        queued_body.pointer("/loop_state/watchdog_probes_drained_total"),
        Some(&serde_json::json!(0))
    );

    // Tick 2: same VCS head (dedups 2 tickets) + drains the unhealthy probe -> rollback outcome.
    let tick2_ms = base_ms + 2_000;
    let _ = dispatcher.tick(tick2_ms)?;
    let (after_tick2_status, after_tick2_body) = client.rollout_status()?;
    assert_eq!(after_tick2_status, 200);
    assert_eq!(
        after_tick2_body.pointer("/loop_state/ticks_total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        after_tick2_body.pointer("/loop_state/speculative_tickets_deduped_total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        after_tick2_body.pointer("/loop_state/watchdog_probes_drained_total"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        after_tick2_body.pointer("/loop_state/watchdog_rollbacks_total"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        after_tick2_body.pointer("/loop_state/watchdog_advances_total"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        after_tick2_body.pointer("/loop_state/last_watchdog_outcome"),
        Some(&serde_json::json!("failed"))
    );

    // Tick 3: ingest healthy watchdog probe and drain -> advance outcome; verify via MCP `kiln_rollout_status`.
    let healthy_probe: serde_json::Value = serde_json::from_str(HEALTHY_ASPEN2_PROBE_JSON)?;
    let (probe2_status, _) =
        client.request("POST", "/v1/fleet/watchdog-probe", Some(&healthy_probe))?;
    assert_eq!(probe2_status, 200);

    let tick3_ms = base_ms + 3_000;
    let _ = dispatcher.tick(tick3_ms)?;

    let mcp_call = mcp_rpc(
        &mut mcp,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_rollout_status",
            "arguments": {}
        }),
    )?;
    assert_eq!(
        mcp_call.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "MCP kiln_rollout_status failed: {mcp_call}"
    );
    let mcp_body = mcp_call
        .pointer("/result/structuredContent/response")
        .ok_or("MCP kiln_rollout_status missing structuredContent.response")?;
    let mcp_text = mcp_call
        .pointer("/result/content/0/text")
        .and_then(serde_json::Value::as_str)
        .ok_or("MCP kiln_rollout_status missing text content")?;
    let mcp_text_json: serde_json::Value = serde_json::from_str(mcp_text)?;
    assert_eq!(mcp_text_json.get("response"), Some(mcp_body));
    assert_eq!(
        mcp_body.get("schema"),
        Some(&serde_json::json!("kiln.fleet-rollout-status.v1"))
    );
    assert_eq!(
        mcp_body.pointer("/policy/generation"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/ticks_total"),
        Some(&serde_json::json!(3))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/last_tick_ms"),
        Some(&serde_json::json!(tick3_ms))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/last_observed_head"),
        Some(&serde_json::json!(commit1))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/speculative_tickets_planned_total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/speculative_tickets_admitted_total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/speculative_tickets_deduped_total"),
        Some(&serde_json::json!(4))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/dedup_ring_len"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/dedup_ring_capacity"),
        Some(&serde_json::json!(128))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/watchdog_probes_drained_total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/watchdog_rollbacks_total"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/watchdog_advances_total"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        mcp_body.pointer("/loop_state/last_watchdog_outcome"),
        Some(&serde_json::json!("healthy"))
    );
    assert_eq!(
        mcp_body.pointer("/watchdog_inbox/count"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        mcp_body.pointer("/watchdog_inbox/probes/0/evaluation/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );
    assert_eq!(
        mcp_body.pointer("/fleet_summary/active_work_count"),
        Some(&serde_json::json!(2))
    );
    Ok(())
}

#[test]
fn rollout_transition_audit_ring_http_mcp_and_client_end_to_end() -> TestResult {
    const UNHEALTHY_ASPEN2_PROBE_JSON: &str = r#"{
  "host": "aspen2",
  "systemd_units_active": false,
  "failed_units": ["onix-creds-agent.service"],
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

    let base_ms = crate::log::now_ms();
    let fleet = spawn_e2e_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let mut mcp = super::McpServer::new(client.clone(), Some("antigravity".to_owned()));

    // Start Dispatcher BEFORE policy hot-reload so `sync_from_live_policy` observes the
    // real live transition from generation 0 -> generation 1 (`PolicyModeSynced`).
    let mut dispatcher = crate::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    let commit1 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    report_healthy_machine_status(&client, "aspen1", commit1, 1)?;
    report_healthy_machine_status(&client, "aspen2", commit1, 1)?;
    report_healthy_machine_status(&client, "britton-mac-pro", commit1, 1)?;

    let checkout_dir = tempfile::tempdir()?;
    let git_dir = checkout_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads"))?;
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(git_dir.join("refs/heads/main"), format!("{commit1}\n"))?;
    let checkout_str = checkout_dir.path().display().to_string();

    // Hot-reload policy to enable autonomous rollout + real speculative work admission.
    let (reload_status, reload_body) = client.request(
        "POST",
        "/v1/config/reload",
        Some(&serde_json::json!({
            "autonomous_rollout_enabled": true,
            "autonomous_rollout_checkout": checkout_str,
            "speculative_admission_mode": "admit_to_fleet_work"
        })),
    )?;
    assert_eq!(reload_status, 200, "config reload failed: {reload_body}");

    // Tick 1: policy_mode_synced (seq 1) -> vcs_head_observed (seq 2) -> speculative_work_admitted (seq 3).
    let tick1_ms = base_ms + 1_000;
    let _ = dispatcher.tick(tick1_ms)?;

    // Idle/deduped ticks on the same commit must emit ZERO extra transitions.
    for offset in 1..=5_u64 {
        let _ = dispatcher.tick(tick1_ms + offset * 100)?;
    }

    // Ingest unhealthy watchdog probe on aspen2 and tick -> watchdog_canary_rolled_back (seq 4).
    let unhealthy_probe: serde_json::Value = serde_json::from_str(UNHEALTHY_ASPEN2_PROBE_JSON)?;
    let (probe1_status, _) =
        client.request("POST", "/v1/fleet/watchdog-probe", Some(&unhealthy_probe))?;
    assert_eq!(probe1_status, 200);
    let tick2_ms = base_ms + 2_000;
    let _ = dispatcher.tick(tick2_ms)?;

    // Ingest healthy watchdog probe on aspen2 and tick -> watchdog_canary_advanced (seq 5).
    let healthy_probe: serde_json::Value = serde_json::from_str(HEALTHY_ASPEN2_PROBE_JSON)?;
    let (probe2_status, _) =
        client.request("POST", "/v1/fleet/watchdog-probe", Some(&healthy_probe))?;
    assert_eq!(probe2_status, 200);
    let tick3_ms = base_ms + 3_000;
    let _ = dispatcher.tick(tick3_ms)?;

    // Verify exact transition audit ring via HTTP `ApiClient::rollout_status` AND MCP `kiln_rollout_status`.
    let (http_status, http_body) = client.rollout_status()?;
    assert_eq!(
        http_status, 200,
        "GET /v1/fleet/rollout/status failed: {http_body}"
    );

    let mcp_call = mcp_rpc(
        &mut mcp,
        10,
        "tools/call",
        serde_json::json!({
            "name": "kiln_rollout_status",
            "arguments": {}
        }),
    )?;
    assert_eq!(
        mcp_call.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "MCP kiln_rollout_status failed: {mcp_call}"
    );
    let mcp_body = mcp_call
        .pointer("/result/structuredContent/response")
        .ok_or("MCP kiln_rollout_status missing structuredContent.response")?;

    for (label, body) in [("HTTP", &http_body), ("MCP", mcp_body)] {
        assert_eq!(
            body.get("schema"),
            Some(&serde_json::json!("kiln.fleet-rollout-status.v1")),
            "{label}: unexpected schema"
        );
        assert_eq!(
            body.pointer("/loop_state/transitions_total"),
            Some(&serde_json::json!(5)),
            "{label}: unexpected transitions_total in {body}"
        );
        assert_eq!(
            body.pointer("/loop_state/transition_ring_capacity"),
            Some(&serde_json::json!(64)),
            "{label}: unexpected transition_ring_capacity"
        );
        let transitions = body
            .pointer("/loop_state/recent_transitions")
            .and_then(serde_json::Value::as_array)
            .ok_or("missing loop_state.recent_transitions array")?;
        assert_eq!(
            transitions.len(),
            5,
            "{label}: expected 5 transitions, got {transitions:?}"
        );

        struct ExpectedTransition<'a> {
            seq: u64,
            observed_ms: u64,
            kind: &'a str,
            host: Option<&'a str>,
            vcs_head: Option<&'a str>,
        }

        let expected = [
            ExpectedTransition {
                seq: 1,
                observed_ms: tick1_ms,
                kind: "policy_mode_synced",
                host: None,
                vcs_head: None,
            },
            ExpectedTransition {
                seq: 2,
                observed_ms: tick1_ms,
                kind: "vcs_head_observed",
                host: None,
                vcs_head: Some(commit1),
            },
            ExpectedTransition {
                seq: 3,
                observed_ms: tick1_ms,
                kind: "speculative_work_admitted",
                host: None,
                vcs_head: Some(commit1),
            },
            ExpectedTransition {
                seq: 4,
                observed_ms: tick2_ms,
                kind: "watchdog_canary_rolled_back",
                host: Some("aspen2"),
                vcs_head: None,
            },
            ExpectedTransition {
                seq: 5,
                observed_ms: tick3_ms,
                kind: "watchdog_canary_advanced",
                host: Some("aspen2"),
                vcs_head: None,
            },
        ];

        for (idx, exp) in expected.iter().enumerate() {
            let entry = transitions
                .get(idx)
                .ok_or_else(|| format!("{label}: missing transition at index {idx}"))?;
            assert_eq!(
                entry.get("seq").and_then(serde_json::Value::as_u64),
                Some(exp.seq),
                "{label}: seq mismatch at idx {idx}: {entry}"
            );
            assert_eq!(
                entry.get("observed_ms").and_then(serde_json::Value::as_u64),
                Some(exp.observed_ms),
                "{label}: observed_ms mismatch at idx {idx}: {entry}"
            );
            assert_eq!(
                entry.get("kind").and_then(serde_json::Value::as_str),
                Some(exp.kind),
                "{label}: kind mismatch at idx {idx}: {entry}"
            );
            assert_eq!(
                entry.get("host").and_then(serde_json::Value::as_str),
                exp.host,
                "{label}: host mismatch at idx {idx}: {entry}"
            );
            if exp.host.is_none() {
                assert!(
                    entry.get("host").is_none(),
                    "{label}: expected omitted host at idx {idx}: {entry}"
                );
            }
            assert_eq!(
                entry.get("vcs_head").and_then(serde_json::Value::as_str),
                exp.vcs_head,
                "{label}: vcs_head mismatch at idx {idx}: {entry}"
            );
            if exp.vcs_head.is_none() {
                assert!(
                    entry.get("vcs_head").is_none(),
                    "{label}: expected omitted vcs_head at idx {idx}: {entry}"
                );
            }
            let detail = entry
                .get("detail")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("{label}: missing detail at idx {idx}"))?;
            assert!(
                !detail.is_empty() && detail.len() <= 256,
                "{label}: detail out of bounds at idx {idx}: {detail:?}"
            );
        }
    }
    Ok(())
}
