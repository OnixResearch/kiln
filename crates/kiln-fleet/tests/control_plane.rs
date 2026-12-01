#![cfg(unix)]

mod common;

use std::path::PathBuf;
use std::sync::LazyLock;

use common::{COORDINATOR, PEER, config, executable, write_enrollment};
use kiln_fleet::api::Service;
use kiln_fleet::config::FleetConfig;
use kiln_fleet::http::Request;
use kiln_fleet_core::finalizers::{FinalizerCommand, FinalizerKey, TargetOutcome};
use serde_json::{Value, json};
use tempfile::TempDir;

const PEER_TWO: &str = "aspen1";

static FAKE_TAILSCALE: LazyLock<PathBuf> = LazyLock::new(|| {
    executable(
        "tailscale",
        "#!/bin/sh\nprintf '{\"Node\":{\"Name\":\"aspen3-1.bison-tailor.ts.net.\"}}\\n'\n",
    )
});

fn test_service() -> (TempDir, Service) {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    write_enrollment(dir.path()).unwrap_or_else(|e| unreachable!("enrollment failed: {e}"));
    let document = config(dir.path(), &FAKE_TAILSCALE);
    let bytes = serde_json::to_vec(&document).unwrap_or_else(|_| unreachable!());
    let fleet_config =
        FleetConfig::from_json(&bytes).unwrap_or_else(|e| unreachable!("config failed: {e}"));
    let service =
        Service::new(fleet_config).unwrap_or_else(|e| unreachable!("service init failed: {e}"));
    (dir, service)
}

fn req(method: &str, path: &str, query: Option<&str>, body: Option<Value>) -> Request {
    Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.map(str::to_owned),
        body: body
            .map(|v| serde_json::to_vec(&v).unwrap_or_else(|_| unreachable!()))
            .unwrap_or_default(),
        authorization: None,
        if_none_match: None,
    }
}

#[test]
fn drift_spec_cas_status_and_snapshot_work_end_to_end() {
    let (_dir, service) = test_service();
    let now = 1_700_000_000_000;

    // 1. Set machine spec for aspen3 (spec_generation becomes 1).
    let r1 = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(json!({
                "target_rev": "abc123def",
                "target_flake_ref": "github:onixcomputer/onix-core/abc123def",
                "expected_generation": 0
            })),
        ),
        now,
    );
    assert_eq!(r1.status, 200, "{}", r1.body);
    assert_eq!(r1.body["spec"]["spec_generation"], 1);
    let rv1 = r1.body["rv"].as_u64().unwrap_or(0);
    assert!(rv1 >= 1);

    // 2. Negative: stale expected_generation returns 409 Conflict without mutating.
    let stale = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(json!({
                "target_rev": "zzz999",
                "target_flake_ref": "github:onixcomputer/onix-core/zzz999",
                "expected_generation": 0
            })),
        ),
        now + 10,
    );
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert_eq!(stale.body["code"], "fleet_drift_generation_stale");

    // 3. Report lagging status -> Drifted.
    let status_lag = service.route(
        PEER,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(json!({
                "observed_rev": "old000",
                "observed_generation": 0,
                "system_path": "/nix/store/old-system",
                "conditions": [{
                    "kind": "ready",
                    "status": "true",
                    "observed_generation": 0,
                    "reason": "booted",
                    "updated_ms": now + 20
                }]
            })),
        ),
        now + 20,
    );
    assert_eq!(status_lag.status, 200, "{}", status_lag.body);
    assert_eq!(status_lag.body["report"]["drift"]["state"], "drifted");

    // 4. Report matching status with Ready=True -> InSync.
    let status_ok = service.route(
        PEER,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(json!({
                "observed_rev": "abc123def",
                "observed_generation": 1,
                "system_path": "/nix/store/new-system",
                "conditions": [
                    {
                        "kind": "ready",
                        "status": "true",
                        "observed_generation": 1,
                        "reason": "deployed",
                        "updated_ms": now + 30
                    },
                    {
                        "kind": "smoke_passed",
                        "status": "true",
                        "observed_generation": 1,
                        "reason": "smoke_ok",
                        "updated_ms": now + 30
                    }
                ]
            })),
        ),
        now + 30,
    );
    assert_eq!(status_ok.status, 200, "{}", status_ok.body);
    assert_eq!(status_ok.body["report"]["drift"]["state"], "in_sync");

    // 5. GET /v1/snapshot returns unified single-call snapshot with drift & head_rv.
    let snap = service.route(
        COORDINATOR,
        &req("GET", "/v1/snapshot", None, None),
        now + 40,
    );
    assert_eq!(snap.status, 200, "{}", snap.body);
    assert_eq!(snap.body["drift"]["aspen3"]["drift"]["state"], "in_sync");
    assert!(snap.body["head_rv"].as_u64().unwrap_or(0) >= 3);
    assert!(snap.body["claims"]["claims"].is_array());
    assert!(snap.body["machines"]["machines"].is_array());
}

#[test]
fn cordon_fdb_quorum_taints_and_degraded_uncordon_guard_work() {
    let (_dir, service) = test_service();
    let now = 1_700_000_000_000;

    // Configure FDB: max_unavailable=1 across aspen1 & aspen3.
    let fdb = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/disruption-budgets",
            None,
            Some(json!({
                "disruption_budgets": [{
                    "name": "aspen-pool",
                    "hosts": [PEER, PEER_TWO],
                    "max_unavailable": 1
                }]
            })),
        ),
        now,
    );
    assert_eq!(fdb.status, 200, "{}", fdb.body);

    // Cordon aspen3 succeeds.
    let c1 = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/cordon",
            None,
            Some(json!({ "reason": "nixos deploy" })),
        ),
        now + 10,
    );
    assert_eq!(c1.status, 200, "{}", c1.body);

    // Negative: cordoning aspen1 breaches FDB -> 409!
    let c2 = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen1/cordon",
            None,
            Some(json!({ "reason": "concurrent deploy" })),
        ),
        now + 20,
    );
    assert_eq!(c2.status, 409, "{}", c2.body);
    assert_eq!(c2.body["code"], "fleet_disruption_budget_exceeded");

    // Negative: whole-machine claim on aspen1 also breaches FDB -> 409!
    let claim_breach = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/claims",
            None,
            Some(json!({
                "scope": "aspen1 system",
                "tool": "onix-deploy",
                "session": "s1",
                "purpose": "deploy aspen1",
                "lease_minutes": 15
            })),
        ),
        now + 25,
    );
    assert_eq!(claim_breach.status, 409, "{}", claim_breach.body);
    assert_eq!(
        claim_breach.body["code"],
        "fleet_disruption_budget_exceeded"
    );

    // Mark aspen3 Degraded -> uncordon MUST fail with 409!
    let _ = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(json!({
                "target_rev": "rev1",
                "target_flake_ref": "github:onixcomputer/onix-core/rev1"
            })),
        ),
        now + 30,
    );
    let _ = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(json!({
                "observed_rev": "rev1",
                "observed_generation": 1,
                "conditions": [{
                    "kind": "smoke_passed",
                    "status": "false",
                    "observed_generation": 1,
                    "reason": "unit failed",
                    "updated_ms": now + 35
                }]
            })),
        ),
        now + 35,
    );
    let uncordon_denied = service.route(
        COORDINATOR,
        &req("POST", "/v1/machines/aspen3/uncordon", None, None),
        now + 40,
    );
    assert_eq!(uncordon_denied.status, 409, "{}", uncordon_denied.body);
    assert_eq!(uncordon_denied.body["code"], "fleet_machine_degraded");

    // Clear degraded condition -> uncordon succeeds!
    let _ = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(json!({
                "observed_rev": "rev1",
                "observed_generation": 1,
                "conditions": [{
                    "kind": "ready",
                    "status": "true",
                    "observed_generation": 1,
                    "reason": "healthy",
                    "updated_ms": now + 45
                }]
            })),
        ),
        now + 45,
    );
    let uncordon_ok = service.route(
        COORDINATOR,
        &req("POST", "/v1/machines/aspen3/uncordon", None, None),
        now + 50,
    );
    assert_eq!(uncordon_ok.status, 200, "{}", uncordon_ok.body);

    // Non-operator peer cannot set taints (403).
    let non_op = service.route(
        PEER,
        &req(
            "POST",
            "/v1/machines/aspen3/taints",
            None,
            Some(json!({ "taints": [] })),
        ),
        now + 55,
    );
    assert_eq!(non_op.status, 403, "{}", non_op.body);
}

#[test]
fn finalizers_and_watch_stream_json_and_sse_work() {
    let (_dir, service) = test_service();
    let now = 1_700_000_000_000;

    // Attach two finalizers and move to Terminating via store.
    let mut store = service
        .store
        .open_coordinator()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let attempt_id = "attempt-test-001";
    let _ = store
        .fleet_step_finalizer(
            attempt_id,
            FinalizerCommand::Attach {
                key: FinalizerKey::WorktreePruned,
            },
            now,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
    let _ = store
        .fleet_step_finalizer(
            attempt_id,
            FinalizerCommand::Attach {
                key: FinalizerKey::ClaimReleased,
            },
            now + 1,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
    let _ = store
        .fleet_step_finalizer(
            attempt_id,
            FinalizerCommand::RequestFinish {
                target: TargetOutcome::Succeeded,
                now_ms: now + 2,
            },
            now + 2,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));

    // Confirm first finalizer via HTTP API.
    let confirm = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/finalizers/attempt-test-001/confirm",
            None,
            Some(json!({ "key": "worktree_pruned" })),
        ),
        now + 10,
    );
    assert_eq!(confirm.status, 200, "{}", confirm.body);
    assert_eq!(confirm.body["finalizer"]["phase"]["phase"], "terminating");

    // Force-clear remaining finalizer with operator audit -> Terminal!
    let fc = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/finalizers/attempt-test-001/force-clear",
            None,
            Some(json!({
                "key": "claim_released",
                "reason": "manual verified cleanup"
            })),
        ),
        now + 20,
    );
    assert_eq!(fc.status, 200, "{}", fc.body);
    assert_eq!(fc.body["finalizer"]["phase"]["phase"], "terminal");
    assert_eq!(fc.body["finalizer"]["phase"]["force_cleared"], true);

    // Watch JSON from rv=0 returns all committed events in strict order.
    let watch_json = service.route(
        COORDINATOR,
        &req("GET", "/v1/watch", Some("since=0"), None),
        now + 30,
    );
    assert_eq!(watch_json.status, 200, "{}", watch_json.body);
    let events = watch_json.body["events"]
        .as_array()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(events.len(), 5);
    assert_eq!(watch_json.body["head_rv"], 5);

    // Watch SSE format returns text/event-stream with bookmark frame.
    let watch_sse = service.route(
        COORDINATOR,
        &req("GET", "/v1/watch", Some("since=3&format=sse"), None),
        now + 35,
    );
    assert_eq!(watch_sse.status, 200);
    let sse_text = watch_sse.sse.as_deref().unwrap_or("");
    assert!(sse_text.contains("id: 4\nevent: watch\n"), "{sse_text}");
    assert!(sse_text.contains("id: 5\nevent: bookmark\n"), "{sse_text}");

    // Negative: cursor ahead of head_rv -> 400.
    let ahead = service.route(
        COORDINATOR,
        &req("GET", "/v1/watch", Some("since=999"), None),
        now + 40,
    );
    assert_eq!(ahead.status, 400, "{}", ahead.body);
}

#[test]
fn store_pools_sqlite_connections_and_seeds_static_fdb_and_taints() {
    let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    write_enrollment(dir.path()).unwrap_or_else(|e| unreachable!("enrollment failed: {e}"));
    let mut document = config(dir.path(), &FAKE_TAILSCALE);
    document["disruption_budgets"] = json!([
        {
            "name": "core-pool",
            "hosts": ["aspen3", "aspen1"],
            "max_unavailable": 1
        }
    ]);
    document["taints"] = json!({
        "aspen3": [
            { "key": "hardware/gpu", "value": "rtx", "effect": "PreferNoSchedule" }
        ]
    });
    let bytes = serde_json::to_vec(&document).unwrap_or_else(|_| unreachable!());
    let fleet_config =
        FleetConfig::from_json(&bytes).unwrap_or_else(|e| unreachable!("config failed: {e}"));
    let service =
        Service::new(fleet_config).unwrap_or_else(|e| unreachable!("service init failed: {e}"));

    // Startup seeding returned its pooled connection to the idle pool.
    assert!(service.store.pooled_count() >= 1);

    let now = 1_700_000_000_000;
    let budgets = service.route(
        COORDINATOR,
        &req("GET", "/v1/disruption-budgets", None, None),
        now,
    );
    assert_eq!(budgets.status, 200, "{}", budgets.body);
    assert_eq!(
        budgets.body["disruption_budgets"][0]["name"],
        json!("core-pool")
    );

    let snap = service.route(
        COORDINATOR,
        &req("GET", "/v1/snapshot", None, None),
        now + 1,
    );
    assert_eq!(snap.status, 200, "{}", snap.body);
    let aspen3 = snap.body["machines"]["machines"]
        .as_array()
        .and_then(|arr| arr.iter().find(|m| m["machine"] == "aspen3"))
        .unwrap_or_else(|| unreachable!("aspen3 missing in {}", snap.body));
    assert_eq!(aspen3["taints"].as_array().map(Vec::len), Some(1));

    // Sequential route calls reuse the pooled SQLite connection without leaking.
    let before = service.store.pooled_count();
    for step in 0..8_u64 {
        let resp = service.route(
            COORDINATOR,
            &req("GET", "/v1/disruption-budgets", None, None),
            now + 10 + step,
        );
        assert_eq!(resp.status, 200);
    }
    assert_eq!(service.store.pooled_count(), before);
}

#[test]
fn watch_and_version_long_poll_wake_immediately_on_mutation() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let (_dir, service) = test_service();
    let service = Arc::new(service);
    let now = 1_700_000_000_000;

    // Negative: wait_ms exceeding MAX_WATCH_WAIT_MS is refused with 400.
    let bad_wait = service.route(
        COORDINATOR,
        &req("GET", "/v1/watch", Some("since=0&wait_ms=99999"), None),
        now,
    );
    assert_eq!(bad_wait.status, 400, "{}", bad_wait.body);
    let bad_after = service.route(
        COORDINATOR,
        &req(
            "GET",
            "/v1/version",
            Some("after=not-hex&wait_ms=100"),
            None,
        ),
        now,
    );
    assert_eq!(bad_after.status, 400, "{}", bad_after.body);

    // Spawn a thread that performs a cordon mutation 40ms later.
    let writer = Arc::clone(&service);
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        let resp = writer.route(
            COORDINATOR,
            &req(
                "POST",
                "/v1/machines/aspen3/cordon",
                None,
                Some(json!({ "reason": "wakeup test" })),
            ),
            now + 50,
        );
        assert_eq!(resp.status, 200, "{}", resp.body);
    });

    let started = Instant::now();
    let watched = service.route(
        COORDINATOR,
        &req("GET", "/v1/watch", Some("since=0&wait_ms=5000"), None),
        now + 1,
    );
    let elapsed = started.elapsed();
    handle.join().unwrap_or_else(|_| unreachable!());

    assert_eq!(watched.status, 200, "{}", watched.body);
    assert!(
        watched.body["head_rv"].as_u64().unwrap_or(0) >= 1,
        "{}",
        watched.body
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "long-poll should wake immediately on mutation, took {elapsed:?}"
    );
}

#[test]
fn reconcile_plan_is_read_only_plans_drifted_wave_and_halts_on_degraded() {
    let (_dir, service) = test_service();
    let now = 1_700_000_000_000;

    // 1. Configure aspen3 spec + lagging status -> Drifted.
    let spec = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen3/spec",
            None,
            Some(json!({
                "target_rev": "rev-2",
                "target_flake_ref": "github:onixcomputer/onix-core/rev-2",
                "expected_generation": 0
            })),
        ),
        now,
    );
    assert_eq!(spec.status, 200, "{}", spec.body);

    let status_lag = service.route(
        PEER,
        &req(
            "POST",
            "/v1/machines/aspen3/status",
            None,
            Some(json!({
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
        ),
        now + 5,
    );
    assert_eq!(status_lag.status, 200, "{}", status_lag.body);
    assert_eq!(status_lag.body["report"]["drift"]["state"], "drifted");

    // 2. Attach one terminating finalizer obligation via store.
    let attempt_id = "attempt-reconcile-001";
    {
        let mut store = service
            .store
            .open_coordinator()
            .unwrap_or_else(|e| unreachable!("{e}"));
        let _ = store
            .fleet_step_finalizer(
                attempt_id,
                FinalizerCommand::Attach {
                    key: FinalizerKey::WorktreePruned,
                },
                now + 6,
            )
            .unwrap_or_else(|e| unreachable!("{e}"));
        let _ = store
            .fleet_step_finalizer(
                attempt_id,
                FinalizerCommand::RequestFinish {
                    target: TargetOutcome::Succeeded,
                    now_ms: now + 7,
                },
                now + 7,
            )
            .unwrap_or_else(|e| unreachable!("{e}"));
    }

    let snap_before = service.route(
        COORDINATOR,
        &req("GET", "/v1/snapshot", None, None),
        now + 8,
    );
    assert_eq!(snap_before.status, 200, "{}", snap_before.body);
    let head_rv_before = snap_before.body["head_rv"].clone();
    let claims_before = snap_before.body["claims"]["claims"].clone();

    // 3. Dry-run GET /v1/reconcile/plan plans AcquireDeployClaim for aspen3 and ExecuteCleanup for the finalizer.
    let plan = service.route(
        COORDINATOR,
        &req("GET", "/v1/reconcile/plan", None, None),
        now + 10,
    );
    assert_eq!(plan.status, 200, "{}", plan.body);
    assert_eq!(plan.body["dry_run"], json!(true));
    assert_eq!(plan.body["observed_ms"], json!(now + 10));
    assert_eq!(plan.body["drift_plan"]["drifted_hosts"], json!(["aspen3"]));
    assert_eq!(
        plan.body["drift_plan"]["actions"],
        json!([{
            "acquire_deploy_claim": {
                "machine": "aspen3",
                "target_rev": "rev-2",
                "spec_generation": 1
            }
        }])
    );
    assert_eq!(
        plan.body["finalizer_plan"]["terminating_attempts"],
        json!(1)
    );
    assert_eq!(
        plan.body["finalizer_plan"]["actions"],
        json!([{
            "execute_cleanup": {
                "attempt_id": attempt_id,
                "key": "worktree_pruned",
                "attempt_number": 1
            }
        }])
    );

    // Negative: POST /v1/reconcile/plan is refused with 405.
    let method_denied = service.route(
        COORDINATOR,
        &req("POST", "/v1/reconcile/plan", None, Some(json!({}))),
        now + 11,
    );
    assert_eq!(method_denied.status, 405, "{}", method_denied.body);

    // Read-only guarantee: head_rv and claims are unchanged.
    let snap_after = service.route(
        COORDINATOR,
        &req("GET", "/v1/snapshot", None, None),
        now + 12,
    );
    assert_eq!(snap_after.status, 200, "{}", snap_after.body);
    assert_eq!(snap_after.body["head_rv"], head_rv_before);
    assert_eq!(snap_after.body["claims"]["claims"], claims_before);

    // 4. Mark aspen1 Degraded -> reconcile plan immediately emits HaltRollout with zero deploy actions.
    let spec_aspen1 = service.route(
        COORDINATOR,
        &req(
            "POST",
            "/v1/machines/aspen1/spec",
            None,
            Some(json!({
                "target_rev": "rev-2",
                "target_flake_ref": "github:onixcomputer/onix-core/rev-2",
                "expected_generation": 0
            })),
        ),
        now + 15,
    );
    assert_eq!(spec_aspen1.status, 200, "{}", spec_aspen1.body);

    let status_degraded = service.route(
        PEER_TWO,
        &req(
            "POST",
            "/v1/machines/aspen1/status",
            None,
            Some(json!({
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
        ),
        now + 16,
    );
    assert_eq!(status_degraded.status, 200, "{}", status_degraded.body);
    assert_eq!(status_degraded.body["report"]["drift"]["state"], "degraded");

    let snap_degraded_before = service.route(
        COORDINATOR,
        &req("GET", "/v1/snapshot", None, None),
        now + 17,
    );
    assert_eq!(snap_degraded_before.status, 200);
    let head_rv_degraded = snap_degraded_before.body["head_rv"].clone();
    let claims_degraded = snap_degraded_before.body["claims"]["claims"].clone();

    let halted = service.route(
        COORDINATOR,
        &req("GET", "/v1/reconcile/plan", None, None),
        now + 20,
    );
    assert_eq!(halted.status, 200, "{}", halted.body);
    assert_eq!(
        halted.body["drift_plan"]["degraded_hosts"],
        json!(["aspen1"])
    );
    assert_eq!(
        halted.body["drift_plan"]["actions"],
        json!([{
            "halt_rollout": {
                "reason": {
                    "degraded_hosts": {
                        "hosts": ["aspen1"]
                    }
                }
            }
        }])
    );

    let snap_degraded_after = service.route(
        COORDINATOR,
        &req("GET", "/v1/snapshot", None, None),
        now + 21,
    );
    assert_eq!(snap_degraded_after.status, 200);
    assert_eq!(snap_degraded_after.body["head_rv"], head_rv_degraded);
    assert_eq!(
        snap_degraded_after.body["claims"]["claims"],
        claims_degraded
    );
}
