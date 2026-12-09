const CLAIM_GRANTED_MS: u64 = 1_000_000;
const CLAIM_EXPIRES_MS: u64 = 4_102_444_800_000;

fn live_kiln_claim() -> crate::kit::one::TestResult<kiln_fleet_core::FleetClaim> {
    let identity = kiln_types::ContentId::from_blake3_hex("f".repeat(64))
        .map_err(|err| format!("content id: {err:?}"))?;
    let scope = kiln_fleet_core::parse_scope_text("OnixResearch/kiln .")
        .map_err(|err| format!("parse scope: {err:?}"))?;
    Ok(kiln_fleet_core::FleetClaim {
        identity,
        scope,
        holder: kiln_fleet_core::FleetAgent {
            tool: "codex".into(),
            host: "aspen3".into(),
            session: "s-claim".into(),
        },
        purpose: "edit kiln".into(),
        fence: 1,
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

fn assert_unavailable_refuse_and_readonly(
    engine: &mut kiln_web_service::engine::Engine,
    backends: &crate::kit::two::BackendMap,
    claim: &kiln_fleet_core::FleetClaim,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    engine.set_fleet_claims_snapshot(kiln_web_service::engine::FleetClaimsSnapshot::Unavailable);
    let unavail = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({ "request_id": "fc-unavail", "targets": ["kiln-core"] }),
        op,
    )?;
    assert_eq!(unavail.status, 503);
    assert_eq!(
        crate::kit::three::json_body(&unavail)?.get("code"),
        Some(&serde_json::json!("fleet_unavailable"))
    );

    engine.set_fleet_claims_snapshot(kiln_web_service::engine::FleetClaimsSnapshot::Available(
        vec![claim.clone()],
    ));
    let refused = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({
            "request_id": "fc-refuse",
            "targets": ["kiln-core", "lattice"],
            "claim_policy": "refuse"
        }),
        op,
    )?;
    assert_eq!(refused.status, 409);
    assert_eq!(
        crate::kit::three::json_body(&refused)?.get("code"),
        Some(&serde_json::json!("fleet_claim_conflict"))
    );

    let ro_ok = crate::kit::three::post(
        engine,
        "/api/runbooks/ro-audit/fanout",
        serde_json::json!({ "request_id": "fc-ro", "targets": ["kiln-core", "lattice"] }),
        op,
    )?;
    assert_eq!(ro_ok.status, 202);
    for b in backends.values() {
        b.lock().mode = crate::kit::one::PortMode::Success;
    }
    engine.poll().map_err(|err| format!("poll: {err}"))?;
    for b in backends.values() {
        b.lock().mode = crate::kit::one::PortMode::Running;
    }
    Ok(())
}

fn assert_skip_policy(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let skipped = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({
            "request_id": "fc-skip",
            "targets": ["kiln-core", "lattice"],
            "claim_policy": "skip"
        }),
        op,
    )?;
    assert_eq!(skipped.status, 202);
    let skip_body = crate::kit::three::json_body(&skipped)?;
    assert_eq!(
        skip_body.pointer("/fanout/counts/skipped"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        skip_body.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        skip_body.pointer("/fanout/children/0/status"),
        Some(&serde_json::json!("skipped"))
    );
    assert_eq!(
        skip_body.pointer("/fanout/children/1/status"),
        Some(&serde_json::json!("active"))
    );
    Ok(())
}

fn assert_serialize_policy(
    engine: &mut kiln_web_service::engine::Engine,
    op: &kiln_web_service::access::Principal,
) -> crate::kit::one::TestResult {
    let serialized = crate::kit::three::post(
        engine,
        "/api/runbooks/mut-update/fanout",
        serde_json::json!({
            "request_id": "fc-ser",
            "targets": ["kiln-core"],
            "claim_policy": "serialize"
        }),
        op,
    )?;
    assert_eq!(serialized.status, 202);
    let ser_body = crate::kit::three::json_body(&serialized)?;
    let ser_id = ser_body
        .get("fanout_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("missing fanout_id"))?
        .to_owned();
    assert_eq!(
        ser_body.pointer("/fanout/counts/pending"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        ser_body.pointer("/fanout/counts/active"),
        Some(&serde_json::json!(0))
    );

    engine.set_fleet_claims_snapshot(kiln_web_service::engine::FleetClaimsSnapshot::Available(
        Vec::new(),
    ));
    engine
        .poll()
        .map_err(|err| format!("poll after release: {err}"))?;
    let after_release = crate::kit::three::json_body(&crate::kit::three::get(
        engine,
        &format!("/api/runbooks/fanouts/{ser_id}"),
        op,
    )?)?;
    assert_eq!(
        after_release.pointer("/counts/active"),
        Some(&serde_json::json!(1))
    );
    Ok(())
}

#[test]
fn fleet_claim_overlap_refuses_skips_serializes_and_checks_monorepo_scopes()
-> crate::kit::one::TestResult {
    let specs = [
        crate::kit::two::ProjectSpec {
            id: "kiln-core",
            repo_slug: "onixresearch/kiln",
            scope_root: Some("crates/kiln-core"),
        },
        crate::kit::two::ProjectSpec {
            id: "kiln-web",
            repo_slug: "onixresearch/kiln",
            scope_root: Some("crates/kiln-web-service"),
        },
        crate::kit::two::ProjectSpec {
            id: "lattice",
            repo_slug: "onixresearch/lattice",
            scope_root: None,
        },
    ];
    let (_root, profile, _paths, _revs) = crate::kit::two::multi_fixture(&specs)?;
    let (mut engine, backends) = crate::kit::two::open_engine_with_backends(profile)?;
    let mut reg = crate::kit::three::build_registry(&specs);
    for rb in &mut reg.runbooks {
        rb.allowed_targets.retain(|t| t.project_id != "kiln-web");
    }
    engine
        .configure_runbooks(reg)
        .map_err(|err| format!("configure runbooks: {err}"))?;
    let op = crate::kit::three::operator("op:granted");
    crate::kit::three::enroll(&mut engine, &["kiln-core", "kiln-web", "lattice"], &op)?;

    let claim = live_kiln_claim()?;
    assert_unavailable_refuse_and_readonly(&mut engine, &backends, &claim, &op)?;
    assert_skip_policy(&mut engine, &op)?;
    assert_serialize_policy(&mut engine, &op)
}
