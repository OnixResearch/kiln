//! JSON Schema definitions for all 83 extended MCP operations.

mod parta;
mod partb;

const EXTENDED_OPERATION_COUNT: usize = 83;

pub(super) fn entry(name: &str, desc: &str, schema: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "description": format!("{desc} {}", super::UNTRUSTED),
        "inputSchema": schema,
    })
}

pub(super) fn hex_schema() -> serde_json::Value {
    serde_json::json!({ "type": "string", "description": "64-character lowercase hex identity" })
}

pub(super) fn empty_schema() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

pub(super) fn open_schema() -> serde_json::Value {
    serde_json::json!({ "type": "object", "additionalProperties": true })
}

/// Complete catalog of all 83 extended MCP operation schemas.
pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(EXTENDED_OPERATION_COUNT);
    items.extend(parta::all());
    items.extend(partb::all());
    items
}
