#![cfg(unix)]
//! End-to-end integration tests for live SDLC control: hot-reloading policy/slot
//! overrides, closed-loop remediation apply, opt-in autonomous reconciler ticks,
//! and dynamic compute autoscaling.

mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use common::{COORDINATOR, PEER, TestResult, config, executable, write_enrollment};
use kiln_fleet::api::Service;
use kiln_fleet::autoscaler::LocalMicroVmProvisioner;
use kiln_fleet::config::FleetConfig;
use kiln_fleet::dispatch::Dispatcher;
use kiln_fleet::http::{Request, Response};
use kiln_fleet_core::remediation::RemediationAttemptRecord;
use serde_json::{Value, json};

const TAILSCALE: &str = r#"#!/bin/sh
echo "no such peer" >&2
exit 1
"#;

static FAKE_TAILSCALE: LazyLock<PathBuf> =
    LazyLock::new(|| executable("sdlc-tailscale", TAILSCALE));

fn request(method: &str, path: &str, body: Option<Value>) -> Request {
    Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: None,
        body: body
            .map(|value| value.to_string().into_bytes())
            .unwrap_or_default(),
        authorization: None,
        if_none_match: None,
    }
}

fn call(
    service: &Service,
    machine: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    now_ms: u64,
) -> Response {
    service.route(machine, &request(method, path, body), now_ms)
}

fn sample_remediation_report() -> Value {
    json!({
        "repository": "OnixResearch/kiln",
        "branch": "main",
        "revision": "0123456789abcdef0123456789abcdef01234567",
        "candidate_id": "cand-live-remediate-1",
        "source": {
            "kind": "check_gate",
            "gate_name": "cargo-test"
        },
        "error_summary": "test fleet::api::smoke failed with assertion error",
        "log_tail": "assertion left == right failed",
        "eval_warnings": ["unused import"]
    })
}

fn sample_autoscale_spec(max_hourly_budget_cents: u64) -> Value {
    json!({
        "pool_id": "nix-builders",
        "provider": "micro_vm_pool",
        "min_workers": 1,
        "max_workers": 8,
        "target_queue_per_worker": 2,
        "scale_up_cooldown_ms": 30_000,
        "scale_down_cooldown_ms": 60_000,
        "max_scale_step": 4,
        "unit_cost_cents_per_hour": 100,
        "max_hourly_budget_cents": max_hourly_budget_cents
    })
}

#[test]
fn config_reload_updates_slots_toggles_audiences_disk_and_refuses_invalid() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_enrollment(dir.path())?;
    let mut doc = config(dir.path(), &FAKE_TAILSCALE);
    if let Some(obj) = doc.as_object_mut() {
        obj.insert(
            "cloud_hypervisor_endpoints".to_owned(),
            json!([{
                "machine": PEER,
                "api_socket": "/run/cloud-hypervisor/aspen3.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 2
            }]),
        );
    }
    let config_path = dir.path().join("fleet.json");
    fs::write(&config_path, serde_json::to_vec_pretty(&doc)?)?;
    let loaded = FleetConfig::load(&config_path)?;
    assert_eq!(loaded.source_path.as_deref(), Some(config_path.as_path()));

    let service = Service::new(loaded)?;
    assert_eq!(service.effective_machine_slots(PEER), 2);
    assert!(!service.live_policy_snapshot().autonomous_reconcile);
    assert_eq!(service.live_policy_snapshot().generation, 0);

    // Non-operator peer is refused with 403; wrong HTTP method returns 405.
    let forbidden = call(
        &service,
        PEER,
        "POST",
        "/v1/config/reload",
        Some(json!({ "autonomous_reconcile": true })),
        10_000,
    );
    assert_eq!(forbidden.status, 403);
    assert_eq!(
        call(
            &service,
            COORDINATOR,
            "GET",
            "/v1/config/reload",
            None,
            10_000
        )
        .status,
        405
    );

    // Invalid patches fail with 400 and leave generation/state untouched.
    for bad_body in [
        json!({ "machine_slots": [{ "machine": PEER, "max_slots": 999 }] }),
        json!({ "tick_ms": 100 }),
        json!({ "machine_slots": [
            { "machine": PEER, "max_slots": 2 },
            { "machine": PEER, "max_slots": 4 }
        ] }),
        json!({ "unknown_field": true }),
    ] {
        let resp = call(
            &service,
            COORDINATOR,
            "POST",
            "/v1/config/reload",
            Some(bad_body),
            10_500,
        );
        assert_eq!(
            resp.status, 400,
            "unexpected status for bad patch: {:?}",
            resp.body
        );
        assert_eq!(service.live_policy_snapshot().generation, 0);
        assert_eq!(service.effective_machine_slots(PEER), 2);
    }

    // Live inline patch updates slot ceiling, toggles, tick_ms, and workload audiences immediately.
    let patched = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/config/reload",
        Some(json!({
            "machine_slots": [{ "machine": PEER, "max_slots": 6 }],
            "autonomous_reconcile": true,
            "auto_remediate": true,
            "tick_ms": 5_000,
            "workload_identity_audiences": ["custom-builder"]
        })),
        20_000,
    );
    assert_eq!(patched.status, 200, "body: {:?}", patched.body);
    assert_eq!(
        patched
            .body
            .pointer("/policy/generation")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(service.effective_machine_slots(PEER), 6);
    let snap = service.live_policy_snapshot();
    assert!(snap.autonomous_reconcile);
    assert!(snap.auto_remediate);
    assert_eq!(snap.tick_ms, Some(5_000));

    // Workload identity issuer accepts the newly hot-reloaded audience immediately.
    let token_resp = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/workload-identity/token",
        Some(json!({
            "audience": "custom-builder",
            "repository": "OnixResearch/kiln",
            "revision": "0123456789abcdef0123456789abcdef01234567",
            "branch": "main",
            "candidate_id": "cand-aud-reload"
        })),
        20_100,
    );
    assert_eq!(token_resp.status, 200, "body: {:?}", token_resp.body);

    // Update the config file on disk and trigger reload via empty `{}` body.
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("autonomous_reconcile".to_owned(), json!(false));
        obj.insert("auto_remediate".to_owned(), json!(false));
        obj.insert("policy".to_owned(), json!({ "tick_ms": 12_000 }));
        obj.insert(
            "cloud_hypervisor_endpoints".to_owned(),
            json!([{
                "machine": PEER,
                "api_socket": "/run/cloud-hypervisor/aspen3.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 4
            }]),
        );
    }
    fs::write(&config_path, serde_json::to_vec_pretty(&doc)?)?;
    let reloaded = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/config/reload",
        Some(json!({})),
        30_000,
    );
    assert_eq!(reloaded.status, 200, "body: {:?}", reloaded.body);
    assert_eq!(
        reloaded
            .body
            .pointer("/policy/generation")
            .and_then(Value::as_u64),
        Some(2)
    );
    assert_eq!(service.effective_machine_slots(PEER), 4);
    assert!(!service.live_policy_snapshot().autonomous_reconcile);
    assert_eq!(service.live_policy_snapshot().tick_ms, Some(12_000));

    // Direct SIGHUP entrypoint `reload_config_from_disk` bumps generation atomically too.
    let sighup = service.reload_config_from_disk(40_000)?;
    assert_eq!(sighup.generation, 3);
    assert_eq!(sighup.updated_ms, 40_000);
    Ok(())
}

#[test]
fn remediate_apply_enqueues_dedupes_defers_cooldown_and_escalates() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_enrollment(dir.path())?;
    let doc = config(dir.path(), &FAKE_TAILSCALE);
    let parsed = FleetConfig::from_json(&serde_json::to_vec(&doc)?)?;
    let service = Service::new(parsed)?;

    // Method & authorization guards + invalid report rejection.
    assert_eq!(
        call(
            &service,
            COORDINATOR,
            "GET",
            "/v1/remediate/apply",
            None,
            1_000
        )
        .status,
        405
    );
    assert_eq!(
        call(
            &service,
            PEER,
            "POST",
            "/v1/remediate/apply",
            Some(json!({ "report": sample_remediation_report() })),
            1_000,
        )
        .status,
        403
    );
    let invalid_report = json!({
        "report": {
            "repository": "OnixResearch/kiln",
            "branch": "main",
            "revision": "0123456789abcdef0123456789abcdef01234567",
            "candidate_id": "cand-bad",
            "source": { "kind": "check_gate", "gate_name": "cargo-test" },
            "error_summary": ""
        }
    });
    assert_eq!(
        call(
            &service,
            COORDINATOR,
            "POST",
            "/v1/remediate/apply",
            Some(invalid_report),
            1_000,
        )
        .status,
        400
    );

    let policy = json!({
        "enabled": true,
        "max_attempts_per_fingerprint": 2,
        "cooldown_ms": 60_000,
        "auto_remediate_branches": ["main"],
        "escalate_on_deploy_degraded": false
    });

    // 1. First apply enqueues durable remediation attempt #1 -> HTTP 201.
    let first = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/remediate/apply",
        Some(json!({ "policy": policy, "report": sample_remediation_report() })),
        100_000,
    );
    assert_eq!(first.status, 201, "body: {:?}", first.body);
    assert_eq!(
        first.body.get("enqueued").and_then(Value::as_bool),
        Some(true)
    );
    let fingerprint = first
        .body
        .get("fingerprint")
        .and_then(Value::as_str)
        .ok_or("missing fingerprint")?
        .to_owned();
    let attempt_key_1 = first
        .body
        .get("attempt_key")
        .and_then(Value::as_str)
        .ok_or("missing attempt_key")?;
    assert_eq!(attempt_key_1, format!("{fingerprint}:1"));
    let work_id_1 = first
        .body
        .get("work_identity")
        .and_then(Value::as_str)
        .ok_or("missing work_identity")?;
    assert_eq!(work_id_1.len(), 64);

    // 2. Duplicate while active -> HTTP 200, enqueued: false, SkipActiveDuplicate.
    let dup = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/remediate/apply",
        Some(json!({ "policy": policy, "report": sample_remediation_report() })),
        105_000,
    );
    assert_eq!(dup.status, 200, "body: {:?}", dup.body);
    assert_eq!(
        dup.body.get("enqueued").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        dup.body
            .pointer("/decision/outcome")
            .and_then(Value::as_str),
        Some("skip_active_duplicate")
    );

    // Mark attempt #1 inactive so cooldown logic is exercised.
    {
        let mut implementer = service.store.open_route("POST /v1/remediate/apply")?;
        implementer.record_remediation_attempt(
            &RemediationAttemptRecord {
                fingerprint: fingerprint.clone(),
                candidate_id: "cand-live-remediate-1".to_owned(),
                attempt_number: 1,
                started_ms: 100_000,
                active: false,
            },
            "OnixResearch/kiln",
            "main",
            "0123456789abcdef0123456789abcdef01234567",
            Some(work_id_1),
            "repair attempt 1 finished",
        )?;
    }

    // 3. Within cooldown window -> HTTP 200, DeferCooldown.
    let cooldown = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/remediate/apply",
        Some(json!({ "policy": policy, "report": sample_remediation_report() })),
        120_000,
    );
    assert_eq!(cooldown.status, 200, "body: {:?}", cooldown.body);
    assert_eq!(
        cooldown.body.get("enqueued").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        cooldown
            .body
            .pointer("/decision/outcome")
            .and_then(Value::as_str),
        Some("defer_cooldown")
    );

    // 4. After cooldown elapses -> attempt #2 enqueues (HTTP 201).
    let second = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/remediate/apply",
        Some(json!({ "policy": policy, "report": sample_remediation_report() })),
        170_000,
    );
    assert_eq!(second.status, 201, "body: {:?}", second.body);
    assert_eq!(
        second.body.get("enqueued").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        second.body.get("attempt_key").and_then(Value::as_str),
        Some(format!("{fingerprint}:2").as_str())
    );
    let work_id_2 = second
        .body
        .get("work_identity")
        .and_then(Value::as_str)
        .ok_or("missing second work_identity")?;

    // Mark attempt #2 inactive -> budget (2) is now exhausted -> EscalateOperator.
    {
        let mut implementer = service.store.open_route("POST /v1/remediate/apply")?;
        implementer.record_remediation_attempt(
            &RemediationAttemptRecord {
                fingerprint: fingerprint.clone(),
                candidate_id: "cand-live-remediate-1".to_owned(),
                attempt_number: 2,
                started_ms: 170_000,
                active: false,
            },
            "OnixResearch/kiln",
            "main",
            "0123456789abcdef0123456789abcdef01234567",
            Some(work_id_2),
            "repair attempt 2 finished",
        )?;
    }

    let escalated = call(
        &service,
        COORDINATOR,
        "POST",
        "/v1/remediate/apply",
        Some(json!({ "policy": policy, "report": sample_remediation_report() })),
        250_000,
    );
    assert_eq!(escalated.status, 200, "body: {:?}", escalated.body);
    assert_eq!(
        escalated.body.get("enqueued").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        escalated
            .body
            .pointer("/decision/outcome")
            .and_then(Value::as_str),
        Some("escalate_operator")
    );
    Ok(())
}

#[test]
fn compute_scale_plan_and_apply_cover_fail_closed_and_live_microvm_leases() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_enrollment(dir.path())?;
    let base_doc = config(dir.path(), &FAKE_TAILSCALE);
    let fail_closed_service =
        Service::new(FleetConfig::from_json(&serde_json::to_vec(&base_doc)?)?)?;

    // 405 checks on wrong HTTP methods.
    assert_eq!(
        call(
            &fail_closed_service,
            COORDINATOR,
            "GET",
            "/v1/compute/scale/plan",
            None,
            10_000
        )
        .status,
        405
    );
    assert_eq!(
        call(
            &fail_closed_service,
            COORDINATOR,
            "GET",
            "/v1/compute/scale/apply",
            None,
            10_000
        )
        .status,
        405
    );

    // Plan: scale-up (omitting observation.now_ms so server now_ms is applied).
    let plan_up = call(
        &fail_closed_service,
        PEER,
        "POST",
        "/v1/compute/scale/plan",
        Some(json!({
            "spec": sample_autoscale_spec(1_000),
            "observation": {
                "queue_depth": 6,
                "active_workers": 1,
                "idle_workers": 0,
                "pressure_permille": 400
            }
        })),
        100_000,
    );
    assert_eq!(plan_up.status, 200, "body: {:?}", plan_up.body);
    assert_eq!(
        plan_up
            .body
            .pointer("/decision/action")
            .and_then(Value::as_str),
        Some("scale_up")
    );
    assert_eq!(
        plan_up
            .body
            .pointer("/decision/delta")
            .and_then(Value::as_u64),
        Some(2)
    );

    // Plan: hold.
    let plan_hold = call(
        &fail_closed_service,
        PEER,
        "POST",
        "/v1/compute/scale/plan",
        Some(json!({
            "spec": sample_autoscale_spec(1_000),
            "observation": {
                "queue_depth": 2,
                "active_workers": 1,
                "idle_workers": 0,
                "pressure_permille": 200
            }
        })),
        100_000,
    );
    assert_eq!(plan_hold.status, 200);
    assert_eq!(
        plan_hold
            .body
            .pointer("/decision/action")
            .and_then(Value::as_str),
        Some("hold")
    );

    // Plan: cooldown active.
    let plan_cooldown = call(
        &fail_closed_service,
        PEER,
        "POST",
        "/v1/compute/scale/plan",
        Some(json!({
            "spec": sample_autoscale_spec(1_000),
            "observation": {
                "queue_depth": 6,
                "active_workers": 1,
                "idle_workers": 0,
                "pressure_permille": 400,
                "last_scale_ms": 90_000
            }
        })),
        100_000,
    );
    assert_eq!(plan_cooldown.status, 200);
    assert_eq!(
        plan_cooldown
            .body
            .pointer("/decision/action")
            .and_then(Value::as_str),
        Some("cooldown_active")
    );

    // Plan: budget capped (max_hourly_budget_cents = 100 -> max 1 affordable worker).
    let plan_budget = call(
        &fail_closed_service,
        PEER,
        "POST",
        "/v1/compute/scale/plan",
        Some(json!({
            "spec": sample_autoscale_spec(100),
            "observation": {
                "queue_depth": 6,
                "active_workers": 1,
                "idle_workers": 0,
                "pressure_permille": 400
            }
        })),
        100_000,
    );
    assert_eq!(plan_budget.status, 200);
    assert_eq!(
        plan_budget
            .body
            .pointer("/decision/action")
            .and_then(Value::as_str),
        Some("budget_capped")
    );

    // Plan: invalid spec returns 400.
    let mut bad_spec = sample_autoscale_spec(1_000);
    if let Some(obj) = bad_spec.as_object_mut() {
        obj.insert("max_scale_step".to_owned(), json!(0));
    }
    assert_eq!(
        call(
            &fail_closed_service,
            COORDINATOR,
            "POST",
            "/v1/compute/scale/plan",
            Some(json!({
                "spec": bad_spec,
                "observation": {
                    "queue_depth": 2,
                    "active_workers": 1,
                    "idle_workers": 0,
                    "pressure_permille": 100
                }
            })),
            100_000,
        )
        .status,
        400
    );

    // Apply without autoscale_state_dir: non-operator gets 403, operator scale-up fails closed with 409.
    assert_eq!(
        call(
            &fail_closed_service,
            PEER,
            "POST",
            "/v1/compute/scale/apply",
            Some(json!({
                "spec": sample_autoscale_spec(1_000),
                "observation": {
                    "queue_depth": 6,
                    "active_workers": 1,
                    "idle_workers": 0,
                    "pressure_permille": 400
                }
            })),
            100_000,
        )
        .status,
        403
    );
    let refused = call(
        &fail_closed_service,
        COORDINATOR,
        "POST",
        "/v1/compute/scale/apply",
        Some(json!({
            "spec": sample_autoscale_spec(1_000),
            "observation": {
                "queue_depth": 6,
                "active_workers": 1,
                "idle_workers": 0,
                "pressure_permille": 400
            }
        })),
        100_000,
    );
    assert_eq!(refused.status, 409, "body: {:?}", refused.body);
    assert_eq!(
        refused.body.get("code").and_then(Value::as_str),
        Some("compute_provisioner_unavailable")
    );

    // Hold under fail-closed provisioner succeeds cleanly with applied: false.
    let hold_apply = call(
        &fail_closed_service,
        COORDINATOR,
        "POST",
        "/v1/compute/scale/apply",
        Some(json!({
            "spec": sample_autoscale_spec(1_000),
            "observation": {
                "queue_depth": 2,
                "active_workers": 1,
                "idle_workers": 0,
                "pressure_permille": 200
            }
        })),
        100_000,
    );
    assert_eq!(hold_apply.status, 200);
    assert_eq!(
        hold_apply
            .body
            .pointer("/report/applied")
            .and_then(Value::as_bool),
        Some(false)
    );

    // Configure live autoscale_state_dir and verify atomic worker lease creation & teardown.
    let autoscale_dir = dir.path().join("autoscale-state");
    let mut live_doc = base_doc;
    if let Some(obj) = live_doc.as_object_mut() {
        obj.insert("autoscale_state_dir".to_owned(), json!(autoscale_dir));
    }
    let live_service = Service::new(FleetConfig::from_json(&serde_json::to_vec(&live_doc)?)?)?;

    let scaled_up = call(
        &live_service,
        COORDINATOR,
        "POST",
        "/v1/compute/scale/apply",
        Some(json!({
            "spec": sample_autoscale_spec(1_000),
            "observation": {
                "queue_depth": 6,
                "active_workers": 0,
                "idle_workers": 0,
                "pressure_permille": 400
            }
        })),
        200_000,
    );
    assert_eq!(scaled_up.status, 200, "body: {:?}", scaled_up.body);
    assert_eq!(
        scaled_up
            .body
            .pointer("/report/applied")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        scaled_up
            .body
            .pointer("/report/provisioned")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(3)
    );

    let inspector = LocalMicroVmProvisioner::new(autoscale_dir)?;
    assert_eq!(inspector.active_workers("nix-builders")?.len(), 3);

    let scaled_down = call(
        &live_service,
        COORDINATOR,
        "POST",
        "/v1/compute/scale/apply",
        Some(json!({
            "spec": sample_autoscale_spec(1_000),
            "observation": {
                "queue_depth": 0,
                "active_workers": 1,
                "idle_workers": 2,
                "pressure_permille": 50,
                "last_scale_ms": 200_000
            }
        })),
        300_000,
    );
    assert_eq!(scaled_down.status, 200, "body: {:?}", scaled_down.body);
    assert_eq!(
        scaled_down
            .body
            .pointer("/report/applied")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        scaled_down
            .body
            .pointer("/report/retired")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(inspector.active_workers("nix-builders")?.len(), 1);
    Ok(())
}

#[test]
fn dispatcher_autonomous_reconcile_and_wal_mode_wiring() -> TestResult {
    let dir = tempfile::tempdir()?;
    write_enrollment(dir.path())?;
    let doc = config(dir.path(), &FAKE_TAILSCALE);

    // Service::new defaults to rollback journal; Service::new_with_wal enables WAL explicitly.
    let rollback_service = Service::new(FleetConfig::from_json(&serde_json::to_vec(&doc)?)?)?;
    assert!(!rollback_service.store.wal_mode());

    let wal_service = Arc::new(Service::new_with_wal(
        FleetConfig::from_json(&serde_json::to_vec(&doc)?)?,
        true,
    )?);
    assert!(wal_service.store.wal_mode());

    let mut dispatcher = Dispatcher::new(Arc::clone(&wal_service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    // Default autonomous_reconcile=false tick succeeds cleanly.
    let tick_off = dispatcher.tick(50_000)?;
    assert_eq!(tick_off.free_slots, 0);

    // Enable autonomous_reconcile live via POST /v1/config/reload and tick again.
    let toggle = call(
        &wal_service,
        COORDINATOR,
        "POST",
        "/v1/config/reload",
        Some(json!({ "autonomous_reconcile": true })),
        51_000,
    );
    assert_eq!(toggle.status, 200);
    assert!(wal_service.live_policy_snapshot().autonomous_reconcile);

    let tick_on = dispatcher.tick(52_000)?;
    assert_eq!(tick_on.free_slots, 0);
    Ok(())
}
