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

fn spawn_multi_host_loopback_fleet() -> TestResult<LoopbackFleet> {
    let dir = tempfile::tempdir()?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    std::fs::write(
        dir.path().join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    let ep_aspen1 = "1111111111111111111111111111111111111111111111111111111111111111";
    let ep_aspen2 = "2222222222222222222222222222222222222222222222222222222222222222";
    let ep_mac_pro = "3333333333333333333333333333333333333333333333333333333333333333";
    let cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {
            "aspen1.tail.ts.net": "aspen1",
            "aspen2.tail.ts.net": "aspen2",
            "britton-mac-pro.tail.ts.net": "britton-mac-pro"
        },
        "iroh_peers": {
            ep_aspen1: "aspen1",
            ep_aspen2: "aspen2",
            ep_mac_pro: "britton-mac-pro"
        },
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
    assert_eq!(initial.generation, 0);

    let client = crate::client::ApiClient::new(&fleet.url)?;

    // 1. Direct HTTP POST /v1/config/reload rejects relative, traversal, and NUL paths fail-closed (HTTP 400).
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

    // 2. MCP tools/list exposes both autonomous_rollout fields on kiln_config_reload.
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

    // 3. MCP kiln_config_reload enables rollout with a valid absolute checkout path.
    let enable_call = mcp_rpc(
        &mut server,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_config_reload",
            "arguments": {
                "autonomous_rollout_enabled": true,
                "autonomous_rollout_checkout": "/var/lib/kiln/onix-core"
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
    let after_enable = fleet.service.live_policy_snapshot();
    assert_eq!(after_enable.generation, 1);
    assert!(after_enable.autonomous_rollout_enabled);
    assert_eq!(
        after_enable.autonomous_rollout_checkout.as_deref(),
        Some("/var/lib/kiln/onix-core")
    );

    // 4. MCP kiln_config_reload can disable rollout and clear checkout back to null.
    let disable_call = mcp_rpc(
        &mut server,
        3,
        "tools/call",
        serde_json::json!({
            "name": "kiln_config_reload",
            "arguments": {
                "autonomous_rollout_enabled": false,
                "autonomous_rollout_checkout": null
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
