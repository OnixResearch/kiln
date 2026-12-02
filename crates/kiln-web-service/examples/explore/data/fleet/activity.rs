//! Synthetic fleet work, attempts, decisions, and guest-move payloads.

pub(crate) fn work_json() -> serde_json::Value {
    let work_ready = "a".repeat(64);
    let work_blocked = crate::app::hex_id("synthetic-fleet-work-blocked-1");
    let source_ver = "b".repeat(64);
    let blocked_ver = crate::app::hex_id("synthetic-fleet-work-blocked-src");
    serde_json::json!({
        "synthetic": true,
        "ready_unclaimed": 1,
        "ranked": [{
            "identity": work_ready,
            "priority": 1,
            "repository": "example/release-service",
            "title": "Explain a failed test from its run (synthetic)",
            "permitted_paths": ["src/"],
            "interactive": true,
            "sources": [{
                "kind": "github_issue",
                "source": {
                    "contract_version": 1,
                    "provider_namespace": "github",
                    "native_kind": "issue",
                    "native_id": "example/release-service#42"
                },
                "native_id": "example/release-service#42",
                "version": source_ver
            }]
        }],
        "blocked": [{
            "identity": work_blocked,
            "repository": "example/release-service",
            "title": "Publish release notes after checks pass (synthetic)",
            "reasons": [{"state": "missing_dependency", "identity": work_ready}],
            "sources": [{
                "kind": "github_issue",
                "source": {
                    "contract_version": 1,
                    "provider_namespace": "github",
                    "native_kind": "issue",
                    "native_id": "example/release-service#43"
                },
                "native_id": "example/release-service#43",
                "version": blocked_ver
            }]
        }],
        "truncated": false
    })
}

fn active_attempt_json(now: u64) -> serde_json::Value {
    let attempt_active = "d".repeat(64);
    let work_ready = "a".repeat(64);
    let session_active = crate::app::hex_id("synthetic-fleet-session-1");
    let source_ver = "b".repeat(64);
    serde_json::json!({
        "attempt": attempt_active,
        "fence": 1,
        "state": "executing",
        "lease_expires_ms": now.saturating_add(crate::data::EXPIRING_CLAIM_REMAINING_MS),
        "held_by_fleet": true,
        "phase": "executing",
        "reservation": null,
        "queued_move_eligible": false,
        "work": work_ready,
        "repository": "example/release-service",
        "title": "Synthetic running implementation attempt",
        "observation_age_ms": 2_000,
        "observation_stale": false,
        "sources": [{
            "kind": "github_issue",
            "source": {"contract_version": 1, "provider_namespace": "github", "native_kind": "issue", "native_id": "example/release-service#42"},
            "native_id": "example/release-service#42",
            "version": source_ver
        }],
        "session": {
            "identity": session_active,
            "work": work_ready,
            "attempt": attempt_active,
            "fence": 1,
            "machine": "example-desktop",
            "agent_name": "antigravity",
            "harness": "antigravity",
            "state": "working",
            "created_ms": now.saturating_sub(900_000),
            "observed_ms": now.saturating_sub(2_000)
        }
    })
}

fn stale_attempt_json(now: u64) -> serde_json::Value {
    let attempt_stale = crate::app::hex_id("synthetic-fleet-attempt-stale-2");
    let work_stale = crate::app::hex_id("synthetic-fleet-work-stale-2");
    let session_stale = crate::app::hex_id("synthetic-fleet-session-2");
    serde_json::json!({
        "attempt": attempt_stale,
        "fence": 1,
        "state": "claimed",
        "lease_expires_ms": now.saturating_add(1_200_000),
        "held_by_fleet": true,
        "phase": "executing",
        "reservation": null,
        "queued_move_eligible": false,
        "work": work_stale,
        "repository": "synthetic/disconnected-cairn",
        "title": "Synthetic stale-observation attempt",
        "observation_age_ms": crate::data::STALE_OBSERVATION_MS,
        "observation_stale": true,
        "sources": [],
        "session": {
            "identity": session_stale,
            "work": work_stale,
            "attempt": attempt_stale,
            "fence": 1,
            "machine": "example-stale",
            "agent_name": "codex",
            "harness": "codex",
            "state": "blocked",
            "created_ms": now.saturating_sub(1_200_000),
            "observed_ms": now.saturating_sub(crate::data::STALE_OBSERVATION_MS)
        }
    })
}

pub(crate) fn attempts_json(now: u64) -> serde_json::Value {
    serde_json::json!({
        "synthetic": true,
        "attempts": [active_attempt_json(now), stale_attempt_json(now)],
        "truncated": false
    })
}

pub(crate) fn decisions_json(now: u64) -> serde_json::Value {
    let decision_id = crate::app::hex_id("synthetic-fleet-decision-open-1");
    let session_active = crate::app::hex_id("synthetic-fleet-session-1");
    let attempt_active = "d".repeat(64);
    serde_json::json!({
        "synthetic": true,
        "decisions": [{
            "identity": decision_id,
            "session": session_active,
            "attempt": attempt_active,
            "question": "[Synthetic] Confirm whether to keep the release-notes artifact minimal before rerun?",
            "raised_ms": now.saturating_sub(120_000),
            "answer": null,
            "closed_ms": null
        }]
    })
}

pub(crate) fn guest_move_json() -> serde_json::Value {
    serde_json::json!({
        "synthetic": true,
        "schema": crate::data::GUEST_MOVE_OVERVIEW_SCHEMA,
        "available": false,
        "reason": "Fail-closed synthetic example: running guest move prerequisites (Aspen #15 placement fencing, Lattice epoch reconnect, and two-host KVM qualification) are unavailable.",
        "prerequisites": [
            {
                "id": "fence-guest-placement-ownership",
                "owner": "Aspen (#15)",
                "satisfied": false,
                "detail": "Exclusive guest placement CAS and source resource fencing port unavailable in disposable example"
            },
            {
                "id": "reconnect-restored-guest-sessions",
                "owner": "Lattice",
                "satisfied": false,
                "detail": "Epoch-scoped restored guest session reconnect port unavailable in disposable example"
            },
            {
                "id": "two-host-kvm-qualification",
                "owner": "Operations",
                "satisfied": false,
                "detail": "Two-host compatible KVM qualification not retained"
            }
        ],
        "ordered_steps": ["pause", "checkpoint", "transfer", "restore", "reconnect", "retire_source"],
        "moves": []
    })
}
