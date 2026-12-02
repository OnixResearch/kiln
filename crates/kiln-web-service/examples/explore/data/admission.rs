//! Synthetic fair-admission, quota accounts, serving readiness, and attempt telemetry payload.

fn policy_json() -> serde_json::Value {
    let policy_id = crate::app::hex_id("synthetic-admission-policy-v1");
    serde_json::json!({
        "identity": policy_id,
        "version": 1,
        "accounting_basis": "kiln_tokens_v1",
        "strategy": "drf",
        "strategy_weights": null,
        "bounds": {
            "max_items": 100,
            "max_bytes": 1_048_576,
            "max_active": 4,
            "max_children": 8
        },
        "shares": {
            "platform": 60,
            "release": 40
        },
        "group_limits": [],
        "serving": null
    })
}

fn accounts_json(now: u64) -> serde_json::Value {
    let root_account = crate::app::hex_id("synthetic-admission-account-platform");
    let child_account = crate::app::hex_id("synthetic-admission-account-cairn");
    serde_json::json!([
        {
            "identity": root_account,
            "parent": null,
            "parent_attempt": null,
            "root": root_account,
            "depth": 0,
            "tenant": "platform",
            "campaign": "platform-root",
            "deadline_ms": now.saturating_add(86_400_000),
            "revoked": false,
            "allocated": {"tokens": 500_000, "attempts": 16},
            "transferred_out": {"tokens": 150_000, "attempts": 4},
            "available": {"tokens": 270_000, "attempts": 10},
            "held": {"tokens": 30_000, "attempts": 1},
            "tentative": {},
            "unknown": {},
            "consumed": {"tokens": 50_000, "attempts": 1},
            "settled_measured": {"tokens": 50_000},
            "settled_unknown": {},
            "children": 1
        },
        {
            "identity": child_account,
            "parent": root_account,
            "parent_attempt": null,
            "root": root_account,
            "depth": 1,
            "tenant": "platform",
            "campaign": crate::state::camp::SELECTED_ID,
            "deadline_ms": now.saturating_add(43_200_000),
            "revoked": false,
            "allocated": {"tokens": 150_000, "attempts": 4},
            "transferred_out": {},
            "available": {"tokens": 108_000, "attempts": 2},
            "held": {"tokens": 22_000, "attempts": 1},
            "tentative": {},
            "unknown": {},
            "consumed": {"tokens": 20_000, "attempts": 1},
            "settled_measured": {"tokens": 18_500},
            "settled_unknown": {"tokens": 1_500},
            "children": 0
        }
    ])
}

fn serving_json(now: u64) -> serde_json::Value {
    let serving_scope = crate::app::hex_id("synthetic-serving-scope-default");
    serde_json::json!([
        {
            "provider": "synthetic-animus-pool",
            "scope": serving_scope,
            "bounds": {
                "scope": "synthetic-pool",
                "max_ongoing": 4,
                "max_queued": 8
            },
            "readiness": "ready",
            "origin": "serving_owner",
            "remaining_slots": 3,
            "queued": 1,
            "observed_at_ms": now.saturating_sub(2_000),
            "valid_until_ms": now.saturating_add(crate::data::SERVING_VALIDITY_WINDOW_MS),
            "source_generation": 7,
            "sequence": 12,
            "deployment_generation": 1
        }
    ])
}

fn recorded_metric_json(now: u64) -> serde_json::Value {
    let attempt_active = "d".repeat(64);
    let work_ready = "a".repeat(64);
    serde_json::json!({
        "attempt_id": attempt_active,
        "fence": 1,
        "work_id": work_ready,
        "work_revision": 1,
        "phase": "executing",
        "open": true,
        "recorded": true,
        "telemetry_source": "metrics_receipt",
        "claimed_at_ms": now.saturating_sub(900_000),
        "observed_at_ms": now.saturating_sub(2_000),
        "ended_at_ms": null,
        "wall_time_ms": 898_000,
        "tokens": 18_500,
        "tokens_status": "observed",
        "tokens_absence_reason": null,
        "model_turns": 6,
        "model_turns_status": "observed",
        "model_turns_absence_reason": null,
        "auxiliary_calls": 14,
        "auxiliary_calls_status": "observed",
        "auxiliary_calls_absence_reason": null,
        "harness": "antigravity",
        "model": "synthetic-model",
        "worker_terminal": null,
        "verification_outcome": null
    })
}

fn unrecorded_metric_json(now: u64) -> serde_json::Value {
    let attempt_unrecorded = crate::app::hex_id("synthetic-fleet-attempt-stale-2");
    let work_stale = crate::app::hex_id("synthetic-fleet-work-stale-2");
    serde_json::json!({
        "attempt_id": attempt_unrecorded,
        "fence": 1,
        "work_id": work_stale,
        "work_revision": 1,
        "phase": "executing",
        "open": true,
        "recorded": false,
        "telemetry_source": "not_recorded",
        "claimed_at_ms": now.saturating_sub(1_200_000),
        "observed_at_ms": null,
        "ended_at_ms": null,
        "wall_time_ms": null,
        "tokens": null,
        "tokens_status": "absent",
        "tokens_absence_reason": "not_reported",
        "model_turns": null,
        "model_turns_status": "absent",
        "model_turns_absence_reason": "not_reported",
        "auxiliary_calls": null,
        "auxiliary_calls_status": "absent",
        "auxiliary_calls_absence_reason": "not_instrumented",
        "harness": "codex",
        "model": null,
        "worker_terminal": null,
        "verification_outcome": null
    })
}

pub(crate) fn payload_json(now: u64) -> serde_json::Value {
    serde_json::json!({
        "synthetic": true,
        "schema": crate::data::ADMISSION_SCHEMA,
        "configured": true,
        "policy": policy_json(),
        "accounts": accounts_json(now),
        "serving": serving_json(now),
        "queue_items": [],
        "attempt_metrics": [recorded_metric_json(now), unrecorded_metric_json(now)],
        "bounded": true,
        "truncated": false,
        "non_claims": [
            "Simulated fair-admission projection for website exploration only; confers no claim, reservation, or serving grant.",
            "Transfers reduce parent available quota and are never counted as consumption.",
            "Unrecorded AttemptMetrics telemetry stays null and is never zero-filled.",
            "Serving snapshots are wait evidence only and never replace owner request admission."
        ]
    })
}
