//! Cursor streaming gap detection, Rising Tide preflight gate, watchdog leader fence, and Ban 5 negative-deny gate tests.

use super::harness::*;

#[test]
fn rollout_status_since_seq_cursor_streaming_gap_detection_and_fail_closed_http_mcp_e2e()
-> TestResult {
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

    // 1. MCP tools/list exposes optional integer `since_seq` cursor on `kiln_rollout_status`.
    let listed = mcp_rpc(&mut mcp, 1, "tools/list", serde_json::json!({}))?;
    let status_tool = listed
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .and_then(|tools| {
            tools.iter().find(|t| {
                t.get("name").and_then(serde_json::Value::as_str) == Some("kiln_rollout_status")
            })
        })
        .ok_or("missing kiln_rollout_status in MCP tools/list")?;
    assert_eq!(
        status_tool.pointer("/inputSchema/properties/since_seq/type"),
        Some(&serde_json::json!("integer"))
    );
    assert_eq!(
        status_tool.pointer("/inputSchema/properties/since_seq/minimum"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        status_tool.pointer("/inputSchema/additionalProperties"),
        Some(&serde_json::json!(false))
    );

    // 2. Drive 5 real transitions (seq 1..=5) through Dispatcher::tick + HTTP.
    let mut dispatcher = crate::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    let commit1 = "cccccccccccccccccccccccccccccccccccccccc";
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

    // Tick 1 -> seq 1 (policy_mode_synced), seq 2 (vcs_head_observed), seq 3 (speculative_work_admitted).
    let _ = dispatcher.tick(base_ms + 1_000)?;

    // Tick 2 -> seq 4 (watchdog_canary_rolled_back).
    let unhealthy_probe: serde_json::Value = serde_json::from_str(UNHEALTHY_ASPEN2_PROBE_JSON)?;
    let (probe1_status, _) =
        client.request("POST", "/v1/fleet/watchdog-probe", Some(&unhealthy_probe))?;
    assert_eq!(probe1_status, 200);
    let _ = dispatcher.tick(base_ms + 2_000)?;

    // Tick 3 -> seq 5 (watchdog_canary_advanced).
    let healthy_probe: serde_json::Value = serde_json::from_str(HEALTHY_ASPEN2_PROBE_JSON)?;
    let (probe2_status, _) =
        client.request("POST", "/v1/fleet/watchdog-probe", Some(&healthy_probe))?;
    assert_eq!(probe2_status, 200);
    let _ = dispatcher.tick(base_ms + 3_000)?;

    let extract_seqs = |body: &serde_json::Value| -> Vec<u64> {
        body.pointer("/loop_state/recent_transitions")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("seq").and_then(serde_json::Value::as_u64))
                    .collect()
            })
            .unwrap_or_default()
    };

    // 3. Omitting `since_seq` returns all 5 events and omits cursor metadata (100% backwards-compatible).
    let (unfiltered_status, unfiltered_body) = client.rollout_status()?;
    assert_eq!(unfiltered_status, 200);
    assert_eq!(extract_seqs(&unfiltered_body), vec![1, 2, 3, 4, 5]);
    assert!(
        unfiltered_body
            .pointer("/loop_state/filtered_since_seq")
            .is_none()
    );
    assert!(
        unfiltered_body
            .pointer("/loop_state/cursor_gap_detected")
            .is_none()
    );

    let mcp_unfiltered = mcp_rpc(
        &mut mcp,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_rollout_status",
            "arguments": {}
        }),
    )?;
    assert_eq!(
        mcp_unfiltered.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let mcp_unfiltered_body = mcp_unfiltered
        .pointer("/result/structuredContent/response")
        .ok_or("missing MCP unfiltered response")?;
    assert_eq!(extract_seqs(mcp_unfiltered_body), vec![1, 2, 3, 4, 5]);
    assert!(
        mcp_unfiltered_body
            .pointer("/loop_state/filtered_since_seq")
            .is_none()
    );
    assert!(
        mcp_unfiltered_body
            .pointer("/loop_state/cursor_gap_detected")
            .is_none()
    );

    // 4. `since_seq=0` returns all 5 retained events with filtered_since_seq=0, cursor_gap_detected=false.
    let (since0_status, since0_body) = client.rollout_status_since(Some(0))?;
    assert_eq!(since0_status, 200);
    assert_eq!(extract_seqs(&since0_body), vec![1, 2, 3, 4, 5]);
    assert_eq!(
        since0_body.pointer("/loop_state/filtered_since_seq"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        since0_body.pointer("/loop_state/cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );

    // 5. `since_seq=2` returns ONLY seq 3, 4, 5 with filtered_since_seq=2, cursor_gap_detected=false
    //    on BOTH HTTP `ApiClient::rollout_status_since` AND MCP `kiln_rollout_status`.
    let (since2_status, since2_body) = client.rollout_status_since(Some(2))?;
    assert_eq!(since2_status, 200);
    let mcp_since2 = mcp_rpc(
        &mut mcp,
        3,
        "tools/call",
        serde_json::json!({
            "name": "kiln_rollout_status",
            "arguments": { "since_seq": 2 }
        }),
    )?;
    assert_eq!(
        mcp_since2.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let mcp_since2_body = mcp_since2
        .pointer("/result/structuredContent/response")
        .ok_or("missing MCP since_seq=2 response")?;

    for (label, body) in [("HTTP", &since2_body), ("MCP", mcp_since2_body)] {
        assert_eq!(
            body.pointer("/loop_state/transitions_total"),
            Some(&serde_json::json!(5)),
            "{label}: transitions_total mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/transition_ring_capacity"),
            Some(&serde_json::json!(64)),
            "{label}: transition_ring_capacity mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/filtered_since_seq"),
            Some(&serde_json::json!(2)),
            "{label}: filtered_since_seq mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/cursor_gap_detected"),
            Some(&serde_json::json!(false)),
            "{label}: cursor_gap_detected mismatch"
        );
        assert_eq!(
            extract_seqs(body),
            vec![3, 4, 5],
            "{label}: expected only seqs 3, 4, 5 in chronological order"
        );
    }

    // 6. `since_seq=5` returns [] with cursor_gap_detected=false on BOTH HTTP and MCP.
    let (since5_status, since5_body) = client.rollout_status_since(Some(5))?;
    assert_eq!(since5_status, 200);
    let mcp_since5 = mcp_rpc(
        &mut mcp,
        4,
        "tools/call",
        serde_json::json!({
            "name": "kiln_rollout_status",
            "arguments": { "since_seq": 5 }
        }),
    )?;
    assert_eq!(
        mcp_since5.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let mcp_since5_body = mcp_since5
        .pointer("/result/structuredContent/response")
        .ok_or("missing MCP since_seq=5 response")?;

    for (label, body) in [("HTTP", &since5_body), ("MCP", mcp_since5_body)] {
        assert_eq!(
            body.pointer("/loop_state/transitions_total"),
            Some(&serde_json::json!(5)),
            "{label}: transitions_total mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/filtered_since_seq"),
            Some(&serde_json::json!(5)),
            "{label}: filtered_since_seq mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/cursor_gap_detected"),
            Some(&serde_json::json!(false)),
            "{label}: cursor_gap_detected mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/recent_transitions"),
            Some(&serde_json::json!([])),
            "{label}: expected empty recent_transitions"
        );
    }

    // 7. Drive 75 more real transitions (total = 80, evicting seq 1..=16, retaining seq 17..=80).
    for step in 0..75_u64 {
        let (st, _) = client.request("POST", "/v1/fleet/watchdog-probe", Some(&healthy_probe))?;
        assert_eq!(st, 200);
        let _ = dispatcher.tick(base_ms + 10_000 + step * 100)?;
    }

    // `since_seq=5` after eviction -> cursor_gap_detected == Some(true), returns retained 17..=80!
    let expected_retained: Vec<u64> = (17..=80_u64).collect();
    let (gap_status, gap_body) = client.rollout_status_since(Some(5))?;
    assert_eq!(gap_status, 200);
    let mcp_gap = mcp_rpc(
        &mut mcp,
        5,
        "tools/call",
        serde_json::json!({
            "name": "kiln_rollout_status",
            "arguments": { "since_seq": 5 }
        }),
    )?;
    assert_eq!(
        mcp_gap.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let mcp_gap_body = mcp_gap
        .pointer("/result/structuredContent/response")
        .ok_or("missing MCP gap response")?;

    for (label, body) in [("HTTP", &gap_body), ("MCP", mcp_gap_body)] {
        assert_eq!(
            body.pointer("/loop_state/transitions_total"),
            Some(&serde_json::json!(80)),
            "{label}: transitions_total mismatch after 80 transitions"
        );
        assert_eq!(
            body.pointer("/loop_state/transition_ring_capacity"),
            Some(&serde_json::json!(64)),
            "{label}: transition_ring_capacity mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/filtered_since_seq"),
            Some(&serde_json::json!(5)),
            "{label}: filtered_since_seq mismatch"
        );
        assert_eq!(
            body.pointer("/loop_state/cursor_gap_detected"),
            Some(&serde_json::json!(true)),
            "{label}: expected cursor_gap_detected=true after evicting seq 1..=16"
        );
        assert_eq!(
            extract_seqs(body),
            expected_retained,
            "{label}: expected retained seq 17..=80"
        );
    }

    // Contiguous cursor `since_seq=16` (oldest retained is 17) -> cursor_gap_detected == false!
    let (contig_status, contig_body) = client.rollout_status_since(Some(16))?;
    assert_eq!(contig_status, 200);
    assert_eq!(
        contig_body.pointer("/loop_state/cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(extract_seqs(&contig_body), expected_retained);

    // Tail cursor `since_seq=78` -> cursor_gap_detected == false, returns only [79, 80].
    let (tail_status, tail_body) = client.rollout_status_since(Some(78))?;
    assert_eq!(tail_status, 200);
    assert_eq!(
        tail_body.pointer("/loop_state/cursor_gap_detected"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(extract_seqs(&tail_body), vec![79, 80]);

    // 8. Invalid query strings fail closed with HTTP 400 `fleet_query`.
    for bad_query in [
        "since_seq=notanumber",
        "since_seq=-1",
        "since_seq=+5",
        "since_seq=",
        "since_seq=1&since_seq=2",
        "since_seq=1&extra=2",
        "unknown=1",
        "",
    ] {
        let (status, body) = client.request(
            "GET",
            &format!("/v1/fleet/rollout/status?{bad_query}"),
            None,
        )?;
        assert_eq!(
            status, 400,
            "expected HTTP 400 for query `?{bad_query}`, got {status}: {body}"
        );
        assert_eq!(
            body.get("code"),
            Some(&serde_json::json!("fleet_query")),
            "expected fleet_query error code for `?{bad_query}`: {body}"
        );
    }
    Ok(())
}

#[test]
fn http_and_mcp_canary_plan_enforce_rising_tide_preflight_gate_fail_closed() -> TestResult {
    let fleet = spawn_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let gen_a = "a".repeat(64);
    let r1 = "1".repeat(64);
    let r2 = "2".repeat(64);

    // 1. HTTP POST /v1/fleet/canary-plan denies synthetic substitution with 409 Conflict.
    let denied_req = serde_json::json!({
        "plan": three_wave_canary_plan(700),
        "events": happy_canary_events(700),
        "rising_tide_policy": {
            "required_classes": ["deterministic_chaoscontrol_vm", "cross_host_live"],
            "expected_generation_blake3": gen_a,
            "allow_hardware_break_glass": false
        },
        "rising_tide_receipts": [
            {
                "receipt_blake3": r1,
                "generation_blake3": gen_a,
                "verification_class": "loopback_unit",
                "verdict": "pass",
                "non_claims": ["Loopback only."]
            }
        ]
    });
    let (denied_status, denied_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&denied_req))?;
    assert_eq!(
        denied_status, 409,
        "expected HTTP 409 on rising-tide denial: {denied_body}"
    );
    assert_eq!(
        denied_body.get("code"),
        Some(&serde_json::json!("fleet_canary_rising_tide_denied"))
    );
    assert_eq!(
        denied_body.pointer("/rising_tide_gate/decision"),
        Some(&serde_json::json!("deny"))
    );

    // 2. HTTP POST /v1/fleet/canary-plan allows when required classes pass with non-empty non_claims.
    let allowed_req = serde_json::json!({
        "plan": three_wave_canary_plan(701),
        "events": happy_canary_events(701),
        "rising_tide_policy": {
            "required_classes": ["deterministic_chaoscontrol_vm", "cross_host_live"],
            "expected_generation_blake3": gen_a,
            "allow_hardware_break_glass": false
        },
        "rising_tide_receipts": [
            {
                "receipt_blake3": r1,
                "generation_blake3": gen_a,
                "verification_class": "deterministic_chaoscontrol_vm",
                "verdict": "pass",
                "non_claims": ["ChaosControl VM scope only."]
            },
            {
                "receipt_blake3": r2,
                "generation_blake3": gen_a,
                "verification_class": "cross_host_live",
                "verdict": "pass",
                "non_claims": ["Direct-LAN /onix/rescue/1 probe scope only."]
            }
        ]
    });
    let (ok_status, ok_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&allowed_req))?;
    assert_eq!(
        ok_status, 200,
        "expected HTTP 200 on allowed rising-tide gate: {ok_body}"
    );
    assert_eq!(ok_body.get("state"), Some(&serde_json::json!("completed")));
    assert_eq!(
        ok_body.pointer("/rising_tide_gate/decision"),
        Some(&serde_json::json!("allow"))
    );

    // 3. MCP kiln_canary_plan surfaces rising-tide denial as isError: true with HTTP 409.
    let mut server = super::McpServer::new(client, Some("antigravity".to_owned()));
    let mcp_denied = mcp_rpc(
        &mut server,
        70,
        "tools/call",
        serde_json::json!({
            "name": "kiln_canary_plan",
            "arguments": denied_req
        }),
    )?;
    assert_eq!(
        mcp_denied.pointer("/result/isError"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        mcp_denied.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(409))
    );
    assert_eq!(
        mcp_denied.pointer("/result/structuredContent/response/code"),
        Some(&serde_json::json!("fleet_canary_rising_tide_denied"))
    );

    let mcp_allowed = mcp_rpc(
        &mut server,
        71,
        "tools/call",
        serde_json::json!({
            "name": "kiln_canary_plan",
            "arguments": allowed_req
        }),
    )?;
    assert_eq!(
        mcp_allowed.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "MCP rising-tide allowed plan failed: {mcp_allowed}"
    );
    assert_eq!(
        mcp_allowed.pointer("/result/structuredContent/response/rising_tide_gate/decision"),
        Some(&serde_json::json!("allow"))
    );
    Ok(())
}

#[test]
fn watchdog_probe_enforces_leader_fence_peer_host_identity_and_policy_override_denial() -> TestResult
{
    const ASPEN2_GEN_DIGEST: &str =
        "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2";
    let now_ms = 1_770_000_000_000_u64;
    let fleet = spawn_loopback_fleet()?;

    let probe_for = |host: &str| {
        serde_json::json!({
            "host": host,
            "systemd_units_active": true,
            "failed_units": [],
            "creds_agent_healthy": true,
            "vault_unsealed": true,
            "tailscale_reachable": true,
            "generation_digest": ASPEN2_GEN_DIGEST,
            "expected_generation_digest": ASPEN2_GEN_DIGEST,
            "probe_age_secs": 0,
            "max_probe_age_secs": 60
        })
    };

    // 1. Cross-host spoofing: non-operator peer `host-a` spoofing `probe.host = "host-b"` gets 403.
    let spoof_resp = fleet.service.route(
        "host-a",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            serde_json::to_vec(&probe_for("host-b"))?,
        ),
        now_ms,
    );
    assert_eq!(
        spoof_resp.status, 403,
        "peer spoofing another host's watchdog probe must be denied 403: {}",
        spoof_resp.body
    );
    assert_eq!(
        spoof_resp.body.get("code"),
        Some(&serde_json::json!("fleet_watchdog_probe_forbidden"))
    );
    assert!(
        fleet.service.latest_watchdog_probes().is_empty(),
        "spoofed probe must not be stored in the inbox"
    );

    // 2. Policy override denial: non-operator peer `host-a` reporting its own host
    //    with `policy: Some(...)` gets 403 and does not store anything.
    let policy_override_envelope = serde_json::json!({
        "probe": probe_for("host-a"),
        "policy": {
            "max_probe_age_secs": 999_999,
            "max_degraded_retries": 100
        }
    });
    let policy_resp = fleet.service.route(
        "host-a",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            serde_json::to_vec(&policy_override_envelope)?,
        ),
        now_ms + 10,
    );
    assert_eq!(
        policy_resp.status, 403,
        "non-operator peer supplying policy override must be denied 403: {}",
        policy_resp.body
    );
    assert_eq!(
        policy_resp.body.get("code"),
        Some(&serde_json::json!("fleet_watchdog_probe_policy_forbidden"))
    );
    assert!(
        fleet.service.latest_watchdog_probes().is_empty(),
        "policy-override probe must not be stored in the inbox"
    );

    // 3. Legitimate self-host probe from non-operator peer `host-a` without policy succeeds (200)
    //    and records `policy: None` so rollout_loop uses the leader's authoritative policy.
    let self_resp = fleet.service.route(
        "host-a",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            serde_json::to_vec(&probe_for("host-a"))?,
        ),
        now_ms + 20,
    );
    assert_eq!(
        self_resp.status, 200,
        "peer reporting its own host without policy override must succeed: {}",
        self_resp.body
    );
    let stored = fleet.service.latest_watchdog_probe_entries();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].probe.host, "host-a");
    assert!(
        stored[0].policy.is_none(),
        "peer-submitted probe must never persist a custom policy override"
    );

    // 4. Operator principal (`britton-desktop`) MAY report for another host and MAY supply policy.
    let operator_resp = fleet.service.route(
        "britton-desktop",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            serde_json::to_vec(&serde_json::json!({
                "probe": probe_for("host-b"),
                "policy": {
                    "max_probe_age_secs": 120,
                    "expected_generation_digest": ASPEN2_GEN_DIGEST,
                    "max_degraded_retries": 1
                }
            }))?,
        ),
        now_ms + 30,
    );
    assert_eq!(
        operator_resp.status, 200,
        "operator machine must be permitted to submit probes with explicit policy: {}",
        operator_resp.body
    );

    // 5. Follower leader-fencing: when a Raft follower receives POST /v1/fleet/watchdog-probe,
    //    it MUST NOT silently black-hole with 200; it must return 503 fleet_cluster_not_leader.
    let follower_fleet = spawn_loopback_fleet()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let listen_addr = listener.local_addr()?;
    let peer_b = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let peer_c = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let key = crate::orchestrate::plane::cluster::ClusterKey::derive(
        b"watchdog-probe-follower-fence-test-secret",
    )
    .map_err(|err| format!("derive cluster key: {err}"))?;
    let mut peers = std::collections::BTreeMap::new();
    peers.insert("node-b".to_owned(), peer_b);
    peers.insert("node-c".to_owned(), peer_c);
    let state_dir = follower_fleet._dir.path().join("raft-state");
    let settings =
        crate::orchestrate::plane::cluster::ClusterSettings::new("node-a", listen_addr, peers, key)
            .with_listener(listener)
            .with_state_dir(state_dir)
            .with_bootstrap(false);
    let cluster = std::sync::Arc::new(
        crate::orchestrate::plane::cluster::ClusterCoordinator::start_with_snapshotter(
            settings,
            follower_fleet.service.replica_applier(),
            follower_fleet.service.replica_snapshotter(),
        )
        .map_err(|err| format!("start follower cluster coordinator: {err}"))?,
    );
    follower_fleet
        .service
        .attach_cluster(std::sync::Arc::clone(&cluster));

    let follower_resp = follower_fleet.service.route(
        "host-a",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            serde_json::to_vec(&probe_for("host-a"))?,
        ),
        now_ms + 40,
    );
    assert_eq!(
        follower_resp.status, 503,
        "follower MUST reject POST /v1/fleet/watchdog-probe instead of black-holing 200: {}",
        follower_resp.body
    );
    assert_eq!(
        follower_resp.body.get("code"),
        Some(&serde_json::json!("fleet_cluster_not_leader"))
    );
    assert!(
        follower_fleet.service.latest_watchdog_probes().is_empty(),
        "follower must not record a watchdog probe into its local inbox"
    );
    let _ = cluster.shutdown();
    Ok(())
}

#[test]
fn ban5_promotion_requires_production_entrypoint_negative_deny_tests_fail_closed() -> TestResult {
    use kiln_review_core::merge_train::vein_gate::{
        NEGATIVE_DENY_RECEIPT_SCHEMA_V1, NegativeDenyPromotionDenial, NegativeDenyPromotionPolicy,
        NegativeDenyTestEvidenceV1, ObservedGateVerdict, SecurityGateEntrypointKind,
        SecurityGateNegativeDenyReceiptV1, evaluate_security_gate_negative_deny_promotion,
    };

    // 1. Exercise real production HTTP & MCP promotion entrypoints with adversarial inputs
    //    and assert fail-closed DENY verdicts (409 Conflict / isError: true).
    let fleet = spawn_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let gen_a = "a".repeat(64);
    let upper_receipt = "A".repeat(64);

    let adversarial_upper_req = serde_json::json!({
        "plan": three_wave_canary_plan(800),
        "events": happy_canary_events(800),
        "rising_tide_policy": {
            "required_classes": ["deterministic_chaoscontrol_vm", "cross_host_live"],
            "expected_generation_blake3": gen_a,
            "allow_hardware_break_glass": false
        },
        "rising_tide_receipts": [{
            "receipt_blake3": upper_receipt,
            "generation_blake3": gen_a,
            "verification_class": "cross_host_live",
            "verdict": "pass",
            "non_claims": ["Uppercase hex spoof."]
        }]
    });
    let (http_status, http_body) = client.request(
        "POST",
        "/v1/fleet/canary-plan",
        Some(&adversarial_upper_req),
    )?;
    assert_eq!(
        http_status, 409,
        "HTTP promotion entrypoint must deny uppercase hex receipt fail-closed: {http_body}"
    );
    assert_eq!(
        http_body.get("code"),
        Some(&serde_json::json!("fleet_canary_rising_tide_denied"))
    );

    let mut mcp = super::McpServer::new(client, Some("antigravity".to_owned()));
    let mcp_denied = mcp_rpc(
        &mut mcp,
        801,
        "tools/call",
        serde_json::json!({
            "name": "kiln_canary_plan",
            "arguments": adversarial_upper_req
        }),
    )?;
    assert_eq!(
        mcp_denied.pointer("/result/isError"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        mcp_denied.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(409))
    );

    // 2. Verify Ban 5 promotion policy accepts a verified production-entrypoint negative DENY receipt
    //    and binds its digest into the promotion decision.
    let policy = NegativeDenyPromotionPolicy::strict_default();
    let head_sha = "c".repeat(64);
    let receipt_digest = "d".repeat(64);
    let changed = vec![
        "crates/kiln-fleet-core/src/rising_tide_gate.rs".to_owned(),
        "crates/kiln-fleet/src/service/tools/host/verify/rollout_plan.rs".to_owned(),
    ];

    let passing_receipt = SecurityGateNegativeDenyReceiptV1 {
        schema: NEGATIVE_DENY_RECEIPT_SCHEMA_V1.to_owned(),
        receipt_blake3: receipt_digest.clone(),
        head_sha: head_sha.clone(),
        evidence: vec![
            NegativeDenyTestEvidenceV1 {
                gate_path: "crates/kiln-fleet-core/src/rising_tide_gate.rs".to_owned(),
                test_name:
                    "ban5_promotion_requires_production_entrypoint_negative_deny_tests_fail_closed"
                        .to_owned(),
                entrypoint_kind: SecurityGateEntrypointKind::HttpRouter,
                entrypoint_symbol: "POST /v1/fleet/canary-plan".to_owned(),
                adversarial_input_summary: "uppercase BLAKE3 receipt rejected with HTTP 409"
                    .to_owned(),
                observed_verdict: ObservedGateVerdict::Deny,
                passed: true,
            },
            NegativeDenyTestEvidenceV1 {
                gate_path: "crates/kiln-fleet/src/service/tools/host/verify/rollout_plan.rs"
                    .to_owned(),
                test_name:
                    "ban5_promotion_requires_production_entrypoint_negative_deny_tests_fail_closed"
                        .to_owned(),
                entrypoint_kind: SecurityGateEntrypointKind::McpRouter,
                entrypoint_symbol: "tools/call kiln_canary_plan".to_owned(),
                adversarial_input_summary: "uppercase BLAKE3 receipt rejected with isError=true"
                    .to_owned(),
                observed_verdict: ObservedGateVerdict::Deny,
                passed: true,
            },
        ],
    };
    let admitted = evaluate_security_gate_negative_deny_promotion(
        &policy,
        &head_sha,
        &changed,
        &[passing_receipt],
    );
    assert!(
        admitted.eligible,
        "expected Ban 5 promotion gate to allow verified production-entrypoint negative DENY receipt: {:?}",
        admitted.denials
    );
    assert_eq!(admitted.bound_receipt_digests, vec![receipt_digest.clone()]);

    // 3. Helper-only unit test suite MUST be denied fail-closed before promotion.
    let helper_only = SecurityGateNegativeDenyReceiptV1 {
        schema: NEGATIVE_DENY_RECEIPT_SCHEMA_V1.to_owned(),
        receipt_blake3: receipt_digest.clone(),
        head_sha: head_sha.clone(),
        evidence: vec![NegativeDenyTestEvidenceV1 {
            gate_path: "crates/kiln-fleet-core/src/rising_tide_gate.rs".to_owned(),
            test_name: "unit_helper_only".to_owned(),
            entrypoint_kind: SecurityGateEntrypointKind::HelperUnitOnly,
            entrypoint_symbol: "validate_policy".to_owned(),
            adversarial_input_summary: "helper only".to_owned(),
            observed_verdict: ObservedGateVerdict::Deny,
            passed: true,
        }],
    };
    let denied_helper = evaluate_security_gate_negative_deny_promotion(
        &policy,
        &head_sha,
        &changed,
        &[helper_only],
    );
    assert!(!denied_helper.eligible);
    assert!(denied_helper.denials.iter().any(|d| matches!(
        d,
        NegativeDenyPromotionDenial::HelperOnlyTestRejected { test_name, .. }
            if test_name == "unit_helper_only"
    )));

    // 4. Positive-only ALLOW suite MUST be denied fail-closed before promotion.
    let positive_only = SecurityGateNegativeDenyReceiptV1 {
        schema: NEGATIVE_DENY_RECEIPT_SCHEMA_V1.to_owned(),
        receipt_blake3: receipt_digest,
        head_sha: head_sha.clone(),
        evidence: vec![NegativeDenyTestEvidenceV1 {
            gate_path: "crates/kiln-fleet-core/src/rising_tide_gate.rs".to_owned(),
            test_name: "happy_path_only".to_owned(),
            entrypoint_kind: SecurityGateEntrypointKind::HttpRouter,
            entrypoint_symbol: "POST /v1/fleet/canary-plan".to_owned(),
            adversarial_input_summary: "none".to_owned(),
            observed_verdict: ObservedGateVerdict::Allow,
            passed: true,
        }],
    };
    let denied_positive = evaluate_security_gate_negative_deny_promotion(
        &policy,
        &head_sha,
        &changed,
        &[positive_only],
    );
    assert!(!denied_positive.eligible);
    assert!(denied_positive.denials.iter().any(|d| matches!(
        d,
        NegativeDenyPromotionDenial::PositiveOnlyTestRejected { test_name, .. }
            if test_name == "happy_path_only"
    )));

    Ok(())
}
