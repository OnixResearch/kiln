fn verify_accounts(
    adm: &serde_json::Value,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    let accounts = adm
        .get("accounts")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing accounts array")?;
    let root_a_view = accounts
        .iter()
        .find(|entry| {
            entry.get("identity").and_then(serde_json::Value::as_str)
                == Some(state.root_a_id.as_str())
        })
        .ok_or("root_a account missing")?;
    assert_eq!(
        root_a_view.pointer("/allocated/tokens"),
        Some(&serde_json::json!(10_000))
    );
    assert_eq!(
        root_a_view.pointer("/transferred_out/tokens"),
        Some(&serde_json::json!(2_000))
    );
    assert_eq!(
        root_a_view.pointer("/available/tokens"),
        Some(&serde_json::json!(8_000))
    );
    assert!(
        root_a_view
            .get("consumed")
            .and_then(serde_json::Value::as_object)
            .ok_or("consumed not object")?
            .is_empty(),
        "transfers must never appear as consumption"
    );
    Ok(())
}

fn verify_accounts_and_metrics(
    adm: &serde_json::Value,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    verify_accounts(adm, state)?;
    let metrics_arr = adm
        .get("attempt_metrics")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing attempt_metrics array")?;
    let m1 = metrics_arr
        .iter()
        .find(|entry| {
            entry.get("attempt_id").and_then(serde_json::Value::as_str)
                == Some(state.attempt1_id.as_str())
        })
        .ok_or("attempt1 metrics missing")?;
    assert_eq!(m1.get("recorded"), Some(&serde_json::json!(true)));
    assert_eq!(m1.get("tokens"), Some(&serde_json::json!(1_500)));
    assert_eq!(m1.get("model_turns"), Some(&serde_json::json!(6)));
    assert_eq!(m1.get("auxiliary_calls"), Some(&serde_json::json!(3)));
    assert_eq!(m1.get("wall_time_ms"), Some(&serde_json::json!(4_200)));

    let m2 = metrics_arr
        .iter()
        .find(|entry| {
            entry.get("attempt_id").and_then(serde_json::Value::as_str)
                == Some(state.attempt2_id.as_str())
        })
        .ok_or("attempt2 metrics missing")?;
    assert_eq!(m2.get("recorded"), Some(&serde_json::json!(false)));
    assert_eq!(
        m2.get("telemetry_source"),
        Some(&serde_json::json!("not_recorded"))
    );
    assert_eq!(m2.get("tokens"), Some(&serde_json::Value::Null));
    assert_eq!(m2.get("model_turns"), Some(&serde_json::Value::Null));
    assert_eq!(m2.get("auxiliary_calls"), Some(&serde_json::Value::Null));
    assert_eq!(m2.get("wall_time_ms"), Some(&serde_json::Value::Null));
    assert_eq!(
        m2.get("tokens_absence_reason"),
        Some(&serde_json::to_value(
            kiln_core::implementation::AbsenceReason::NotReported
        )?)
    );
    Ok(())
}

fn verify_policy_mutations(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/admission/policy",
            &live.vw_tok,
            Some(&serde_json::json!({"request_id": "req-adm-vw", "shares": {"camp-alpha": 2}})),
        )?
        .0,
        403
    );
    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/admission/policy",
            &live.op_tok,
            Some(&serde_json::json!({"request_id": "req-adm-bad", "shares": {"camp-alpha": 0}})),
        )?
        .0,
        400
    );
    let stale_id = crate::p2t::prep::content_hash("0")?;
    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/admission/policy",
            &live.op_tok,
            Some(&serde_json::json!({
                "request_id": "req-adm-stale",
                "expected_policy_id": stale_id,
                "shares": {"camp-alpha": 4, "camp-beta": 1}
            })),
        )?
        .0,
        409
    );
    let (frozen_status, frozen_json) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/admission/policy",
        &live.op_tok,
        Some(&serde_json::json!({
            "request_id": "req-adm-frozen",
            "expected_policy_id": state.policy_id,
            "shares": {"camp-alpha": 5, "camp-beta": 1}
        })),
    )?;
    assert_eq!(frozen_status, 409);
    assert_eq!(
        frozen_json.get("code"),
        Some(&serde_json::json!("admission_policy_frozen"))
    );
    Ok(())
}

fn verify_fresh_db_configure(
    root: &std::path::Path,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    let fresh_db = root.join("fresh.sqlite");
    let mut fresh_imp = kiln_implementer::Implementer::open_with_local_operator(
        &fresh_db,
        kiln_core::implementation::Enrollment {
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["local:operator".to_owned()]),
        },
        "local:operator",
    )?;
    let _admitted = fresh_imp.admit(&state.work_verified, None)?;
    let fresh_claim = fresh_imp
        .claim_next(1_000, 60_000)?
        .ok_or("missing fresh claim")?;
    drop(fresh_imp);
    let fresh = crate::p2t::spawn::launch_service(root, "fresh", Some(&fresh_db), false)?;
    let (unconf_status, unconf) = crate::p2t::client::http_json(
        fresh.addr,
        "GET",
        "/api/implementation/admission",
        &fresh.op_tok,
        None,
    )?;
    assert_eq!(unconf_status, 200);
    assert_eq!(unconf.get("configured"), Some(&serde_json::json!(false)));

    let basis = crate::p2t::prep::content_hash("b")?;
    let (cfg_status, cfg_res) = crate::p2t::client::http_json(
        fresh.addr,
        "POST",
        "/api/implementation/admission/policy",
        &fresh.op_tok,
        Some(&serde_json::json!({
            "request_id": "req-cfg-1",
            "policy": {
                "version": 1,
                "accounting_basis": basis,
                "max_items": 32,
                "max_bytes": 65536,
                "max_wait_ms": 30000,
                "max_observation_age_ms": 10000,
                "max_retry_after_ms": 5000,
                "max_children": 8,
                "max_active": 4,
                "strategy": "DominantShare",
                "shares": { "camp-alpha": 2, "camp-beta": 1 },
                "group_limits": []
            }
        })),
    )?;
    assert_eq!(cfg_status, 200);
    assert_eq!(
        cfg_res.get("result"),
        Some(&serde_json::json!("configured"))
    );
    let _ = (fresh_claim, &state.child_a_id);
    Ok(())
}

pub fn verify_admission_section(
    root: &std::path::Path,
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "GET",
            "/api/implementation/admission",
            &live.wk_tok,
            None,
        )?
        .0,
        403
    );
    let (adm_status, adm) = crate::p2t::client::http_json(
        live.addr,
        "GET",
        "/api/implementation/admission",
        &live.vw_tok,
        None,
    )?;
    assert_eq!(adm_status, 200);
    assert_eq!(
        adm.get("schema"),
        Some(&serde_json::json!("kiln.implementation-admission.v1"))
    );
    assert_eq!(adm.get("configured"), Some(&serde_json::json!(true)));
    assert_eq!(
        adm.pointer("/policy/shares/camp-alpha"),
        Some(&serde_json::json!(3))
    );
    assert_eq!(
        adm.pointer("/policy/shares/camp-beta"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        adm.pointer("/serving/0/bounds/max_ongoing"),
        Some(&serde_json::json!(8))
    );
    assert_eq!(
        adm.pointer("/serving/0/bounds/max_queued"),
        Some(&serde_json::json!(32))
    );
    assert_eq!(
        adm.pointer("/serving/0/remaining_slots"),
        Some(&serde_json::Value::Null)
    );

    verify_accounts_and_metrics(&adm, state)?;
    verify_policy_mutations(live, state)?;
    verify_fresh_db_configure(root, state)?;
    Ok(())
}
