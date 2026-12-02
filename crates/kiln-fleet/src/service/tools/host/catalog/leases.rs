//! Tool definitions for claims, work queue, attempts, handoffs, and decisions.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let mut list = Vec::with_capacity(9);
    list.extend(claim_entries());
    list.extend(work_entries());
    list
}

fn claim_entries() -> Vec<serde_json::Value> {
    let identity = super::identity_schema();
    let empty = super::empty_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_claims",
            "description": format!("List open fleet claims (GET /v1/claims). {untrusted}"),
            "inputSchema": empty,
        },
        {
            "name": "kiln_claim",
            "description": format!("Claim a scope before editing it (POST /v1/claims). Scope is `<owner>/<repo> <path>` (`.` for the whole repository) or `<machine> <unit or path>` (`system` for the whole machine). A conflict names the overlapping holder. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "description": "`<target> <path>`" },
                    "purpose": { "type": "string", "description": "Why you need the scope" },
                    "session": { "type": "string", "description": "Your session id, or your working directory" },
                    "lease_minutes": { "type": "integer", "minimum": 1 },
                },
                "required": ["scope", "purpose", "session"],
                "additionalProperties": false,
            },
        },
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
    ]))
}

fn work_entries() -> Vec<serde_json::Value> {
    let identity = super::identity_schema();
    let empty = super::empty_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_work",
            "description": format!("Ranked ready work and blocked reasons (GET /v1/work). Work text comes from issue authors. {untrusted}"),
            "inputSchema": empty,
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
