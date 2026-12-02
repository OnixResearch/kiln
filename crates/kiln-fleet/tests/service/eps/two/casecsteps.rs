fn post_coord(
    service: &kiln_fleet::api::Service,
    path: &str,
    body: serde_json::Value,
    at_ms: u64,
) -> kiln_fleet::http::Response {
    service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("POST", path, Some(body)),
        at_ms,
    )
}

pub(crate) fn check_enroll_and_list(
    service: &kiln_fleet::api::Service,
    repo_checkout: &std::path::Path,
) -> crate::support::harness::TestResult {
    let enrolled = post_coord(
        service,
        "/v1/projects/enroll",
        serde_json::json!({
            "repository": "onix/demo",
            "project": "demo",
            "checkout": repo_checkout,
            "mode": "dispatchable",
        }),
        2_000,
    );
    assert_eq!(enrolled.status, 201, "{}", enrolled.body);
    assert_eq!(
        enrolled.body.pointer("/project/cairn_detected"),
        Some(&serde_json::json!(true))
    );
    let imported = enrolled
        .body
        .pointer("/cairn_import/imported")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing cairn_import.imported")?;
    assert_eq!(imported.len(), 2);
    assert_eq!(
        enrolled.body.pointer("/cairn_import/total_scanned"),
        Some(&serde_json::json!(4))
    );
    assert_eq!(
        enrolled.body.pointer("/cairn_import/skipped"),
        Some(&serde_json::json!(["node-design-only", "node-done"]))
    );
    check_listed_cairn_rows(service)
}

fn check_listed_cairn_rows(
    service: &kiln_fleet::api::Service,
) -> crate::support::harness::TestResult {
    let list_resp = service.route(
        crate::support::harness::COORDINATOR,
        &crate::support::harness::request("GET", "/v1/cairn/changes?repository=onix/demo", None),
        2_100,
    );
    assert_eq!(list_resp.status, 200, "{}", list_resp.body);
    let listed = list_resp
        .body
        .get("changes")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing changes array")?;
    let done_row = listed
        .iter()
        .find(|row| row.get("change_id") == Some(&serde_json::json!("node-done")))
        .ok_or("missing node-done row")?;
    assert_eq!(done_row.get("stage"), Some(&serde_json::json!("ready")));
    assert_eq!(
        done_row.get("tasks_complete"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(done_row.get("launchable"), Some(&serde_json::json!(false)));
    assert!(
        done_row
            .get("launch_block_reason")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|reason| reason.contains("complete"))
    );
    let base_row = listed
        .iter()
        .find(|row| row.get("change_id") == Some(&serde_json::json!("node-base")))
        .ok_or("missing node-base row")?;
    assert_eq!(
        base_row.get("tasks_complete"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(base_row.get("launchable"), Some(&serde_json::json!(true)));
    assert!(base_row.get("launch_block_reason").is_none());
    Ok(())
}

pub(crate) fn check_validate_and_promote_done(service: &kiln_fleet::api::Service) {
    let val_done = post_coord(
        service,
        "/v1/cairn/validate",
        serde_json::json!({ "repository": "onix/demo", "change_id": "node-done" }),
        2_200,
    );
    assert_eq!(val_done.status, 200, "{}", val_done.body);
    assert_eq!(
        val_done.body.get("tasks_complete"),
        Some(&serde_json::json!(true))
    );
    assert!(
        val_done
            .body
            .get("warnings")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|w| {
                w.iter()
                    .any(|v| v.as_str().is_some_and(|s| s.contains("complete")))
            })
    );
    let promote_done = post_coord(
        service,
        "/v1/cairn/promote",
        serde_json::json!({
            "repository": "onix/demo",
            "change_id": "node-done",
            "priority": 50,
            "budget_attempts": 2,
        }),
        2_300,
    );
    assert_eq!(promote_done.status, 409, "{}", promote_done.body);
    assert_eq!(
        promote_done.body.get("code"),
        Some(&serde_json::json!("cairn_tasks_already_completed"))
    );
}

pub(crate) fn check_sync_cairns(
    service: &kiln_fleet::api::Service,
    ro_auth: &str,
    remote_ip: std::net::IpAddr,
) {
    let sync_idemp = post_coord(
        service,
        "/v1/projects/sync-cairns",
        serde_json::json!({ "repository": "onix/demo" }),
        3_000,
    );
    assert_eq!(sync_idemp.status, 200, "{}", sync_idemp.body);
    assert_eq!(
        sync_idemp.body.get("total_imported"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        sync_idemp.body.get("total_skipped"),
        Some(&serde_json::json!(4))
    );

    let sync_inc = post_coord(
        service,
        "/v1/projects/sync-cairns",
        serde_json::json!({ "repository": "onix/demo", "include_incomplete": true }),
        4_000,
    );
    assert_eq!(sync_inc.status, 200, "{}", sync_inc.body);
    assert_eq!(
        sync_inc.body.get("total_imported"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        sync_inc.body.pointer("/summaries/0/imported"),
        Some(&serde_json::json!(["node-design-only"]))
    );

    let peer_sync = service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/sync-cairns",
            Some(serde_json::json!({})),
        ),
        4_500,
    );
    assert_eq!(peer_sync.status, 403, "{}", peer_sync.body);
    let ro_sync = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/projects/sync-cairns",
            Some(serde_json::json!({})),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_sync.status, 403, "{}", ro_sync.body);
    let missing_repo = post_coord(
        service,
        "/v1/projects/sync-cairns",
        serde_json::json!({ "repository": "onix/nope" }),
        4_600,
    );
    assert_eq!(missing_repo.status, 404, "{}", missing_repo.body);
}

pub(crate) fn check_dag_launches(
    service: &kiln_fleet::api::Service,
    mock: &super::doubles::DagSlurmStub,
) -> crate::support::harness::TestResult {
    let dry = post_coord(
        service,
        "/v1/slurm/cairn-dag/launch",
        serde_json::json!({ "repository": "onix/demo", "agent_kind": "omp", "dry_run": true }),
        5_000,
    );
    assert_eq!(dry.status, 200, "{}", dry.body);
    assert!(crate::support::harness::text(&dry.body, "/wave_id").starts_with("cdw-"));
    assert_eq!(dry.body.get("dry_run"), Some(&serde_json::json!(true)));
    assert_eq!(dry.body.get("submitted_count"), Some(&serde_json::json!(0)));
    assert_eq!(dry.body.get("skipped_count"), Some(&serde_json::json!(1)));
    assert!(mock.sbatch_args.lock().is_ok_and(|g| g.is_empty()));

    let live = post_coord(
        service,
        "/v1/slurm/cairn-dag/launch",
        serde_json::json!({
            "repository": "onix/demo",
            "root_change_id": "node-child",
            "agent_kind": "claude",
            "dry_run": false
        }),
        6_000,
    );
    assert_eq!(live.status, 201, "{}", live.body);
    assert_eq!(
        live.body.get("submitted_count"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(live.body.get("skipped_count"), Some(&serde_json::json!(0)));
    assert_eq!(
        live.body.pointer("/nodes/0/change_id"),
        Some(&serde_json::json!("node-base"))
    );
    assert_eq!(
        live.body.pointer("/nodes/0/slurm_job_id"),
        Some(&serde_json::json!("900"))
    );
    assert_eq!(
        live.body.pointer("/nodes/1/change_id"),
        Some(&serde_json::json!("node-child"))
    );
    assert_eq!(
        live.body.pointer("/nodes/1/slurm_job_id"),
        Some(&serde_json::json!("901"))
    );
    assert_eq!(
        live.body.pointer("/nodes/1/dependency_expr"),
        Some(&serde_json::json!("afterok:900"))
    );
    let recorded = mock
        .sbatch_args
        .lock()
        .map_err(|_| "sbatch_args mutex poisoned")?
        .clone();
    assert_eq!(recorded.len(), 2);
    assert!(
        recorded
            .get(1)
            .is_some_and(|args| args.iter().any(|a| a == "--dependency=afterok:900"))
    );
    Ok(())
}
