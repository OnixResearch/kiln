//! Tool definitions for claims, work queue, attempts, handoffs, and decisions.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let mut list = Vec::with_capacity(10);
    list.extend(claim_entries());
    list.extend(work_entries());
    list
}

fn claim_entries() -> Vec<serde_json::Value> {
    let identity = super::identity_schema();
    let empty = super::empty_schema();
    let untrusted = super::super::UNTRUSTED;
    let mut list = super::json_array_items(serde_json::json!([
        {
            "name": "kiln_claims",
            "description": format!("List open fleet claims (GET /v1/claims). {untrusted}"),
            "inputSchema": empty,
        },
        claim_entry(untrusted),
        {
            "name": "kiln_renew",
            "description": format!("Renew a claim (POST /v1/claims/{{id}}/renew). Fence is optional when the claim is tracked by this MCP session and stale fences from background renewal are substituted automatically. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": { "claim": identity, "fence": { "type": "integer" }, "lease_minutes": { "type": "integer", "minimum": 1 } },
                "required": ["claim"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_release",
            "description": format!("Release a claim (POST /v1/claims/{{id}}/release). Fence is optional when the claim is tracked by this MCP session and stale fences from background renewal are substituted automatically. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": { "claim": identity, "fence": { "type": "integer" }, "note": { "type": "string" } },
                "required": ["claim"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_renew_session",
            "description": format!("Batch-renew all live claims belonging to one session (POST /v1/claims/renew-session). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string", "description": "Session id whose live claims will be renewed" },
                    "tool": { "type": "string", "description": "Optional holder tool filter" },
                    "lease_minutes": { "type": "integer", "minimum": 1 },
                },
                "required": ["session"],
                "additionalProperties": false,
            },
        },
    ]));
    if kiln_fleet_core::rpc_registry::lookup_mcp_tool("kiln_touched").is_some() {
        list.push(touched_entry());
    }
    list
}

fn claim_entry(untrusted: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "kiln_claim",
        "description": format!("Claim one or more scopes before editing (POST /v1/claims). Pass ALL planned units in one call using `scope` (a `<target> <path>` string or array of scopes) or `files` (repo-relative paths with `repo`, snapped to claim units server-side). Repeat `kiln_claim` calls from the same session idempotently widen your existing fence. Whole-repo `.` claims are capped at 20m (1 renewal) and require `force_whole: true` with a non-empty `reason`; prefer narrow units. {untrusted}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "scope": {
                    "oneOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" }, "minItems": 1 }
                    ],
                    "description": "One `<target> <path>` scope or an array of scopes on the same target"
                },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "description": "Repo-relative file paths snapped to claim units server-side"
                },
                "repo": {
                    "type": "string",
                    "description": "`<owner>/<repo>` target when passing `files`"
                },
                "pinned": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Planned-but-untouched units to pin against auto-narrowing"
                },
                "force_whole": {
                    "type": "boolean",
                    "description": "Set true with `reason` when intentionally claiming whole-repo `.`"
                },
                "reason": {
                    "type": "string",
                    "description": "Required justification for whole-repo `.` claims (capped at 20m)"
                },
                "wait_secs": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 300,
                    "description": "Optional bounded wait in seconds (1..=300) on conflict"
                },
                "purpose": { "type": "string", "description": "Why you need the scope" },
                "session": { "type": "string", "description": "Your session id, or your working directory" },
                "lease_minutes": { "type": "integer", "minimum": 1 },
            },
            "required": ["purpose", "session"],
            "additionalProperties": false,
        },
    })
}

pub(in crate::service::tools::host) fn touched_entry() -> serde_json::Value {
    let identity = super::identity_schema();
    let untrusted = super::super::UNTRUSTED;
    serde_json::json!({
        "name": "kiln_touched",
        "description": format!("Report repo-relative files actually touched under a claim (POST /v1/claims/{{id}}/touched) and optionally update pinned units. Fence is optional when the claim is tracked by this MCP session. {untrusted}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "claim": identity,
                "fence": { "type": "integer", "minimum": 1 },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Repo-relative file paths touched under this claim"
                },
                "pinned": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional planned units to pin against auto-narrowing"
                },
            },
            "required": ["claim", "files"],
            "additionalProperties": false,
        },
    })
}

fn work_entries() -> Vec<serde_json::Value> {
    let identity = super::identity_schema();
    let empty = super::empty_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_work",
            "description": format!("Ranked ready work and blocked reasons (GET /v1/work). Supports optional `repo`, `actionable_only`, `compact`, `limit` (1..=200), and `offset` parameters for compact paginated queries. Work text comes from issue authors. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": {
                        "type": "string",
                        "description": "Filter work items to one `<owner>/<repo>` repository"
                    },
                    "actionable_only": {
                        "type": "boolean",
                        "description": "When true, exclude deferred, exhausted, blocked, or empty-permitted_paths items"
                    },
                    "compact": {
                        "type": "boolean",
                        "description": "When true, omit verbose requested_outcome and sources arrays"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum number of items to return (1..=200)"
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Zero-based pagination offset"
                    }
                },
                "additionalProperties": false
            },
        },
        {
            "name": "kiln_attempts",
            "description": format!("Implementation attempts and their sessions (GET /v1/attempts). {untrusted}"),
            "inputSchema": empty,
        },
        {
            "name": "kiln_handoff",
            "description": format!("Hand off your committed attempt branch (POST /v1/attempts/{{id}}/handoff). Commit first; give the full 40-character commit id. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": { "attempt": identity, "fence": { "type": "integer" }, "commit": { "type": "string" } },
                "required": ["attempt", "fence", "commit"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_decisions",
            "description": format!("Open and answered operator decisions (GET /v1/decisions). {untrusted}"),
            "inputSchema": empty,
        },
    ]))
}
