//! Tool definitions for scoped swarm runs, boards, verdicts, and failover.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let mut list = Vec::with_capacity(8);
    list.extend(spawn_entries());
    list.extend(board_entries());
    list.extend(verdict_entries());
    list
}

fn spawn_entries() -> Vec<serde_json::Value> {
    let identity = super::identity_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_swarm_create",
            "description": format!("Create a scoped Kiln swarm run (POST /v1/swarms). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "allowed_scopes": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "max_concurrency": { "type": "integer", "minimum": 1 },
                    "max_repair_rounds": { "type": "integer", "minimum": 1 },
                    "budget_ceiling_units": { "type": "integer", "minimum": 1 },
                    "stale_after_ms": { "type": "integer", "minimum": 1000 },
                },
                "required": ["title", "allowed_scopes"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_swarm_spawn",
            "description": format!("Admit and spawn a bounded member in a swarm run (POST /v1/swarms/{{id}}/members). Verifiers are strictly read-only and authors must stay inside the parent envelope without overlap. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm": identity,
                    "name": { "type": "string" },
                    "role": { "type": "string", "enum": ["coordinator", "author", "verifier"] },
                    "host": { "type": "string" },
                    "harness": { "type": "string" },
                    "model": { "type": "string" },
                    "scope": { "type": "string" },
                    "brief": { "type": "string" },
                    "requester": { "type": "string" },
                    "attempt": identity,
                    "claim_identity": identity,
                    "claim_fence": { "type": "integer" },
                },
                "required": ["swarm", "name", "role", "model", "brief"],
                "additionalProperties": false,
            },
        },
    ]))
}

fn board_entries() -> Vec<serde_json::Value> {
    let identity = super::identity_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_swarm_post",
            "description": format!("Append an untrusted data post to a swarm run board (POST /v1/swarms/{{id}}/board). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm": identity,
                    "sender": { "type": "string" },
                    "kind": { "type": "string", "enum": ["brief", "status", "handoff", "review", "decision"] },
                    "mentions": { "type": "array", "items": { "type": "object" } },
                    "body": { "type": "string" },
                    "in_reply_to": { "type": "integer", "minimum": 1 },
                    "candidate_commit": { "type": "string" },
                },
                "required": ["swarm", "sender", "kind", "body"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_swarm_read",
            "description": format!("Read swarm run board posts by sequence cursor or exact sequence numbers (GET /v1/swarms/{{id}}/board). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm": identity,
                    "since": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1 },
                    "seqs": { "type": "array", "items": { "type": "integer", "minimum": 1 } },
                    "member": { "type": "string" },
                },
                "required": ["swarm"],
                "additionalProperties": false,
            },
        },
    ]))
}

fn verdict_entries() -> Vec<serde_json::Value> {
    let identity = super::identity_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_swarm_verdict",
            "description": format!("Submit a separated @verifier verdict bound to an exact commit (POST /v1/swarms/{{id}}/verdicts). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm": identity,
                    "verifier": { "type": "string" },
                    "author": { "type": "string" },
                    "commit": { "type": "string" },
                    "verdict": { "type": "string", "enum": ["approve", "request_changes", "blocked"] },
                    "findings": { "type": "array", "items": { "type": "string" } },
                    "reason": { "type": "string" },
                },
                "required": ["swarm", "verifier", "author", "commit", "verdict"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_swarm_watchdog",
            "description": format!("Evaluate the deterministic swarm watchdog for wakeups, deadlocks, stale observations, and quota failover candidates (POST /v1/swarms/{{id}}/watchdog). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm": identity,
                    "apply": { "type": "boolean" },
                },
                "required": ["swarm"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_swarm_failover",
            "description": format!("Fail over a paused_quota swarm member to a replacement model/harness while preserving cursor, checkpoint commit, and attempt lineage (POST /v1/swarms/{{id}}/failover). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm": identity,
                    "member": { "type": "string" },
                    "replacement_model": { "type": "string" },
                    "replacement_harness": { "type": "string" },
                    "replacement_host": { "type": "string" },
                    "reason": { "type": "string" },
                },
                "required": ["swarm", "member", "replacement_model"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_swarm_status",
            "description": format!("Inspect one swarm run (GET /v1/swarms/{{id}}) or list all swarm runs (GET /v1/swarms). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "swarm": identity,
                },
                "additionalProperties": false,
            },
        },
    ]))
}
