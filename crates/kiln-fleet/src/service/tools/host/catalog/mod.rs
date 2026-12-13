//! Full MCP `2025-06-18` tool schema catalog assembly and annotation attachment.

mod composite;
mod control;
mod group;
mod leases;
mod remedy;
mod rollout;

#[cfg(test)]
pub(super) fn touched_entry() -> serde_json::Value {
    self::leases::touched_entry()
}

pub(super) fn all_entries() -> serde_json::Value {
    let mut list = Vec::with_capacity(
        kiln_fleet_core::routes::FleetRpcId::COUNT + super::McpServer::COMPOSITE_TOOLS.len(),
    );
    list.extend(self::leases::entries());
    list.extend(self::group::entries());
    list.extend(self::control::entries());
    list.extend(self::remedy::entries());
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

fn identity_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "string",
        "description": "64-character lowercase hex identity"
    })
}

fn empty_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

fn json_array_items(value: serde_json::Value) -> Vec<serde_json::Value> {
    if let serde_json::Value::Array(items) = value {
        items
    } else {
        Vec::new()
    }
}
