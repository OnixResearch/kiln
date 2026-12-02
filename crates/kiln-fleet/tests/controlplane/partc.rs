fn seed_drifted_aspen3_and_finalizer(
    service: &kiln_fleet::api::Service,
    attempt_id: &str,
    now: u64,
) -> crate::fixture::TestResult {
    let spec = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(serde_json::json!({
                "target_rev": "rev-2",
                "target_flake_ref": "github:onixcomputer/onix-core/rev-2",
                "expected_generation": 0
            })),
        )?,
        now,
    );
    assert_eq!(spec.status, 200, "{}", spec.body);

    let status_lag = service.route(
        crate::fixture::PEER,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(serde_json::json!({
                "observed_rev": "rev-1",
                "observed_generation": 0,
                "system_path": "/nix/store/old-system",
                "conditions": [{
                    "kind": "ready",
                    "status": "true",
                    "observed_generation": 0,
                    "reason": "booted",
                    "updated_ms": now + 5
                }]
            })),
        )?,
        now + 5,
    );
    assert_eq!(status_lag.status, 200, "{}", status_lag.body);
    assert_eq!(
        status_lag
            .body
            .pointer("/report/drift/state")
            .and_then(serde_json::Value::as_str),
        Some("drifted")
    );

    crate::fixture::attach_and_request_finish(
        service,
        attempt_id,
        &[kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned],
        now + 6,
    )
}

fn assert_plan_payload(plan: &kiln_fleet::http::Response, attempt_id: &str, expected_ms: u64) {
    assert_eq!(plan.status, 200, "{}", plan.body);
    assert_eq!(plan.body.get("dry_run"), Some(&serde_json::json!(true)));
    assert_eq!(
        plan.body.get("observed_ms"),
        Some(&serde_json::json!(expected_ms))
    );
    assert_eq!(
        plan.body.pointer("/drift_plan/drifted_hosts"),
        Some(&serde_json::json!(["aspen3"]))
    );
    assert_eq!(
        plan.body.pointer("/drift_plan/actions"),
        Some(&serde_json::json!([{
            "acquire_deploy_claim": {
                "machine": "aspen3",
                "target_rev": "rev-2",
                "spec_generation": 1
            }
        }]))
    );
    assert_eq!(
        plan.body.pointer("/finalizer_plan/terminating_attempts"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        plan.body.pointer("/finalizer_plan/actions"),
        Some(&serde_json::json!([{
            "execute_cleanup": {
                "attempt_id": attempt_id,
                "key": "worktree_pruned",
                "attempt_number": 1
            }
        }]))
    );
}

fn assert_dry_run_drifted_plan_is_read_only(
    service: &kiln_fleet::api::Service,
    attempt_id: &str,
    now: u64,
) -> crate::fixture::TestResult {
    let snap_before = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/snapshot", None, None)?,
        now + 8,
    );
    assert_eq!(snap_before.status, 200, "{}", snap_before.body);
    let head_rv_before = snap_before.body.get("head_rv").cloned();
    let claims_before = snap_before.body.pointer("/claims/claims").cloned();

    let plan = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/reconcile/plan", None, None)?,
        now + 10,
    );
    assert_plan_payload(&plan, attempt_id, now + 10);

    let method_denied = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/reconcile/plan",
            None,
            Some(serde_json::json!({})),
        )?,
        now + 11,
    );
    assert_eq!(method_denied.status, 405, "{}", method_denied.body);

    let snap_after = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/snapshot", None, None)?,
        now + 12,
    );
    assert_eq!(snap_after.status, 200, "{}", snap_after.body);
    assert_eq!(snap_after.body.get("head_rv"), head_rv_before.as_ref());
    assert_eq!(
        snap_after.body.pointer("/claims/claims"),
        claims_before.as_ref()
    );
    Ok(())
}

fn seed_degraded_aspen1(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let spec_aspen1 = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen1/spec",
            None,
            Some(serde_json::json!({
                "target_rev": "rev-2",
                "target_flake_ref": "github:onixcomputer/onix-core/rev-2",
                "expected_generation": 0
            })),
        )?,
        now + 15,
    );
    assert_eq!(spec_aspen1.status, 200, "{}", spec_aspen1.body);

    let status_degraded = service.route(
        crate::fixture::PEER_TWO,
        &crate::fixture::req(
            "POST",
            "/v1/machines/aspen1/status",
            None,
            Some(serde_json::json!({
                "observed_rev": "rev-2",
                "observed_generation": 1,
                "conditions": [{
                    "kind": "smoke_passed",
                    "status": "false",
                    "observed_generation": 1,
                    "reason": "unit failed",
                    "updated_ms": now + 16
                }]
            })),
        )?,
        now + 16,
    );
    assert_eq!(status_degraded.status, 200, "{}", status_degraded.body);
    assert_eq!(
        status_degraded
            .body
            .pointer("/report/drift/state")
            .and_then(serde_json::Value::as_str),
        Some("degraded")
    );
    Ok(())
}

fn assert_halted_rollout_plan(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let snap_before = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/snapshot", None, None)?,
        now + 17,
    );
    assert_eq!(snap_before.status, 200);
    let head_rv_degraded = snap_before.body.get("head_rv").cloned();
    let claims_degraded = snap_before.body.pointer("/claims/claims").cloned();

    let halted = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/reconcile/plan", None, None)?,
        now + 20,
    );
    assert_eq!(halted.status, 200, "{}", halted.body);
    assert_eq!(
        halted.body.pointer("/drift_plan/degraded_hosts"),
        Some(&serde_json::json!(["aspen1"]))
    );
    assert_eq!(
        halted.body.pointer("/drift_plan/actions"),
        Some(&serde_json::json!([{
            "halt_rollout": {
                "reason": {
                    "degraded_hosts": {
                        "hosts": ["aspen1"]
                    }
                }
            }
        }]))
    );

    let snap_after = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/snapshot", None, None)?,
        now + 21,
    );
    assert_eq!(snap_after.status, 200);
    assert_eq!(snap_after.body.get("head_rv"), head_rv_degraded.as_ref());
    assert_eq!(
        snap_after.body.pointer("/claims/claims"),
        claims_degraded.as_ref()
    );
    Ok(())
}

#[test]
fn reconcile_plan_is_read_only_plans_drifted_wave_and_halts_on_degraded()
-> crate::fixture::TestResult {
    let (_dir, service) = crate::fixture::test_service()?;
    let now = 1_700_000_000_000;
    let attempt_id = "attempt-reconcile-001";
    seed_drifted_aspen3_and_finalizer(&service, attempt_id, now)?;
    assert_dry_run_drifted_plan_is_read_only(&service, attempt_id, now)?;
    seed_degraded_aspen1(&service, now)?;
    assert_halted_rollout_plan(&service, now)
}
