//! Synthetic swarm run and interaction graph payloads.

fn members_json(now: u64, created: u64) -> serde_json::Value {
    let claim_expiring = crate::app::hex_id("synthetic-fleet-claim-expiring-1");
    let attempt_active = "d".repeat(64);
    serde_json::json!({
        "coordinator": {
            "name": "coordinator",
            "role": "coordinator",
            "state": {"state": "waiting", "since_seq": 3},
            "host": "example-desktop",
            "harness": "antigravity",
            "model": "synthetic-coordinator",
            "scope": null,
            "claim_identity": null,
            "claim_fence": null,
            "attempt_lineage": [],
            "budget_draw": 6,
            "last_read_seq": 3,
            "last_post_seq": 1,
            "spawned_ms": created,
            "observed_ms": now.saturating_sub(15_000),
            "failover_count": 0
        },
        "diagnostics-author": {
            "name": "diagnostics-author",
            "role": "author",
            "state": {"state": "working"},
            "host": "example-desktop",
            "harness": "antigravity",
            "model": "synthetic-worker",
            "scope": {"target": {"repository": "example/release-service"}, "path": {"path": "crates/release"}},
            "claim_identity": claim_expiring,
            "claim_fence": 1,
            "attempt_lineage": [attempt_active],
            "budget_draw": 16,
            "last_read_seq": 3,
            "last_post_seq": 2,
            "spawned_ms": created.saturating_add(5_000),
            "observed_ms": now.saturating_sub(2_000),
            "failover_count": 0
        },
        "verifier": {
            "name": "verifier",
            "role": "verifier",
            "state": {"state": "waiting", "since_seq": 3},
            "host": "example-desktop",
            "harness": "antigravity",
            "model": "synthetic-verifier",
            "scope": null,
            "claim_identity": null,
            "claim_fence": null,
            "attempt_lineage": [],
            "budget_draw": 6,
            "last_read_seq": 3,
            "last_post_seq": 3,
            "spawned_ms": created.saturating_add(10_000),
            "observed_ms": now.saturating_sub(10_000),
            "failover_count": 0
        }
    })
}

fn board_json(now: u64, created: u64) -> serde_json::Value {
    serde_json::json!({
        "next_seq": 4,
        "posts": [
            {
                "seq": 1,
                "sender": "coordinator",
                "sender_role": "coordinator",
                "kind": "brief",
                "mentions": [{"kind": "member", "target": "diagnostics-author"}],
                "body": "Inspect synthetic release-version failure and prepare bounded fix inside crates/release.",
                "posted_ms": created.saturating_add(5_000),
                "in_reply_to": null,
                "candidate_commit": null
            },
            {
                "seq": 2,
                "sender": "diagnostics-author",
                "sender_role": "author",
                "kind": "handoff",
                "mentions": [{"kind": "member", "target": "verifier"}],
                "body": "Prepared synthetic patch on candidate revision; ready for read-only verification.",
                "posted_ms": now.saturating_sub(180_000),
                "in_reply_to": 1,
                "candidate_commit": null
            },
            {
                "seq": 3,
                "sender": "verifier",
                "sender_role": "verifier",
                "kind": "review",
                "mentions": [{"kind": "member", "target": "diagnostics-author"}],
                "body": "Verified synthetic failure explanation; requesting minimal release-notes confirmation.",
                "posted_ms": now.saturating_sub(120_000),
                "in_reply_to": 2,
                "candidate_commit": null
            }
        ]
    })
}

pub(crate) fn run_json(now: u64) -> serde_json::Value {
    let swarm_id = crate::app::hex_id("synthetic-fleet-swarm-run-1");
    let created = now.saturating_sub(1_800_000);
    serde_json::json!({
        "identity": swarm_id,
        "config": {
            "title": "Synthetic release diagnostics swarm",
            "envelope": {
                "allowed_scopes": [
                    {"target": {"repository": "example/release-service"}, "path": {"path": "crates/release"}}
                ]
            },
            "max_concurrency": 3,
            "max_repair_rounds": 2,
            "budget_ceiling_units": 100,
            "stale_after_ms": 300_000
        },
        "budget": {"ceiling_units": 100, "drawn_units": 28},
        "phase": "active",
        "members": members_json(now, created),
        "board": board_json(now, created),
        "verdicts": [],
        "repair_round": 0,
        "approved_commit": null,
        "escalation_reason": null,
        "created_ms": created,
        "updated_ms": now.saturating_sub(2_000)
    })
}

pub(crate) fn graph_json(up_to_seq: Option<u64>) -> serde_json::Value {
    let head_seq = 3_u64;
    let cutoff = up_to_seq.unwrap_or(head_seq).min(head_seq);
    let mut edges = Vec::with_capacity(3);
    if cutoff >= 1 {
        edges.push(serde_json::json!({
            "from": "coordinator",
            "to": "diagnostics-author",
            "weight": 1,
            "last_seq": 1,
            "kinds": ["brief"]
        }));
    }
    if cutoff >= 2 {
        edges.push(serde_json::json!({
            "from": "diagnostics-author",
            "to": "verifier",
            "weight": 1,
            "last_seq": 2,
            "kinds": ["handoff"]
        }));
    }
    if cutoff >= 3 {
        edges.push(serde_json::json!({
            "from": "verifier",
            "to": "diagnostics-author",
            "weight": 1,
            "last_seq": 3,
            "kinds": ["review"]
        }));
    }
    serde_json::json!({
        "synthetic": true,
        "graph": {
            "up_to_seq": cutoff,
            "head_seq": head_seq,
            "nodes": [
                {"member": "coordinator", "role": "coordinator", "state": "waiting", "post_count": usize::from(cutoff >= 1), "mentions_in": 0, "mentions_out": usize::from(cutoff >= 1)},
                {"member": "diagnostics-author", "role": "author", "state": "working", "post_count": usize::from(cutoff >= 2), "mentions_in": usize::from(cutoff >= 1) + usize::from(cutoff >= 3), "mentions_out": usize::from(cutoff >= 2)},
                {"member": "verifier", "role": "verifier", "state": "waiting", "post_count": usize::from(cutoff >= 3), "mentions_in": usize::from(cutoff >= 2), "mentions_out": usize::from(cutoff >= 3)}
            ],
            "edges": edges
        }
    })
}
