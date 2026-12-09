//! High-level composite MCP tool schemas (`kiln_status`, `kiln_fence`).

pub(super) fn entries() -> Vec<serde_json::Value> {
    let untrusted = super::super::UNTRUSTED;
    vec![status_entry(untrusted), fence_entry(untrusted)]
}

fn status_entry(untrusted: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "kiln_status",
        "description": format!(
            "One-shot compact operator/agent digest composing /v1/health, /v1/claims, /v1/machines, /v1/work?actionable_only=true&compact=true&limit=10, and /v1/decisions into a concise structured JSON summary, degrading gracefully with explicit error markers if any sub-call fails. {untrusted}"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "repo": {
                    "type": "string",
                    "description": "Optional repository `<owner>/<repo>` filter for the work digest"
                },
                "work_limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 50,
                    "description": "Maximum actionable work items to include (default: 10, max: 50)"
                }
            },
            "additionalProperties": false
        }
    })
}

fn fence_entry(untrusted: &str) -> serde_json::Value {
    let identity = super::identity_schema();
    serde_json::json!({
        "name": "kiln_fence",
        "description": format!(
            "Polymorphic claim fencing primitive dispatching `action` (`claim` | `widen` | `narrow` | `renew` | `touched` | `release`) to the underlying claim endpoints with automatic session fence tracking. Fails closed on unknown/missing actions or invalid parameters. {untrusted}"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["claim", "widen", "narrow", "renew", "touched", "release"],
                    "description": "Fencing operation to perform"
                },
                "claim": identity,
                "fence": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Current claim fence (optional when tracked by this MCP session)"
                },
                "scope": {
                    "oneOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" }, "minItems": 1 }
                    ],
                    "description": "Target scope string (or array of scopes for `claim`); single `<target> <path>` string for `widen`/`narrow`"
                },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Repo-relative paths (for `claim` with `repo`, or `touched`)"
                },
                "repo": {
                    "type": "string",
                    "description": "`<owner>/<repo>` target when passing `files` to `claim`"
                },
                "pinned": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional planned units to pin against auto-narrowing (`claim`/`touched`)"
                },
                "force_whole": {
                    "type": "boolean",
                    "description": "Set true with `reason` when intentionally claiming whole-repo `.` (`claim`)"
                },
                "reason": {
                    "type": "string",
                    "description": "Required justification for whole-repo `.` claims (`claim`)"
                },
                "wait_secs": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 300,
                    "description": "Optional bounded wait in seconds (1..=300) on conflict (`claim`)"
                },
                "purpose": {
                    "type": "string",
                    "description": "Why you need the scope (required for `claim`)"
                },
                "session": {
                    "type": "string",
                    "description": "Session id or working directory (required for `claim`)"
                },
                "lease_minutes": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional lease duration in minutes (`claim`/`widen`/`renew`)"
                },
                "note": {
                    "type": "string",
                    "description": "Optional release note (`release`)"
                },
                "request_id": {
                    "type": "string",
                    "description": "Optional idempotency key (`widen`/`narrow`)"
                }
            },
            "required": ["action"],
            "additionalProperties": false
        }
    })
}
