//! End-to-end HTTP and MCP roundtrip tests for `POST /v1/fleet/speculative-plan`,
//! `POST /v1/fleet/canary-plan`, `kiln_speculative_plan`, and `kiln_canary_plan`.

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct LoopbackFleet {
    _dir: tempfile::TempDir,
    service: std::sync::Arc<crate::api::Service>,
    url: String,
}

fn spawn_loopback_fleet_with(repos: &[&str], multi_host: bool) -> TestResult<LoopbackFleet> {
    let dir = tempfile::tempdir()?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: repos.iter().map(|repo| (*repo).to_owned()).collect(),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    std::fs::write(
        dir.path().join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    let mut cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {},
        "operators": ["britton-desktop"],
        "tailscale": "/run/current-system/sw/bin/tailscale",
        "implementer": {
            "database": dir.path().join("implementer.sqlite"),
            "enrollment": dir.path().join("enrollment.json"),
        },
        "inventory": dir.path().join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
    });
    if multi_host && let Some(obj) = cfg_json.as_object_mut() {
        let ep_aspen1 = "1111111111111111111111111111111111111111111111111111111111111111";
        let ep_aspen2 = "2222222222222222222222222222222222222222222222222222222222222222";
        let ep_mac_pro = "3333333333333333333333333333333333333333333333333333333333333333";
        obj.insert(
            "peers".to_owned(),
            serde_json::json!({
                "aspen1.tail.ts.net": "aspen1",
                "aspen2.tail.ts.net": "aspen2",
                "britton-mac-pro.tail.ts.net": "britton-mac-pro"
            }),
        );
        obj.insert(
            "iroh_peers".to_owned(),
            serde_json::json!({
                ep_aspen1: "aspen1",
                ep_aspen2: "aspen2",
                ep_mac_pro: "britton-mac-pro"
            }),
        );
    }
    let parsed = crate::config::FleetConfig::from_json(&serde_json::to_vec(&cfg_json)?)?;
    let service = std::sync::Arc::new(crate::api::Service::new(parsed)?);
    let listeners = crate::server::bind(&["127.0.0.1:0".parse()?])?;
    let address = listeners
        .first()
        .ok_or("missing loopback listener")?
        .local_addr()?;
    let _threads = crate::server::spawn(listeners, &service)?;
    Ok(LoopbackFleet {
        _dir: dir,
        service,
        url: format!("http://{address}"),
    })
}

fn spawn_loopback_fleet() -> TestResult<LoopbackFleet> {
    spawn_loopback_fleet_with(&["onix/kiln"], false)
}

fn speculative_payload(cached_closures: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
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
                    "priority": 80,
                    "cas_publish_target": "iroh-cas://aspen-override"
                }
            ]
        },
        "builders": [
            {
                "machine": "aspen1",
                "arch": "x86_64-linux",
                "healthy": true,
                "paused": false,
                "active_slots": 1,
                "max_slots": 4,
                "iroh_endpoint_id": "iroh-aspen1"
            },
            {
                "machine": "aspen2",
                "arch": "x86_64-linux",
                "healthy": true,
                "paused": false,
                "active_slots": 0,
                "max_slots": 4,
                "iroh_endpoint_id": "iroh-aspen2"
            },
            {
                "machine": "britton-mac-pro",
                "arch": "aarch64-linux",
                "healthy": true,
                "paused": false,
                "active_slots": 0,
                "max_slots": 2,
                "iroh_endpoint_id": "iroh-mac-pro"
            }
        ],
        "cached_closures": cached_closures
    })
}

fn three_wave_canary_plan(fence_epoch: u64) -> serde_json::Value {
    let gates = serde_json::json!([
        "tailscale",
        "onix_creds_agent",
        "aspen_vault",
        "onix_watchdog"
    ]);
    serde_json::json!({
        "rollout_id": "rollout-wave28-fleet",
        "commit_sha": "deadbeef0123456789",
        "fence_epoch": fence_epoch,
        "waves": [
            {
                "name": "wave0-canary-aspen2",
                "hosts": [
                    {
                        "host": "aspen2",
                        "previous_generation": "/nix/var/nix/profiles/system-41-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 60_000
            },
            {
                "name": "wave1-aspen1",
                "hosts": [
                    {
                        "host": "aspen1",
                        "previous_generation": "/nix/var/nix/profiles/system-52-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 60_000
            },
            {
                "name": "wave2-britton-mac-pro",
                "hosts": [
                    {
                        "host": "britton-mac-pro",
                        "previous_generation": "/nix/var/nix/profiles/system-18-link"
                    }
                ],
                "required_health_gates": gates,
                "watchdog_timeout_ms": 90_000
            }
        ]
    })
}

fn wave_success_events(fence: u64, wave_idx: usize, host: &str) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "host_deploy_succeeded": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "tailscale",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "onix_creds_agent",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "aspen_vault",
                "healthy": true
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": wave_idx,
                "host": host,
                "gate": "onix_watchdog",
                "healthy": true
            }
        }),
        serde_json::json!({
            "advance_wave": {
                "event_fence": fence
            }
        }),
    ]
}

fn happy_canary_events(fence: u64) -> Vec<serde_json::Value> {
    let mut events = vec![
        serde_json::json!({ "start": { "event_fence": fence } }),
        serde_json::json!({ "fence_acquired": { "event_fence": fence } }),
    ];
    events.extend(wave_success_events(fence, 0, "aspen2"));
    events.extend(wave_success_events(fence, 1, "aspen1"));
    events.extend(wave_success_events(fence, 2, "britton-mac-pro"));
    events
}

fn canary_fail_events(fence: u64) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({ "start": { "event_fence": fence } }),
        serde_json::json!({ "fence_acquired": { "event_fence": fence } }),
        serde_json::json!({
            "host_deploy_succeeded": {
                "event_fence": fence,
                "wave_idx": 0,
                "host": "aspen2"
            }
        }),
        serde_json::json!({
            "health_check_reported": {
                "event_fence": fence,
                "wave_idx": 0,
                "host": "aspen2",
                "gate": "aspen_vault",
                "healthy": false
            }
        }),
    ]
}

fn mcp_rpc(
    server: &mut super::super::McpServer,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> TestResult<serde_json::Value> {
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string();
    let reply = server
        .handle_line(&line)
        .ok_or_else(|| format!("missing MCP reply for {method}"))?;
    Ok(serde_json::from_str(&reply)?)
}

#[test]
fn http_speculative_plan_routes_multi_arch_skips_cached_and_rejects_unknown_fields() -> TestResult {
    let fleet = spawn_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;

    let payload = speculative_payload(serde_json::json!([
        {
            "commit_sha": "deadbeef0123456789",
            "target_host": "aspen2"
        }
    ]));
    let (status, body) = client.request("POST", "/v1/fleet/speculative-plan", Some(&payload))?;
    assert_eq!(status, 200, "unexpected speculative-plan response: {body}");
    assert_eq!(
        body.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.fleet-speculative.v1")
    );
    assert_eq!(
        body.get("job_count").and_then(serde_json::Value::as_u64),
        Some(2)
    );
    assert_eq!(
        body.get("skipped_count")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );

    let jobs = body
        .get("jobs")
        .and_then(serde_json::Value::as_array)
        .ok_or("jobs array missing")?;
    assert_eq!(jobs.len(), 2);
    assert_eq!(
        jobs.first()
            .and_then(|j| j.get("target_host"))
            .and_then(serde_json::Value::as_str),
        Some("aspen1")
    );
    assert_eq!(
        jobs.first()
            .and_then(|j| j.get("target_arch"))
            .and_then(serde_json::Value::as_str),
        Some("x86_64-linux")
    );
    assert_eq!(
        jobs.first()
            .and_then(|j| j.get("assigned_builder"))
            .and_then(serde_json::Value::as_str),
        Some("aspen2")
    );
    assert_eq!(
        jobs.get(1)
            .and_then(|j| j.get("target_host"))
            .and_then(serde_json::Value::as_str),
        Some("britton-mac-pro")
    );
    assert_eq!(
        jobs.get(1)
            .and_then(|j| j.get("target_arch"))
            .and_then(serde_json::Value::as_str),
        Some("aarch64-linux")
    );
    assert_eq!(
        jobs.get(1)
            .and_then(|j| j.get("assigned_builder"))
            .and_then(serde_json::Value::as_str),
        Some("britton-mac-pro")
    );

    let skipped = body
        .get("skipped")
        .and_then(serde_json::Value::as_array)
        .ok_or("skipped array missing")?;
    assert_eq!(skipped.len(), 1);
    assert_eq!(
        skipped
            .first()
            .and_then(|s| s.get("target_host"))
            .and_then(serde_json::Value::as_str),
        Some("aspen2")
    );
    assert_eq!(
        skipped
            .first()
            .and_then(|s| s.pointer("/reason/already_cached/commit_sha"))
            .and_then(serde_json::Value::as_str),
        Some("deadbeef0123456789")
    );

    // Unknown top-level field must fail closed with 400 Bad Request.
    let mut bad = payload;
    if let Some(obj) = bad.as_object_mut() {
        obj.insert("unexpected_key".to_owned(), serde_json::json!(true));
    }
    let (bad_status, bad_body) =
        client.request("POST", "/v1/fleet/speculative-plan", Some(&bad))?;
    assert_eq!(bad_status, 400, "expected 400 on unknown field: {bad_body}");
    assert_eq!(
        bad_body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_speculative_input")
    );

    // Method not allowed on GET and query parameters rejected with 400.
    let (get_status, get_body) = client.request("GET", "/v1/fleet/speculative-plan", None)?;
    assert_eq!(get_status, 405, "expected 405 on GET: {get_body}");
    let (query_status, query_body) = client.request(
        "POST",
        "/v1/fleet/speculative-plan?foo=bar",
        Some(&speculative_payload(serde_json::json!([]))),
    )?;
    assert_eq!(query_status, 400, "expected 400 on query: {query_body}");
    assert_eq!(
        query_body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_query")
    );
    Ok(())
}

#[test]
fn http_canary_plan_handles_happy_path_canary_rollback_and_stale_fence() -> TestResult {
    let fleet = spawn_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;

    // 1. Happy-path 3-wave completion.
    let happy_body = serde_json::json!({
        "plan": three_wave_canary_plan(100),
        "events": happy_canary_events(100),
    });
    let (status, happy) = client.request("POST", "/v1/fleet/canary-plan", Some(&happy_body))?;
    assert_eq!(status, 200, "unexpected canary happy response: {happy}");
    assert_eq!(
        happy.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.fleet-canary.v1")
    );
    assert_eq!(
        happy.get("state").and_then(serde_json::Value::as_str),
        Some("completed")
    );
    assert_eq!(
        happy.get("completed_waves"),
        Some(&serde_json::json!([0, 1, 2]))
    );
    assert_eq!(
        happy.get("halted_subsequent_waves"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(happy.get("rollback_hosts"), Some(&serde_json::json!([])));

    // 2. Canary failure on aspen2 aborts, rolls back aspen2, and halts aspen1/britton-mac-pro.
    let fail_body = serde_json::json!({
        "plan": three_wave_canary_plan(200),
        "events": canary_fail_events(200),
    });
    let (fail_status, failed) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&fail_body))?;
    assert_eq!(
        fail_status, 200,
        "unexpected canary abort response: {failed}"
    );
    assert!(
        failed.pointer("/state/aborted_and_rolled_back").is_some(),
        "expected aborted_and_rolled_back state: {failed}"
    );
    assert_eq!(
        failed.get("rollback_hosts"),
        Some(&serde_json::json!(["aspen2"]))
    );
    assert_eq!(
        failed.get("halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );
    let commands = failed
        .get("commands")
        .and_then(serde_json::Value::as_array)
        .ok_or("commands array missing")?;
    assert!(commands.iter().any(|cmd| {
        cmd.pointer("/rollback_host/host")
            .and_then(serde_json::Value::as_str)
            == Some("aspen2")
    }));
    assert!(!commands.iter().any(|cmd| {
        matches!(
            cmd.pointer("/deploy_host/host")
                .and_then(serde_json::Value::as_str),
            Some("aspen1" | "britton-mac-pro")
        )
    }));

    // 3. Stale fence_epoch fails closed with 409 Conflict.
    let stale_body = serde_json::json!({
        "plan": three_wave_canary_plan(50),
        "events": [
            { "start": { "event_fence": 49 } }
        ]
    });
    let (stale_status, stale) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&stale_body))?;
    assert_eq!(stale_status, 409, "expected 409 on stale fence: {stale}");
    assert_eq!(
        stale.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_canary_stale_fence")
    );

    // 4. Invalid plan (empty waves) and unknown field fail closed with 400 Bad Request.
    let invalid_plan = serde_json::json!({
        "plan": {
            "rollout_id": "bad",
            "commit_sha": "abc123",
            "fence_epoch": 1,
            "waves": []
        }
    });
    let (inv_status, inv_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&invalid_plan))?;
    assert_eq!(inv_status, 400, "expected 400 on invalid plan: {inv_body}");
    assert_eq!(
        inv_body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_canary_invalid_plan")
    );

    let unknown_field = serde_json::json!({
        "plan": three_wave_canary_plan(50),
        "extra_field": 1
    });
    let (unk_status, unk_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&unknown_field))?;
    assert_eq!(unk_status, 400, "expected 400 on unknown field: {unk_body}");
    assert_eq!(
        unk_body.get("code").and_then(serde_json::Value::as_str),
        Some("fleet_canary_input")
    );
    Ok(())
}

#[test]
fn http_rollout_plan_endpoints_respect_auth_and_read_fleet_rbac() -> TestResult {
    let fleet = spawn_loopback_fleet()?;
    let now_ms = crate::log::now_ms();

    // Mint a ReadOnly API token through the operator machine.
    let token_resp = fleet.service.route(
        "britton-desktop",
        &crate::http::Request {
            method: "POST".to_owned(),
            path: "/v1/tokens".to_owned(),
            query: None,
            body: serde_json::json!({
                "label": "ro-planner",
                "role": "read_only"
            })
            .to_string()
            .into_bytes(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        now_ms,
    );
    assert_eq!(
        token_resp.status, 201,
        "token mint failed: {:?}",
        token_resp.body
    );
    let plaintext = token_resp
        .body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing minted plaintext token")?;

    // Valid ReadOnly bearer token is permitted on both planning endpoints (like scale-plan).
    let valid_spec_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/fleet/speculative-plan".to_owned(),
        query: None,
        body: speculative_payload(serde_json::json!([]))
            .to_string()
            .into_bytes(),
        headers: Vec::new(),
        authorization: Some(format!("Bearer {plaintext}")),
        if_none_match: None,
    };
    let spec_resp = fleet.service.route("aspen1", &valid_spec_req, now_ms);
    assert_eq!(
        spec_resp.status, 200,
        "ReadOnly token should be allowed: {:?}",
        spec_resp.body
    );

    let valid_canary_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/fleet/canary-plan".to_owned(),
        query: None,
        body: serde_json::json!({
            "plan": three_wave_canary_plan(10),
            "events": []
        })
        .to_string()
        .into_bytes(),
        headers: Vec::new(),
        authorization: Some(format!("Bearer {plaintext}")),
        if_none_match: None,
    };
    let canary_resp = fleet.service.route("aspen1", &valid_canary_req, now_ms);
    assert_eq!(
        canary_resp.status, 200,
        "ReadOnly token should be allowed on canary-plan: {:?}",
        canary_resp.body
    );

    // Invalid bearer token is rejected fail-closed with 401 Unauthorized.
    let bad_auth_req = crate::http::Request {
        method: "POST".to_owned(),
        path: "/v1/fleet/speculative-plan".to_owned(),
        query: None,
        body: speculative_payload(serde_json::json!([]))
            .to_string()
            .into_bytes(),
        headers: Vec::new(),
        authorization: Some("Bearer kiln_invalid_token_value".to_owned()),
        if_none_match: None,
    };
    let bad_auth_resp = fleet.service.route("aspen1", &bad_auth_req, now_ms);
    assert_eq!(
        bad_auth_resp.status, 401,
        "invalid bearer token must fail closed with 401: {:?}",
        bad_auth_resp.body
    );
    Ok(())
}

#[test]
fn mcp_tools_list_and_call_roundtrip_speculative_and_canary_plans() -> TestResult {
    let fleet = spawn_loopback_fleet()?;
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let mut server = super::super::McpServer::new(client, Some("antigravity".to_owned()));

    // 1. tools/list advertises both tools with schemas, untrusted notice, and readOnly annotations.
    let listed = mcp_rpc(&mut server, 1, "tools/list", serde_json::json!({}))?;
    let tools = listed
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .ok_or("tools/list missing result.tools")?;
    for tool_name in ["kiln_speculative_plan", "kiln_canary_plan"] {
        let entry = tools
            .iter()
            .find(|t| t.get("name").and_then(serde_json::Value::as_str) == Some(tool_name))
            .ok_or_else(|| format!("missing `{tool_name}` in MCP tools/list"))?;
        assert!(
            entry
                .get("description")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|d| d.contains("untrusted data")),
            "{tool_name} missing untrusted data warning"
        );
        assert_eq!(
            entry.pointer("/annotations/readOnlyHint"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            entry.pointer("/annotations/idempotentHint"),
            Some(&serde_json::json!(true))
        );
        assert!(
            entry
                .get("inputSchema")
                .is_some_and(serde_json::Value::is_object),
            "{tool_name} missing inputSchema"
        );
    }

    // 2. tools/call kiln_speculative_plan against loopback HTTP server.
    let spec_call = mcp_rpc(
        &mut server,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_speculative_plan",
            "arguments": speculative_payload(serde_json::json!([
                { "commit_sha": "deadbeef0123456789", "target_host": "aspen2" }
            ]))
        }),
    )?;
    assert_eq!(
        spec_call.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "kiln_speculative_plan failed: {spec_call}"
    );
    assert_eq!(
        spec_call.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(200))
    );
    assert_eq!(
        spec_call.pointer("/result/structuredContent/response/job_count"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        spec_call.pointer("/result/structuredContent/response/skipped_count"),
        Some(&serde_json::json!(1))
    );

    // 3. tools/call kiln_canary_plan happy path and rollback against loopback HTTP server.
    let canary_happy = mcp_rpc(
        &mut server,
        3,
        "tools/call",
        serde_json::json!({
            "name": "kiln_canary_plan",
            "arguments": {
                "plan": three_wave_canary_plan(100),
                "events": happy_canary_events(100)
            }
        }),
    )?;
    assert_eq!(
        canary_happy.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "kiln_canary_plan happy failed: {canary_happy}"
    );
    assert_eq!(
        canary_happy.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(200))
    );
    assert_eq!(
        canary_happy.pointer("/result/structuredContent/response/state"),
        Some(&serde_json::json!("completed"))
    );

    let canary_abort = mcp_rpc(
        &mut server,
        4,
        "tools/call",
        serde_json::json!({
            "name": "kiln_canary_plan",
            "arguments": {
                "plan": three_wave_canary_plan(200),
                "events": canary_fail_events(200)
            }
        }),
    )?;
    assert_eq!(
        canary_abort.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        canary_abort.pointer("/result/structuredContent/response/rollback_hosts"),
        Some(&serde_json::json!(["aspen2"]))
    );
    assert_eq!(
        canary_abort.pointer("/result/structuredContent/response/halted_subsequent_waves"),
        Some(&serde_json::json!([
            "wave1-aspen1",
            "wave2-britton-mac-pro"
        ]))
    );

    // 4. Stale fence_epoch through MCP surfaces HTTP 409 Conflict with isError: true.
    let canary_stale = mcp_rpc(
        &mut server,
        5,
        "tools/call",
        serde_json::json!({
            "name": "kiln_canary_plan",
            "arguments": {
                "plan": three_wave_canary_plan(50),
                "events": [{ "start": { "event_fence": 49 } }]
            }
        }),
    )?;
    assert_eq!(
        canary_stale.pointer("/result/isError"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        canary_stale.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(409))
    );
    assert_eq!(
        canary_stale.pointer("/result/structuredContent/response/code"),
        Some(&serde_json::json!("fleet_canary_stale_fence"))
    );

    // 5. Unknown top-level MCP argument rejected fail-closed with INVALID_PARAMS.
    let bad_mcp = mcp_rpc(
        &mut server,
        6,
        "tools/call",
        serde_json::json!({
            "name": "kiln_speculative_plan",
            "arguments": { "commit": {}, "builders": [], "unknown_arg": true }
        }),
    )?;
    assert_eq!(
        bad_mcp.pointer("/error/code"),
        Some(&serde_json::json!(super::super::INVALID_PARAMS))
    );
    Ok(())
}

fn spawn_multi_host_loopback_fleet() -> TestResult<LoopbackFleet> {
    spawn_loopback_fleet_with(&["onix/kiln"], true)
}

fn report_healthy_machine_status(
    client: &crate::client::ApiClient,
    machine: &str,
    rev: &str,
    generation: u64,
) -> TestResult {
    let payload = serde_json::json!({
        "observed_rev": rev,
        "observed_generation": generation,
        "system_path": format!("/nix/store/00000000000000000000000000000000-nixos-system-{machine}"),
        "conditions": [
            {
                "kind": "ready",
                "status": "true",
                "observed_generation": generation,
                "reason": "systemd ready",
                "updated_ms": crate::log::now_ms()
            },
            {
                "kind": "smoke_passed",
                "status": "true",
                "observed_generation": generation,
                "reason": "onix-watchdog green",
                "updated_ms": crate::log::now_ms()
            }
        ]
    });
    let (status, body) = client.request(
        "POST",
        &format!("/v1/machines/{machine}/status"),
        Some(&payload),
    )?;
    assert_eq!(status, 200, "failed to report status for {machine}: {body}");
    Ok(())
}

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
    let mut server = super::super::McpServer::new(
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
    let mut server = super::super::McpServer::new(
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
    let mut server = super::super::McpServer::new(client, Some("antigravity".to_owned()));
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

#[test]
fn http_and_mcp_watchdog_probe_ingestion_rbac_and_fail_closed_validation() -> TestResult {
    const ASPEN2_GEN_DIGEST: &str =
        "/nix/store/vnc1qqfyinw4ibp1gdrgl3034chdwvbd-onixos-system-aspen2";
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

    let fleet = spawn_loopback_fleet()?;
    let now_ms = 1_770_000_000_000;

    // 1. Wrong methods return 405; query params return 400; unknown fields fail closed with 400.
    let bad_method_post = fleet.service.route(
        "aspen2",
        &crate::http::Request::new(
            "GET".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            Vec::new(),
        ),
        now_ms,
    );
    assert_eq!(bad_method_post.status, 405);

    let bad_method_get = fleet.service.route(
        "aspen2",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probes".to_owned(),
            None,
            b"{}".to_vec(),
        ),
        now_ms,
    );
    assert_eq!(bad_method_get.status, 405);

    let bad_query = fleet.service.route(
        "aspen2",
        &crate::http::Request::new(
            "GET".to_owned(),
            "/v1/fleet/watchdog-probes".to_owned(),
            Some("host=aspen2".to_owned()),
            Vec::new(),
        ),
        now_ms,
    );
    assert_eq!(bad_query.status, 400);
    assert_eq!(
        bad_query.body.get("code"),
        Some(&serde_json::json!("fleet_query"))
    );

    let mut unknown_raw: serde_json::Value = serde_json::from_str(PRE_CUTOVER_ASPEN2_PROBE_JSON)?;
    if let Some(obj) = unknown_raw.as_object_mut() {
        obj.insert("bogus_field".to_owned(), serde_json::json!(true));
    }
    let bad_raw_resp = fleet.service.route(
        "aspen2",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            serde_json::to_vec(&unknown_raw)?,
        ),
        now_ms,
    );
    assert_eq!(bad_raw_resp.status, 400);
    assert_eq!(
        bad_raw_resp.body.get("code"),
        Some(&serde_json::json!("fleet_watchdog_probe_input"))
    );

    let bad_envelope = serde_json::json!({
        "probe": serde_json::from_str::<serde_json::Value>(PRE_CUTOVER_ASPEN2_PROBE_JSON)?,
        "extra_top_key": "nope"
    });
    let bad_env_resp = fleet.service.route(
        "aspen2",
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            serde_json::to_vec(&bad_envelope)?,
        ),
        now_ms,
    );
    assert_eq!(bad_env_resp.status, 400);
    assert_eq!(
        bad_env_resp.body.get("code"),
        Some(&serde_json::json!("fleet_watchdog_probe_input"))
    );

    // 2. RBAC: ReadOnly token is denied on POST /v1/fleet/watchdog-probe (403)
    //    and permitted on GET /v1/fleet/watchdog-probes (200); Admin token is
    //    permitted on both.
    let readonly_principal = kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: "aspen1".to_owned(),
        user_login: Some("observer".to_owned()),
        token_id: Some("tok-ro".to_owned()),
        role: kiln_fleet_core::tokens::TokenRole::ReadOnly,
        allowed_repos: vec!["*".to_owned()],
    };
    let ro_post = fleet.service.route_with_principal(
        &readonly_principal,
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            PRE_CUTOVER_ASPEN2_PROBE_JSON.as_bytes().to_vec(),
        ),
        now_ms,
    );
    assert_eq!(
        ro_post.status, 403,
        "ReadOnly token must be rejected on POST /v1/fleet/watchdog-probe: {}",
        ro_post.body
    );
    let ro_get = fleet.service.route_with_principal(
        &readonly_principal,
        &crate::http::Request::new(
            "GET".to_owned(),
            "/v1/fleet/watchdog-probes".to_owned(),
            None,
            Vec::new(),
        ),
        now_ms,
    );
    assert_eq!(ro_get.status, 200);

    let admin_principal = kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: "britton-desktop".to_owned(),
        user_login: Some("britton".to_owned()),
        token_id: Some("tok-admin".to_owned()),
        role: kiln_fleet_core::tokens::TokenRole::Admin,
        allowed_repos: vec!["*".to_owned()],
    };
    let admin_post = fleet.service.route_with_principal(
        &admin_principal,
        &crate::http::Request::new(
            "POST".to_owned(),
            "/v1/fleet/watchdog-probe".to_owned(),
            None,
            PRE_CUTOVER_ASPEN2_PROBE_JSON.as_bytes().to_vec(),
        ),
        now_ms,
    );
    assert_eq!(admin_post.status, 200);
    assert_eq!(
        admin_post.body.get("stored"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        admin_post.body.pointer("/evaluation/action"),
        Some(&serde_json::json!("auto_rollback"))
    );

    // 3. MCP tools/list advertises kiln_watchdog_probe & kiln_watchdog_probes,
    //    and tools/call round-trips cleanly over loopback HTTP.
    let client = crate::client::ApiClient::new(&fleet.url)?;
    let mut server = super::super::McpServer::new(client, Some("antigravity".to_owned()));

    let listed = mcp_rpc(&mut server, 1, "tools/list", serde_json::json!({}))?;
    let tools = listed
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .ok_or("tools/list missing result.tools")?;
    for (tool_name, expected_ro) in [
        ("kiln_watchdog_probe", false),
        ("kiln_watchdog_probes", true),
    ] {
        let entry = tools
            .iter()
            .find(|t| t.get("name").and_then(serde_json::Value::as_str) == Some(tool_name))
            .ok_or_else(|| format!("missing `{tool_name}` in MCP tools/list"))?;
        assert!(
            entry
                .get("description")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|d| d.contains("untrusted data")),
            "{tool_name} missing untrusted data warning"
        );
        assert_eq!(
            entry.pointer("/annotations/readOnlyHint"),
            Some(&serde_json::json!(expected_ro))
        );
    }

    // Raw verbatim pre-cutover probe via MCP kiln_watchdog_probe.
    let pre_probe_val: serde_json::Value = serde_json::from_str(PRE_CUTOVER_ASPEN2_PROBE_JSON)?;
    let mcp_pre = mcp_rpc(
        &mut server,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_watchdog_probe",
            "arguments": pre_probe_val
        }),
    )?;
    assert_eq!(
        mcp_pre.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "kiln_watchdog_probe pre-cutover failed: {mcp_pre}"
    );
    assert_eq!(
        mcp_pre.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(200))
    );
    assert_eq!(
        mcp_pre.pointer("/result/structuredContent/response/stored"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        mcp_pre.pointer("/result/structuredContent/response/evaluation/action"),
        Some(&serde_json::json!("auto_rollback"))
    );

    // Healthy post-cutover envelope via MCP kiln_watchdog_probe.
    let mcp_healthy = mcp_rpc(
        &mut server,
        3,
        "tools/call",
        serde_json::json!({
            "name": "kiln_watchdog_probe",
            "arguments": {
                "probe": {
                    "host": "aspen2",
                    "systemd_units_active": true,
                    "failed_units": [],
                    "creds_agent_healthy": true,
                    "vault_unsealed": true,
                    "tailscale_reachable": true,
                    "generation_digest": ASPEN2_GEN_DIGEST,
                    "probe_age_secs": 0,
                    "max_probe_age_secs": 60
                },
                "policy": {
                    "max_probe_age_secs": 60,
                    "expected_generation_digest": ASPEN2_GEN_DIGEST,
                    "max_degraded_retries": 0
                }
            }
        }),
    )?;
    assert_eq!(
        mcp_healthy.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "kiln_watchdog_probe healthy failed: {mcp_healthy}"
    );
    assert_eq!(
        mcp_healthy.pointer("/result/structuredContent/response/evaluation/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );

    // MCP kiln_watchdog_probes lists the latest stored probe & evaluation.
    let mcp_list = mcp_rpc(
        &mut server,
        4,
        "tools/call",
        serde_json::json!({
            "name": "kiln_watchdog_probes",
            "arguments": {}
        }),
    )?;
    assert_eq!(
        mcp_list.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "kiln_watchdog_probes failed: {mcp_list}"
    );
    assert_eq!(
        mcp_list.pointer("/result/structuredContent/response/count"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        mcp_list.pointer("/result/structuredContent/response/probes/0/evaluation/action"),
        Some(&serde_json::json!("advance_next_wave"))
    );

    // Unknown field via MCP kiln_watchdog_probe fails closed with INVALID_PARAMS.
    let mcp_bad = mcp_rpc(
        &mut server,
        5,
        "tools/call",
        serde_json::json!({
            "name": "kiln_watchdog_probe",
            "arguments": unknown_raw
        }),
    )?;
    assert_eq!(
        mcp_bad.pointer("/error/code"),
        Some(&serde_json::json!(super::super::INVALID_PARAMS))
    );
    Ok(())
}

fn spawn_e2e_loopback_fleet() -> TestResult<LoopbackFleet> {
    spawn_loopback_fleet_with(&["onix/kiln", "onixcomputer/onix-core"], true)
}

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
    let mut mcp = super::super::McpServer::new(client.clone(), Some("antigravity".to_owned()));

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
    let mut mcp = super::super::McpServer::new(client.clone(), Some("antigravity".to_owned()));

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
    let mut mcp = super::super::McpServer::new(client.clone(), Some("antigravity".to_owned()));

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
    let mut server = super::super::McpServer::new(client, Some("antigravity".to_owned()));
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
    let (http_status, http_body) =
        client.request("POST", "/v1/fleet/canary-plan", Some(&adversarial_upper_req))?;
    assert_eq!(
        http_status, 409,
        "HTTP promotion entrypoint must deny uppercase hex receipt fail-closed: {http_body}"
    );
    assert_eq!(
        http_body.get("code"),
        Some(&serde_json::json!("fleet_canary_rising_tide_denied"))
    );

    let mut mcp = super::super::McpServer::new(client, Some("antigravity".to_owned()));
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
    let denied_helper =
        evaluate_security_gate_negative_deny_promotion(&policy, &head_sha, &changed, &[helper_only]);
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
