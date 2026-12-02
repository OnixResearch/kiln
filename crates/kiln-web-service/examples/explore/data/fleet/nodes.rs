//! Synthetic machine census, health, claims, dispatch status, and snapshot payloads.

pub(crate) fn version() -> String {
    "e".repeat(64)
}

fn desktop_machine_json(now: u64) -> serde_json::Value {
    serde_json::json!({
        "machine": "example-desktop",
        "placement_configured": true,
        "observed_at_ms": now,
        "last_seen_at_ms": now,
        "state": "reporting",
        "health": "available",
        "draining": false,
        "sessions": 2,
        "slots": {
            "agent": {"used": 1, "capacity": 4},
            "ci": {"used": 1, "capacity": 2}
        },
        "core": {
            "state": "reporting",
            "observed_at_ms": now,
            "last_seen_at_ms": now,
            "terminals": 2,
            "statuses": {"idle": 0, "working": 1, "done": 0, "blocked": 1, "error": 0, "unknown": 0}
        }
    })
}

pub(crate) fn machines_json(now: u64) -> serde_json::Value {
    serde_json::json!({"synthetic": true, "machines": [
        desktop_machine_json(now),
        {
            "machine": "example-worker",
            "placement_configured": true,
            "observed_at_ms": now,
            "last_seen_at_ms": null,
            "state": "unreachable",
            "health": "unavailable",
            "draining": false,
            "sessions": null,
            "error": {"class": "HerdrFailure", "code": "unreachable", "detail": "Simulated unreachable host (no provider contacted)"},
            "core": {"state": "unreachable", "observed_at_ms": now, "last_seen_at_ms": null, "terminals": null, "statuses": null}
        },
        {
            "machine": "example-stale",
            "placement_configured": true,
            "observed_at_ms": now.saturating_sub(600_000),
            "last_seen_at_ms": now.saturating_sub(600_000),
            "state": "stale",
            "health": "available",
            "draining": false,
            "sessions": 0,
            "slots": {"agent": {"used": 0, "capacity": 2}},
            "core": {"state": "stale", "observed_at_ms": now, "last_seen_at_ms": now.saturating_sub(600_000), "terminals": null, "statuses": null}
        },
        {
            "machine": "example-peer",
            "placement_configured": false,
            "observed_at_ms": null,
            "last_seen_at_ms": null,
            "state": "not_reporting",
            "health": "available",
            "draining": false,
            "sessions": null
        }
    ]})
}

pub(crate) fn health_json() -> serde_json::Value {
    serde_json::json!({
        "synthetic": true,
        "api": "v1",
        "machine": "example-desktop",
        "version": "example"
    })
}

fn open_claims_json(now: u64) -> Vec<serde_json::Value> {
    let attempt_active = "d".repeat(64);
    let claim_expiring = crate::app::hex_id("synthetic-fleet-claim-expiring-1");
    let claim_healthy = crate::app::hex_id("synthetic-fleet-claim-healthy-2");
    vec![
        serde_json::json!({
            "identity": claim_expiring,
            "scope": {"target": {"repository": "example/release-service"}, "path": {"path": "crates/release"}},
            "holder": {"tool": "antigravity", "host": "example-desktop", "session": "synth-session-1"},
            "purpose": "Synthetic coordination lease expiring soon (disposable example)",
            "fence": 1,
            "initial_fence": 1,
            "granted_ms": now.saturating_sub(crate::data::CLAIM_LEASE_MS.saturating_sub(crate::data::EXPIRING_CLAIM_REMAINING_MS)),
            "expires_ms": now.saturating_add(crate::data::EXPIRING_CLAIM_REMAINING_MS),
            "state": "open",
            "attempt": attempt_active,
            "claim_mirror": {"posted": {"message_id": "synth-claim-101"}},
            "release_mirror": "pending"
        }),
        serde_json::json!({
            "identity": claim_healthy,
            "scope": {"target": {"repository": "example-service"}, "path": {"path": "src/lib.rs"}},
            "holder": {"tool": "codex", "host": "example-desktop", "session": "synth-session-2"},
            "purpose": "Synthetic healthy coordination lease (disposable example)",
            "fence": 2,
            "initial_fence": 2,
            "granted_ms": now.saturating_sub(900_000),
            "expires_ms": now.saturating_add(crate::data::HEALTHY_CLAIM_REMAINING_MS),
            "state": "open",
            "attempt": null,
            "claim_mirror": {"posted": {"message_id": "synth-claim-102"}},
            "release_mirror": "pending"
        }),
    ]
}

fn foreign_claims_json(now: u64) -> serde_json::Value {
    let foreign_date = now.saturating_sub(420_000);
    serde_json::json!([{
        "scope": {"target": {"repository": "example/release-service"}, "path": {"path": "crates/release"}},
        "scope_text": "example/release-service crates/release",
        "message_id": "synth-foreign-404",
        "author": "peer-agent@swarm.example.invalid",
        "holder": "peer-agent on example-peer, session synth-peer-7",
        "date_unix_ms": foreign_date,
        "age_ms": now.saturating_sub(foreign_date),
        "stale_after_ms": crate::data::FOREIGN_STALE_AFTER_MS,
        "mirror_status": "foreign"
    }])
}

fn expired_claims_json(now: u64) -> serde_json::Value {
    let claim_expired = crate::app::hex_id("synthetic-fleet-claim-expired-3");
    let expired_at = now.saturating_sub(crate::data::EXPIRED_CLAIM_AGE_MS);
    serde_json::json!([{
        "identity": claim_expired,
        "scope": {"target": {"repository": "example/release-service"}, "path": {"path": "docs"}},
        "holder": {"tool": "antigravity", "host": "example-stale", "session": "synth-session-0"},
        "purpose": "Synthetic expired lease retained for inspection",
        "fence": 1,
        "initial_fence": 1,
        "granted_ms": expired_at.saturating_sub(crate::data::CLAIM_LEASE_MS),
        "expires_ms": expired_at,
        "state": {"expired": {"at_ms": expired_at}},
        "attempt": null,
        "claim_mirror": {"posted": {"message_id": "synth-claim-099"}},
        "release_mirror": {"posted": {"message_id": "synth-rel-099"}}
    }])
}

pub(crate) fn claims_payload(
    now: u64,
    include: crate::app::net::query::ClaimsInclude,
) -> serde_json::Value {
    let mut payload = serde_json::json!({"synthetic": true, "claims": open_claims_json(now)});
    let Some(obj) = payload.as_object_mut() else {
        return payload;
    };
    if include.is_foreign {
        obj.insert("foreign_claims".into(), foreign_claims_json(now));
        obj.insert(
            "foreign_mirror".into(),
            serde_json::json!({"configured": true, "status": "ok", "error": null}),
        );
    }
    if include.is_expired {
        obj.insert("expired_claims".into(), expired_claims_json(now));
        obj.insert("expired_truncated".into(), serde_json::json!(false));
    }
    payload
}

pub(crate) fn dispatch_status_json(now: u64) -> serde_json::Value {
    serde_json::json!({
        "synthetic": true,
        "enabled": true,
        "state": "running",
        "paused": false,
        "paused_reason": null,
        "paused_at_ms": null,
        "paused_by": null,
        "draining_machines": [],
        "last_tick": {
            "ticked_at_ms": now.saturating_sub(5_000),
            "free_slots": 3,
            "planned_count": 1,
            "performed_count": 1,
            "deferred_count": 0,
            "deferred": [],
            "deferral_counts": {}
        }
    })
}

pub(crate) fn snapshot_json(now: u64) -> serde_json::Value {
    serde_json::json!({
        "synthetic": true,
        "version": version(),
        "health": health_json(),
        "claims": claims_payload(now, crate::app::net::query::ClaimsInclude::all()),
        "work": crate::data::fleet::activity::work_json(),
        "attempts": crate::data::fleet::activity::attempts_json(now),
        "decisions": crate::data::fleet::activity::decisions_json(now),
        "machines": machines_json(now)
    })
}
