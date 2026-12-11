//! End-to-end HTTP and MCP roundtrip tests for `POST /v1/fleet/speculative-plan`,
//! `POST /v1/fleet/canary-plan`, `kiln_speculative_plan`, and `kiln_canary_plan`.

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct LoopbackFleet {
    _dir: tempfile::TempDir,
    service: std::sync::Arc<crate::api::Service>,
    url: String,
}

fn spawn_loopback_fleet() -> TestResult<LoopbackFleet> {
    let dir = tempfile::tempdir()?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    std::fs::write(
        dir.path().join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    let cfg_json = serde_json::json!({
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
