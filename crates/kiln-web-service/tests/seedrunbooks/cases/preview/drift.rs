const CLAIM_GRANTED_MS: u64 = 1_700_000_000_000;
const CLAIM_EXPIRES_MS: u64 = 4_000_000_000_000;

fn sample_claim() -> super::super::super::TestResult<kiln_fleet_core::FleetClaim> {
    let identity = kiln_types::ContentId::from_blake3_hex("f".repeat(64))
        .map_err(|err| format!("claim identity: {err:?}"))?;
    let scope = kiln_fleet_core::parse_scope_text("onixresearch/kiln flake.lock")
        .map_err(|err| format!("scope: {err:?}"))?;
    Ok(kiln_fleet_core::FleetClaim {
        identity,
        scope,
        holder: kiln_fleet_core::FleetAgent {
            tool: "codex".into(),
            host: "aspen3".into(),
            session: "other-agent".into(),
        },
        purpose: "update flake lock".into(),
        fence: 706,
        initial_fence: None,
        granted_ms: CLAIM_GRANTED_MS,
        expires_ms: CLAIM_EXPIRES_MS,
        state: kiln_fleet_core::ClaimState::Open,
        attempt: None,
        claim_mirror: kiln_fleet_core::MirrorStatus::Posted { message_id: None },
        release_mirror: kiln_fleet_core::MirrorStatus::Pending,
        extra_scopes: Vec::new(),
        touched: Vec::new(),
        pinned: Vec::new(),
        carved_units: Vec::new(),
        renew_count: 0,
        whole_reason: None,
        holder_pid: None,
        rex_block_id: None,
        last_heartbeat_ms: None,
        orphaned_since_ms: None,
    })
}

pub fn check_fanout_claim_overlap(
    engine: &mut kiln_web_service::engine::Engine,
    revisions: &std::collections::BTreeMap<String, String>,
    op_granted: &kiln_web_service::access::Principal,
) -> super::super::super::TestResult {
    engine.set_fleet_claims_snapshot(kiln_web_service::engine::FleetClaimsSnapshot::Available(
        vec![sample_claim()?],
    ));
    let fo_preview = super::super::super::post(
        engine,
        "/api/runbooks/flake-update/preview",
        serde_json::json!({
            "targets": ["onixresearch/kiln@refs/heads/main"],
            "max_concurrency": 2,
            "budget_cap": 4,
            "claim_policy": "refuse"
        }),
        op_granted,
    )?;
    assert_eq!(fo_preview.status, 200);
    let fo_json = super::super::super::json_body(&fo_preview)?;
    let expected_rev = revisions
        .get("kiln-flake-update")
        .ok_or("missing kiln-flake-update revision")?;
    assert_eq!(
        super::super::super::ptr(&fo_json, "/can_dispatch")?,
        &serde_json::json!(true)
    );
    assert_eq!(
        super::super::super::ptr(&fo_json, "/targets/0/source_revision")?,
        &serde_json::json!(expected_rev)
    );
    assert_eq!(
        super::super::super::ptr(&fo_json, "/targets/0/write_scopes")?,
        &serde_json::json!(["onixresearch/kiln flake.lock"])
    );
    assert!(
        super::super::super::ptr(&fo_json, "/targets/0/claim_conflict")?
            .as_str()
            .is_some_and(|s| s.contains("other-agent"))
    );
    assert_eq!(
        super::super::super::ptr(&fo_json, "/budget/estimated_units")?,
        &serde_json::json!(1)
    );
    assert_eq!(
        super::super::super::ptr(&fo_json, "/budget/budget_cap")?,
        &serde_json::json!(4)
    );
    assert_eq!(
        super::super::super::ptr(&fo_json, "/budget/within_budget")?,
        &serde_json::json!(true)
    );
    Ok(())
}

pub fn check_tamper_fails_closed(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &parking_lot::Mutex<super::super::super::port::Backend>,
    rb_copy: &std::path::Path,
    op_granted: &kiln_web_service::access::Principal,
    viewer: &kiln_web_service::access::Principal,
) -> super::super::super::TestResult {
    assert_eq!(backend.lock().dispatches, 0);
    let runs_resp = super::super::super::get_with_work(
        engine,
        "/api/runs",
        viewer,
        &kiln_web_service::rollups::ImplementationWorkIndex::Unconfigured,
    )?;
    assert_eq!(
        super::super::super::ptr(&super::super::super::json_body(&runs_resp)?, "/runs")?,
        &serde_json::json!([])
    );

    let wf_path =
        rb_copy.join("packs/kiln-seed-runbooks/workflow-templates/flake-update/workflow.ncl");
    std::fs::write(&wf_path, b"{ tampered = true }\n")?;
    let drifted_preview = super::super::super::post(
        engine,
        "/api/runbooks/flake-update/preview",
        serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main" }),
        op_granted,
    )?;
    assert_eq!(drifted_preview.status, 409);
    assert_eq!(
        super::super::super::ptr(&super::super::super::json_body(&drifted_preview)?, "/code")?,
        &serde_json::json!("runbook_bundle_drift")
    );

    let drifted_dispatch = super::super::super::post(
        engine,
        "/api/runbooks/flake-update/dispatch",
        serde_json::json!({
            "request_id": "should-fail-drift",
            "target": "onixresearch/kiln@refs/heads/main"
        }),
        op_granted,
    )?;
    assert_eq!(drifted_dispatch.status, 409);
    assert_eq!(
        super::super::super::ptr(&super::super::super::json_body(&drifted_dispatch)?, "/code")?,
        &serde_json::json!("runbook_bundle_drift")
    );
    assert_eq!(backend.lock().dispatches, 0);
    Ok(())
}
