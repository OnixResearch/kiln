//! Full MCP `2025-06-18` tool schema catalog assembly and annotation attachment.

mod composite;
mod core;
mod rollout;

#[cfg(test)]
pub(super) fn touched_entry() -> serde_json::Value {
    self::core::touched_entry()
}

pub(super) fn all_entries() -> serde_json::Value {
    let mut list = Vec::with_capacity(
        kiln_fleet_core::routes::FleetRpcId::COUNT + super::McpServer::COMPOSITE_TOOLS.len(),
    );
    list.extend(self::core::entries());
    list.extend(crate::service::tools::addon::definitions());
    list.extend(self::composite::entries());
    list.extend(self::rollout::entries());
    attach_annotations(&mut list);
    serde_json::Value::Array(list)
}

fn attach_annotations(entries: &mut [serde_json::Value]) {
    for entry in entries {
        if let Some(name) = entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            && let Some(obj) = entry.as_object_mut()
        {
            let annotations = match name.as_str() {
                "kiln_watchdog_probe" => serde_json::json!({
                    "readOnlyHint": false,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false,
                }),
                "kiln_watchdog_probes" => serde_json::json!({
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": true,
                    "openWorldHint": false,
                }),
                _ => crate::service::tools::addon::annotations_for(&name),
            };
            obj.insert("annotations".to_owned(), annotations);
        }
    }
}

pub(super) fn identity_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "string",
        "description": "64-character lowercase hex identity"
    })
}

pub(super) fn empty_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

pub(super) fn tool(
    name: &str,
    description: &str,
    input_schema: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "description": format!("{description} {}", super::UNTRUSTED),
        "inputSchema": input_schema,
    })
}

pub(super) fn empty_tool(name: &str, description: &str) -> serde_json::Value {
    tool(name, description, empty_schema())
}

pub(super) fn obj_schema(properties: serde_json::Value, required: &[&str]) -> serde_json::Value {
    let mut schema = serde_json::Map::new();
    schema.insert(
        "type".to_owned(),
        serde_json::Value::String("object".to_owned()),
    );
    schema.insert("properties".to_owned(), properties);
    if !required.is_empty() {
        schema.insert("required".to_owned(), serde_json::json!(required));
    }
    schema.insert(
        "additionalProperties".to_owned(),
        serde_json::Value::Bool(false),
    );
    serde_json::Value::Object(schema)
}
