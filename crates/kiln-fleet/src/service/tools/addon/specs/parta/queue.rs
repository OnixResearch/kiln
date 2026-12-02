//! Work item, attempt, decision, and dispatcher control schemas.

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(13);
    items.extend(work_a());
    items.extend(work_b());
    items.extend(attempts_a());
    items.extend(attempts_b());
    items.extend(dispatch());
    items
}

fn work_a() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    vec![
        super::super::entry(
            "kiln_work_admit",
            "Admit a new work item into the Kiln Fleet queue (POST /v1/work/admit).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "title": { "type": "string" },
                    "requested_outcome": { "type": "string" },
                    "priority": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "permitted_paths": { "type": "array", "items": { "type": "string" } },
                    "interactive": { "type": "boolean" },
                    "budget_attempts": { "type": "integer", "minimum": 1 },
                    "tenant": { "type": "string" }
                },
                "required": ["repository", "title", "requested_outcome"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_work_priority",
            "Adjust priority of a queued work item (POST /v1/work/{id}/priority).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "work": hex,
                    "priority": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "expected_rv": { "type": "integer", "minimum": 0 }
                },
                "required": ["work", "priority"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn work_b() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    vec![
        super::super::entry(
            "kiln_work_reset_budget",
            "Add attempt budget to an exhausted work item (POST /v1/work/{id}/reset-budget).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "work": hex,
                    "add_attempts": { "type": "integer", "minimum": 1 }
                },
                "required": ["work", "add_attempts"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_work_promote_fleet",
            "Promote a work item to interactive Fleet dispatch (POST /v1/work/{id}/promote-fleet).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "work": hex,
                    "interactive": { "type": "boolean" },
                    "permitted_paths": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["work"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_work_cancel",
            "Cancel a queued or active work item (POST /v1/work/{id}/cancel).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "work": hex,
                    "reason": { "type": "string" }
                },
                "required": ["work", "reason"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn attempts_a() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    vec![
        super::super::entry(
            "kiln_attempt_pane",
            "Read sanitized terminal output from a live attempt pane (GET /v1/attempts/{id}/pane).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "attempt": hex,
                    "lines": { "type": "integer", "minimum": 1, "maximum": 1000 }
                },
                "required": ["attempt"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_attempt_prompt",
            "Send an operator steering prompt to a live attempt (POST /v1/attempts/{id}/prompt).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "attempt": hex,
                    "text": { "type": "string" },
                    "request_id": { "type": "string" }
                },
                "required": ["attempt", "text"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_attempt_interrupt",
            "Send Ctrl-C interrupt to a live attempt (POST /v1/attempts/{id}/interrupt).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "attempt": hex,
                    "reason": { "type": "string" },
                    "request_id": { "type": "string" }
                },
                "required": ["attempt"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn attempts_b() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    vec![
        super::super::entry(
            "kiln_attempt_cancel",
            "Cancel an active Fleet attempt (POST /v1/attempts/{id}/cancel).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "attempt": hex,
                    "reason": { "type": "string" },
                    "request_id": { "type": "string" }
                },
                "required": ["attempt", "reason"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_decision_answer",
            "Record an operator answer for an open Fleet decision (POST /v1/decisions/{id}/answer).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "decision": hex,
                    "text": { "type": "string" },
                    "request_id": { "type": "string" }
                },
                "required": ["decision", "text"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn dispatch() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_dispatch_status",
            "Inspect dispatcher pause state and recent tick summary (GET /v1/dispatch/status).",
            super::super::empty_schema(),
        ),
        super::super::entry(
            "kiln_dispatch_pause",
            "Pause automatic Fleet work dispatch (POST /v1/dispatch/pause).",
            serde_json::json!({
                "type": "object",
                "properties": { "reason": { "type": "string" }, "request_id": { "type": "string" } },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_dispatch_resume",
            "Resume automatic Fleet work dispatch (POST /v1/dispatch/resume).",
            serde_json::json!({
                "type": "object",
                "properties": { "reason": { "type": "string" }, "request_id": { "type": "string" } },
                "additionalProperties": false
            }),
        ),
    ]
}
