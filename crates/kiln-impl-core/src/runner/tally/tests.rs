mod cases;
mod groups;

use alloc::string::ToString;

pub(super) fn content(index: u64) -> alloc::string::String {
    alloc::format!("{index:064x}")
}

// Retained-ledger fixtures deliberately bypass admission: this module
// observes historical state, and must never establish authority from it.
pub(super) fn row(
    index: u64,
    claim: u64,
    elapsed: Option<u64>,
    phase: &str,
    terminal: Option<&str>,
    model_turns: Option<u64>,
    verification: Option<&str>,
) -> serde_json::Value {
    let worker = terminal.map(|terminal| {
        serde_json::json!({
            "terminal": terminal,
            "worker_profile": content(100),
            "harness": "omp",
            "model": "model-a",
            "usage": {
                "tokens": {"status": "absent", "reason": "not_reported"},
                "auxiliary_calls": {"status": "absent", "reason": "not_reported"},
                "model_turns": model_turns.map_or_else(
                    || serde_json::json!({"status": "absent", "reason": "not_instrumented"}),
                    |turns| serde_json::json!({"status": "observed", "turns": turns}),
                )
            }
        })
    });
    serde_json::json!({
        "schema": crate::ATTEMPT_SCHEMA,
        "identity": content(index),
        "canonical_key": content(index + 1000),
        "work_identity": content(index + 2000),
        "work_revision": 1,
        "ordinal": 1,
        "fence": index,
        "lease_until_ms": u64::MAX,
        "claimed_at_ms": claim,
        "ended_at_ms": elapsed.map(|elapsed| claim + elapsed),
        "phase": phase,
        "workflow": null,
        "candidate": null,
        "failure": null,
        "cause": null,
        "superseded_by": null,
        "worker_observation": worker,
        "verification_outcome": verification,
    })
}

pub(super) fn receipt(row: &mut serde_json::Value) {
    row["verification"] = serde_json::json!({
        "schema": crate::VERIFICATION_SCHEMA,
        "handoff": content(300),
        "work_identity": row["work_identity"],
        "work_revision": 1,
        "attempt": row["identity"],
        "fence": row["fence"],
        "candidate": {"contract_version": 1, "provider_namespace": "git", "native_kind": "commit", "native_id": "candidate"},
        "tree": {"contract_version": 1, "provider_namespace": "git", "native_kind": "tree", "native_id": "tree"},
        "verification_profile": content(400),
        "run": {
            "project": "kiln", "repository": "onix/kiln", "revision": "candidate",
            "run_id": "ci-pass", "ordinal": 1, "success": true, "full_run": true,
            "clean": true, "terminal": true,
            "checks": [{"name": "tests", "kind": "test", "outcome": "pass",
                        "artifact_digest": content(500)}]
        }
    });
}

pub(super) fn set_field(item: &mut serde_json::Value, path: &str, value: serde_json::Value) {
    let (parent, key) = path.rsplit_once('/').unwrap_or_else(|| unreachable!());
    item.pointer_mut(parent)
        .and_then(serde_json::Value::as_object_mut)
        .unwrap_or_else(|| unreachable!())
        .insert(key.to_string(), value);
}

pub(super) fn ledger(rows: alloc::vec::Vec<serde_json::Value>) -> crate::AttemptLedger {
    let attempts: serde_json::Map<alloc::string::String, serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            let identity = row
                .get("identity")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_else(|| unreachable!())
                .to_string();
            (identity, row)
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "fence_counter": 10, "attempts": attempts, "current": {}, "consumed": {}
    }))
    .unwrap_or_else(|error| unreachable!("fixture ledger: {error}"))
}

pub(super) fn observe(rows: alloc::vec::Vec<serde_json::Value>) -> super::AttemptReport {
    super::AttemptReport::observe(&ledger(rows), 0, u64::MAX)
        .unwrap_or_else(|error| unreachable!("report: {error:?}"))
}

pub(super) fn ratio(numerator: u64, denominator: u64) -> Option<super::AttemptRatio> {
    Some(super::AttemptRatio {
        numerator,
        denominator,
    })
}

pub(super) fn six_outcomes() -> alloc::vec::Vec<serde_json::Value> {
    let mut pass = row(
        1,
        10,
        Some(10),
        "verified",
        Some("completed"),
        Some(2),
        Some("verified"),
    );
    receipt(&mut pass);
    alloc::vec![
        pass,
        row(
            2,
            10,
            Some(20),
            "failed",
            Some("completed"),
            Some(3),
            Some("rejected"),
        ),
        row(
            3,
            10,
            Some(30),
            "failed",
            Some("failed"),
            Some(5),
            Some("unknown"),
        ),
        row(
            4,
            10,
            Some(40),
            "cancelled",
            Some("aborted"),
            Some(7),
            Some("incomplete"),
        ),
        row(5, 10, Some(50), "failed", Some("deadline"), Some(11), None),
        row(6, 10, Some(60), "blocked", None, None, None),
    ]
}

pub(super) fn metric_turns(item: &mut serde_json::Value, observation: crate::ModelTurnObservation) {
    let attempt: crate::ImplementationAttempt =
        serde_json::from_value(item.clone()).unwrap_or_else(|_| unreachable!());
    let usage = crate::AttemptUsage {
        model_turns: observation,
        ..crate::AttemptUsage::default()
    };
    let metrics = crate::AttemptMetrics::observe(
        &attempt,
        attempt.ended_at_ms.unwrap_or(attempt.claimed_at_ms),
        usage,
        alloc::vec::Vec::new(),
    )
    .unwrap_or_else(|_| unreachable!());
    item["metrics"] = serde_json::to_value(metrics).unwrap_or_else(|_| unreachable!());
}
