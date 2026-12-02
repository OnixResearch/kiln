//! Terminal window listing, capture, input, control lease, and stream schemas.

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(10);
    items.extend(listing_and_capture());
    items.extend(input_and_interrupt());
    items.extend(control_leases());
    items.push(stream_snapshot());
    items
}

fn listing_and_capture() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_windows",
            "List terminal panes across all Fleet machines (GET /v1/windows).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "fresh": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_windows",
            "List terminal panes on one Fleet machine (GET /v1/machines/{name}/windows).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "connection": { "type": "string" }
                },
                "required": ["machine"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_window_capture",
            "Capture scrollback lines from a machine pane (POST /v1/machines/{name}/windows/{pane}/capture).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "pane": { "type": "string" },
                    "lines": { "type": "integer", "minimum": 1, "maximum": 1000 },
                    "connection": { "type": "string" }
                },
                "required": ["machine", "pane"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn input_and_interrupt() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_machine_window_send",
            "Send text input to a machine terminal pane (POST /v1/machines/{name}/windows/{pane}/send).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "pane": { "type": "string" },
                    "text": { "type": "string" },
                    "connection": { "type": "string" }
                },
                "required": ["machine", "pane", "text"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_window_keys",
            "Send key sequences to a machine terminal pane (POST /v1/machines/{name}/windows/{pane}/keys).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "pane": { "type": "string" },
                    "keys": { "type": "array", "items": { "type": "string" } },
                    "connection": { "type": "string" }
                },
                "required": ["machine", "pane", "keys"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_window_interrupt",
            "Send Ctrl-C interrupt to a machine terminal pane (POST /v1/machines/{name}/windows/{pane}/interrupt).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "pane": { "type": "string" },
                    "connection": { "type": "string" }
                },
                "required": ["machine", "pane"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn control_leases() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_machine_window_control_get",
            "Inspect interactive control lease on a terminal pane (GET /v1/machines/{name}/windows/{pane}/control).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "pane": { "type": "string" }
                },
                "required": ["machine", "pane"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_window_control_acquire",
            "Acquire exclusive interactive control lease on a terminal pane (POST /v1/machines/{name}/windows/{pane}/control/acquire).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "pane": { "type": "string" },
                    "ttl_ms": { "type": "integer", "minimum": 1000 },
                    "force": { "type": "boolean" }
                },
                "required": ["machine", "pane"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_window_control_release",
            "Release interactive control lease on a terminal pane (POST /v1/machines/{name}/windows/{pane}/control/release).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "pane": { "type": "string" },
                    "force": { "type": "boolean" }
                },
                "required": ["machine", "pane"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn stream_snapshot() -> serde_json::Value {
    super::super::entry(
        "kiln_machine_window_stream",
        "Read a bounded SSE snapshot from a live machine pane stream (GET /v1/machines/{name}/windows/{pane}/stream).",
        serde_json::json!({
            "type": "object",
            "properties": {
                "machine": { "type": "string" },
                "pane": { "type": "string" },
                "connection": { "type": "string" },
                "read_timeout_ms": { "type": "integer", "minimum": 100, "maximum": 10000 }
            },
            "required": ["machine", "pane"],
            "additionalProperties": false
        }),
    )
}
