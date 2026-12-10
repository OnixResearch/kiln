//! Tool definitions for drift, machine controls, workload tokens, and PR approvals.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let mut list = Vec::with_capacity(12);
    list.extend(machine_entries());
    list.push(id_token_entry());
    list.extend(token_entries());
    list.extend(approval_entries());
    list
}

fn machine_entries() -> Vec<serde_json::Value> {
    let empty = super::empty_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_drift",
            "description": format!("Inspect desired vs observed NixOS machine specs, conditions, and drift classification across the fleet (GET /v1/machines/drift). {untrusted}"),
            "inputSchema": empty,
        },
        {
            "name": "kiln_disruption_budgets",
            "description": format!("List active Fleet Disruption Budgets protecting host pools (GET /v1/disruption-budgets). {untrusted}"),
            "inputSchema": empty,
        },
        {
            "name": "kiln_finalizers",
            "description": format!("List attempt lifecycle cleanup finalizers, including stuck cleanup states (GET /v1/finalizers). {untrusted}"),
            "inputSchema": empty,
        },
        {
            "name": "kiln_machine_pause",
            "description": format!("Pause a machine to block new work placement while honoring Fleet Disruption Budgets (POST /v1/machines/{{host}}/pause). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "machine": { "type": "string", "description": "Machine label" },
                    "reason": { "type": "string", "description": "Why the machine is paused" },
                    "force": { "type": "boolean" },
                },
                "required": ["machine", "reason"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_machine_resume",
            "description": format!("Clear a machine pause and resume scheduling (POST /v1/machines/{{host}}/resume). Refuses degraded machines unless force=true. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "machine": { "type": "string", "description": "Machine label" },
                    "force": { "type": "boolean" },
                },
                "required": ["machine"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_machine_forget",
            "description": format!("Forget a retired machine's persisted spec, status, pause, and taint records (POST /v1/machines/{{host}}/forget). Refuses machines with open claims or active attempts. {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "machine": { "type": "string", "description": "Machine label" },
                },
                "required": ["machine"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_reconcile_plan",
            "description": format!("Compute a read-only dry-run fleet drift and finalizer reconciliation plan without mutating claims, pauses, or machine state (GET /v1/reconcile/plan). {untrusted}"),
            "inputSchema": empty,
        },
    ]))
}

fn id_token_entry() -> serde_json::Value {
    let untrusted = super::super::UNTRUSTED;
    serde_json::json!({
        "name": "kiln_id_token",
        "description": format!("Issue a candidate-bound Ed25519 OIDC JWT or UCAN workload identity token (POST /v1/workload-identity/token). {untrusted}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "audience": { "type": "string" },
                "format": { "type": "string", "enum": ["oidc_jwt", "ucan"] },
                "repository": { "type": "string" },
                "revision": { "type": "string" },
                "branch": { "type": "string" },
                "candidate_id": { "type": "string" },
                "attempt_id": { "type": "string" },
                "fence": { "type": "integer", "minimum": 1 },
                "is_pull_request": { "type": "boolean" },
                "actor": { "type": "string" },
                "requested_ttl_secs": { "type": "integer", "minimum": 30 },
                "requested_capabilities": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "with": { "type": "string" },
                            "can": { "type": "string" },
                        },
                        "required": ["with", "can"],
                        "additionalProperties": false,
                    },
                },
            },
            "required": ["audience", "repository", "revision", "branch", "candidate_id"],
            "additionalProperties": false,
        },
    })
}

fn token_entries() -> Vec<serde_json::Value> {
    let empty = super::empty_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_tokens",
            "description": format!("List minted fleet API tokens with secrets and digests redacted (GET /v1/tokens). {untrusted}"),
            "inputSchema": empty,
        },
        {
            "name": "kiln_token_create",
            "description": format!("Mint a scoped, revocable fleet Bearer API token (POST /v1/tokens). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "label": { "type": "string" },
                    "owner": { "type": "string" },
                    "role": { "type": "string", "enum": ["admin", "repo_writer", "pr_author", "read_only"] },
                    "allowed_repos": { "type": "array", "items": { "type": "string" } },
                    "ttl_secs": { "type": "integer", "minimum": 60 },
                },
                "required": ["label"],
                "additionalProperties": false,
            },
        },
        {
            "name": "kiln_token_revoke",
            "description": format!("Revoke an existing fleet Bearer API token by id (POST /v1/tokens/{{id}}/revoke). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "token_id": { "type": "string", "description": "API token id" },
                },
                "required": ["token_id"],
                "additionalProperties": false,
            },
        },
    ]))
}

fn approval_entries() -> Vec<serde_json::Value> {
    let empty = super::empty_schema();
    let untrusted = super::super::UNTRUSTED;
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_approvals",
            "description": format!("List candidate-bound pull request approval records (GET /v1/approvals). {untrusted}"),
            "inputSchema": empty,
        },
        {
            "name": "kiln_approve_pr",
            "description": format!("Approve or reject a candidate-bound pull request approval gate, preventing TOCTOU approval across pushed commits (POST /v1/approvals/{{id}}/approve). {untrusted}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "approval_id": { "type": "string" },
                    "expected_candidate_id": { "type": "string" },
                    "candidate_id": { "type": "string" },
                    "approve": { "type": "boolean" },
                    "reason": { "type": "string" },
                    "repository": { "type": "string" },
                    "pull_request_number": { "type": "integer", "minimum": 1 },
                    "revision": { "type": "string" },
                    "author": { "type": "string" },
                    "association": {
                        "type": "string",
                        "enum": [
                            "owner",
                            "member",
                            "collaborator",
                            "contributor",
                            "first_time_contributor",
                            "none",
                        ],
                    },
                },
                "required": ["approval_id"],
                "additionalProperties": false,
            },
        },
    ]))
}
