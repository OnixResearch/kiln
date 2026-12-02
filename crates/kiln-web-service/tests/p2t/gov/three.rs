fn verify_lifecycle_auth_and_candidate(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/lifecycle/prepare-publication",
            &live.vw_tok,
            Some(&serde_json::json!({
                "work_id": state.work_verified_id,
                "attempt_id": state.attempt1_id,
                "fence": state.fence1,
                "candidate_identity": state.cand_ref,
                "reason": "unauthorized attempt",
                "request_id": "req-lc-vw"
            })),
        )?
        .0,
        403
    );

    let (cand_err_status, cand_err) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/lifecycle/prepare-publication",
        &live.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_verified_id,
            "attempt_id": state.attempt1_id,
            "fence": state.fence1,
            "candidate_identity": "9".repeat(40),
            "reason": "wrong candidate",
            "request_id": "req-lc-badcand"
        })),
    )?;
    assert_eq!(cand_err_status, 409);
    assert_eq!(
        cand_err.get("code"),
        Some(&serde_json::json!("lifecycle_candidate_mismatch"))
    );
    Ok(())
}

fn verify_lifecycle_stale_and_unknown(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/lifecycle/prepare-publication",
            &live.op_tok,
            Some(&serde_json::json!({
                "work_id": state.work_verified_id,
                "attempt_id": state.attempt1_id,
                "fence": state.fence1 + 1,
                "candidate_identity": state.cand_ref,
                "reason": "stale fence",
                "request_id": "req-lc-badfence"
            })),
        )?
        .0,
        409
    );

    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/lifecycle/prepare-publication",
            &live.op_tok,
            Some(&serde_json::json!({
                "work_id": state.work_old_id,
                "attempt_id": state.attempt1_id,
                "fence": state.fence1,
                "candidate_identity": state.cand_ref,
                "reason": "stale work",
                "request_id": "req-lc-stalework"
            })),
        )?
        .0,
        409
    );

    assert_eq!(
        crate::p2t::client::http_json(
            live.addr,
            "POST",
            "/api/implementation/lifecycle/bogus",
            &live.op_tok,
            Some(&serde_json::json!({
                "work_id": state.work_verified_id,
                "attempt_id": state.attempt1_id,
                "fence": state.fence1,
                "candidate_identity": state.cand_ref,
                "reason": "unknown action",
                "request_id": "req-lc-bogus"
            })),
        )?
        .0,
        404
    );
    Ok(())
}

fn verify_prepare_idempotency(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    let (prep_status, prep) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/lifecycle/prepare-publication",
        &live.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_verified_id,
            "attempt_id": state.attempt1_id,
            "fence": state.fence1,
            "candidate_identity": state.cand_ref,
            "reason": "Prepare verified PR plan",
            "request_id": "req-lc-prep-1"
        })),
    )?;
    assert_eq!(prep_status, 200);
    assert_eq!(
        prep.get("action"),
        Some(&serde_json::json!("prepare-publication"))
    );
    assert_eq!(
        prep.pointer("/publication/phase"),
        Some(&serde_json::json!("prepared"))
    );
    assert_eq!(
        prep.get("already_recorded"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        prep.get("publication_digest")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing publication_digest")?
            .len(),
        64
    );

    let (prep_replay_status, prep_replay) = crate::p2t::client::http_json(
        live.addr,
        "POST",
        "/api/implementation/lifecycle/prepare-publication",
        &live.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_verified_id,
            "attempt_id": state.attempt1_id,
            "fence": state.fence1,
            "candidate_identity": state.cand_ref,
            "reason": "Replay prepare",
            "request_id": "req-lc-prep-2"
        })),
    )?;
    assert_eq!(prep_replay_status, 200);
    assert_eq!(
        prep_replay.get("already_recorded"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        prep_replay.get("publication_digest"),
        prep.get("publication_digest")
    );
    Ok(())
}

fn verify_remote_mutation_denials(
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    for action in ["publish", "recover-integration", "close-source"] {
        let (mut_status, mut_res) = crate::p2t::client::http_json(
            live.addr,
            "POST",
            &format!("/api/implementation/lifecycle/{action}"),
            &live.op_tok,
            Some(&serde_json::json!({
                "work_id": state.work_verified_id,
                "attempt_id": state.attempt1_id,
                "fence": state.fence1,
                "candidate_identity": state.cand_ref,
                "reason": "Execute guarded action",
                "request_id": format!("req-lc-{action}")
            })),
        )?;
        assert_eq!(mut_status, 403, "action={action}");
        assert_eq!(
            mut_res.get("code"),
            Some(&serde_json::json!(
                "lifecycle_provider_mutation_unsupported"
            ))
        );
        let parity = mut_res
            .get("cli_parity")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing cli_parity")?;
        assert!(parity.contains("kiln-implementer"));
    }
    Ok(())
}

pub fn verify_lifecycle_section(
    root: &std::path::Path,
    db_path: &std::path::Path,
    live: &crate::p2t::spawn::LaunchedService,
    state: &crate::p2t::prep::SeedState,
) -> Result<(), Box<dyn std::error::Error>> {
    verify_lifecycle_auth_and_candidate(live, state)?;
    verify_lifecycle_stale_and_unknown(live, state)?;
    verify_prepare_idempotency(live, state)?;
    verify_remote_mutation_denials(live, state)?;

    let restricted = crate::p2t::spawn::launch_service(root, "restricted", Some(db_path), true)?;
    let (r_status, r_res) = crate::p2t::client::http_json(
        restricted.addr,
        "POST",
        "/api/implementation/lifecycle/prepare-publication",
        &restricted.op_tok,
        Some(&serde_json::json!({
            "work_id": state.work_verified_id,
            "attempt_id": state.attempt1_id,
            "fence": state.fence1,
            "candidate_identity": state.cand_ref,
            "reason": "restricted",
            "request_id": "req-lc-restr"
        })),
    )?;
    assert_eq!(r_status, 403);
    assert_eq!(
        r_res.get("code"),
        Some(&serde_json::json!("lifecycle_authority_absent"))
    );

    let unconfigured = crate::p2t::spawn::launch_service(root, "unconfigured", None, false)?;
    assert_eq!(
        crate::p2t::client::http_json(
            unconfigured.addr,
            "GET",
            "/api/implementation/admission",
            &unconfigured.op_tok,
            None,
        )?
        .0,
        503
    );
    assert_eq!(
        crate::p2t::client::http_json(
            unconfigured.addr,
            "POST",
            "/api/implementation/admission/policy",
            &unconfigured.op_tok,
            Some(&serde_json::json!({"request_id": "req-u-1", "shares": {"a": 1}})),
        )?
        .0,
        503
    );
    Ok(())
}
