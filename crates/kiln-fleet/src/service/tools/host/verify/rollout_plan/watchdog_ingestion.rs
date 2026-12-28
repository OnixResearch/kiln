//! Watchdog probe HTTP/MCP ingestion, RBAC, and fail-closed validation tests.

use super::harness::*;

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
    let mut server = super::McpServer::new(client, Some("antigravity".to_owned()));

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
        Some(&serde_json::json!(super::INVALID_PARAMS))
    );
    Ok(())
}
