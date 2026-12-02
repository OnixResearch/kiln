#[test]
fn cairn_sync_notices_format_cleanly() {
    let sync_ok = crate::fleet::Reply {
        status: 200,
        content_type: crate::fleet::JSON_CONTENT_TYPE,
        etag: None,
        body: serde_json::json!({
            "summaries": [
                { "repository": "onixresearch/kiln", "imported": ["c1", "c2"], "skipped": ["c3"], "failed": [], "total_scanned": 3, "imported_at_ms": 100 }
            ],
            "total_imported": 2,
            "total_skipped": 1,
            "total_failed": 0
        })
        .to_string()
        .into_bytes(),
    };
    assert_eq!(
        crate::server::dispatch::panel::feedback::format_cairn_sync_notice(&sync_ok),
        "Cairn sync complete: 2 imported, 1 skipped, 0 failed across 1 project(s)"
    );

    let sync_err = crate::fleet::Reply {
        status: 500,
        content_type: crate::fleet::JSON_CONTENT_TYPE,
        etag: None,
        body: br#"{"error":"scan failed"}"#.to_vec(),
    };
    assert_eq!(
        crate::server::dispatch::panel::feedback::format_cairn_sync_notice(&sync_err),
        "Fleet coordinator rejected Cairn sync (HTTP 500): scan failed"
    );
}

#[test]
fn slurm_dag_notices_format_cleanly() {
    let dag_ok = crate::fleet::Reply {
        status: 200,
        content_type: crate::fleet::JSON_CONTENT_TYPE,
        etag: None,
        body: serde_json::json!({
            "wave_id": "wave-42",
            "repository": "onixresearch/kiln",
            "agent_kind": "omp",
            "partition": "gpu",
            "dry_run": false,
            "submitted_count": 3,
            "skipped_count": 1,
            "nodes": []
        })
        .to_string()
        .into_bytes(),
    };
    assert_eq!(
        crate::server::dispatch::panel::feedback::format_slurm_cairn_dag_notice(&dag_ok),
        "Slurm Cairn DAG wave wave-42: 3 submitted, 1 skipped (onixresearch/kiln, agent=omp, partition=gpu)"
    );

    let dag_dry = crate::fleet::Reply {
        status: 200,
        content_type: crate::fleet::JSON_CONTENT_TYPE,
        etag: None,
        body: serde_json::json!({
            "wave_id": "wave-dry-1",
            "repository": "onixresearch/kiln",
            "agent_kind": "claude",
            "partition": "cpu",
            "dry_run": true,
            "submitted_count": 0,
            "skipped_count": 2,
            "nodes": [
                { "change_id": "c1", "stage": "ready", "depends_on": [] },
                { "change_id": "c2", "stage": "ready", "depends_on": ["c1"] },
                { "change_id": "c3", "stage": "archived", "depends_on": [], "skipped_reason": "archived" }
            ]
        })
        .to_string()
        .into_bytes(),
    };
    assert_eq!(
        crate::server::dispatch::panel::feedback::format_slurm_cairn_dag_notice(&dag_dry),
        "Slurm Cairn DAG (dry_run) wave wave-dry-1: 2 planned, 2 skipped (onixresearch/kiln, agent=claude, partition=cpu) — c1, c2"
    );

    let dag_err = crate::fleet::Reply {
        status: 409,
        content_type: crate::fleet::JSON_CONTENT_TYPE,
        etag: None,
        body: br#"{"message":"slurm disabled"}"#.to_vec(),
    };
    assert_eq!(
        crate::server::dispatch::panel::feedback::format_slurm_cairn_dag_notice(&dag_err),
        "Fleet coordinator rejected Slurm Cairn DAG launch (HTTP 409): slurm disabled"
    );
}

#[test]
fn cairn_sync_and_slurm_dag_bridge_enforce_operator_role() {
    let viewer = crate::access::Principal {
        id: "viewer:v".into(),
        label: "Viewer".into(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };
    let operator = crate::access::Principal {
        id: "local:operator".into(),
        label: "Operator".into(),
        role: crate::engine::Role::Operator,
        agent: None,
    };
    let sync_req = super::one::parse(
        b"POST /api/fleet/projects/sync-cairns HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
    )
    .unwrap_or_else(|_| unreachable!());
    let dag_raw = b"POST /api/fleet/slurm/cairn-dag/launch HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 34\r\n\r\n{\"repository\":\"onixresearch/kiln\"}";
    let dag_req = crate::server::wire::framing::read_request(
        &mut std::io::Cursor::new(dag_raw.as_slice()),
        1024,
        1024,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&sync_req, false, None, &viewer).err(),
        Some((403, "fleet_operator"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&dag_req, false, None, &viewer).err(),
        Some((403, "fleet_operator"))
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&sync_req, false, None, &operator)
            .map(|r| r.status),
        Ok(503)
    );
    assert_eq!(
        crate::server::dispatch::bridge::fleet_bridge_call(&dag_req, false, None, &operator)
            .map(|r| r.status),
        Ok(503)
    );
}

#[test]
fn cockpit_static_css_and_per_route_csp_form_action_self_preserve_default_strict_csp() {
    let css = crate::server::wire::bundle::serve(crate::cockpit::CSS_ROUTE, None, None)
        .unwrap_or_else(|| unreachable!("/cockpit.css must be served as a static asset"));
    assert_eq!(css.status, 200);
    assert_eq!(css.content_type, "text/css; charset=utf-8");
    assert_eq!(css.body, crate::cockpit::COCKPIT_CSS.as_bytes());

    let data = crate::cockpit::RenderData {
        service_label: "kiln-test",
        can_mutate: true,
        ..crate::cockpit::RenderData::default()
    };
    let cockpit_resp =
        crate::cockpit::render_html_full(&data, &crate::cockpit::CockpitModules::default_enabled());
    let mut cockpit_wire = Vec::new();
    assert!(crate::server::wire::framing::write_response(&mut cockpit_wire, cockpit_resp).is_ok());
    let cockpit_head = String::from_utf8_lossy(&cockpit_wire);
    let cockpit_csp_count = cockpit_head
        .lines()
        .filter(|line| line.starts_with("Content-Security-Policy:"))
        .count();
    assert_eq!(cockpit_csp_count, 1, "{cockpit_head}");
    assert!(
        cockpit_head.contains("form-action 'self'"),
        "{cockpit_head}"
    );
    assert!(cockpit_head.contains("script-src 'none'"), "{cockpit_head}");
    assert!(
        !cockpit_head.contains("form-action 'none'"),
        "{cockpit_head}"
    );

    let default_resp = crate::engine::ApiResponse {
        status: 200,
        content_type: "text/plain; charset=utf-8",
        body: b"ok".to_vec(),
        download_name: None,
        headers: Vec::new(),
    };
    let mut default_wire = Vec::new();
    assert!(crate::server::wire::framing::write_response(&mut default_wire, default_resp).is_ok());
    let default_head = String::from_utf8_lossy(&default_wire);
    assert!(
        default_head.contains("form-action 'none'"),
        "{default_head}"
    );

    let head_resp = crate::engine::ApiResponse {
        status: 200,
        content_type: "text/css; charset=utf-8",
        body: b"body{margin:0}".to_vec(),
        download_name: None,
        headers: Vec::new(),
    };
    let mut head_wire = Vec::new();
    assert!(
        crate::server::wire::framing::write_response_with_body(&mut head_wire, head_resp, false)
            .is_ok()
    );
    let head_text = String::from_utf8_lossy(&head_wire);
    assert!(head_text.contains("Content-Length: 14\r\n"), "{head_text}");
    assert!(head_text.ends_with("\r\n\r\n"), "{head_text}");
    assert!(!head_text.contains("body{margin:0}"), "{head_text}");
}

#[test]
fn prg_notice_store_bearer_filter_and_error_redirects_work() {
    let tok = crate::server::dispatch::panel::feedback::store_cockpit_notice(
        "Cairn sync complete: 1 imported".to_owned(),
    );
    assert_eq!(tok.len(), 16);
    assert_eq!(
        crate::server::dispatch::panel::feedback::lookup_cockpit_notice(&tok).as_deref(),
        Some("Cairn sync complete: 1 imported")
    );
    assert_eq!(
        crate::server::dispatch::panel::feedback::lookup_cockpit_notice("deadbeefcafebabe"),
        None
    );

    assert!(crate::server::dispatch::bridge::is_fleet_api_bearer(
        "Bearer kiln_abc123"
    ));
    assert!(crate::server::dispatch::bridge::is_fleet_api_bearer(
        "bearer kiln_test"
    ));
    assert!(!crate::server::dispatch::bridge::is_fleet_api_bearer(
        &format!("Bearer {}", "a".repeat(64))
    ));
    assert!(!crate::server::dispatch::bridge::is_fleet_api_bearer(
        "Basic dXNlcjpwYXNz"
    ));
    assert!(!crate::server::dispatch::bridge::is_fleet_api_bearer(""));

    let custom_mods = crate::cockpit::CockpitModules::from_query(Some("modules=machines,cairn"));
    let err_redir = crate::server::dispatch::panel::feedback::cockpit_fleet_rejection_redirect(
        &custom_mods,
        "drain update",
        Some(Ok(crate::fleet::Reply {
            status: 409,
            content_type: "application/json",
            etag: None,
            body: br#"{"error":"disruption_budget"}"#.to_vec(),
        })),
    );
    assert_eq!(err_redir.status, 303);
    let loc = err_redir
        .headers
        .iter()
        .find(|(k, _)| *k == "Location")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    assert!(
        loc.starts_with("/cockpit?modules=machines,cairn&notice="),
        "{loc}"
    );
    let notice_tok =
        crate::cockpit::extract_notice_token(loc.split_once('?').map(|(_, q)| q)).unwrap_or("");
    assert_eq!(
        crate::server::dispatch::panel::feedback::lookup_cockpit_notice(notice_tok).as_deref(),
        Some("Fleet coordinator rejected drain update (HTTP 409): disruption_budget")
    );
}
