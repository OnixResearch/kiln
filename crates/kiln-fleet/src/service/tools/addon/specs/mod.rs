//! JSON Schema definitions for all 88 extended MCP operations.

mod catalog;

const EXTENDED_OPERATION_COUNT: usize = 88;

fn prop_schema(spec: &str) -> serde_json::Value {
    if spec == "s" {
        return serde_json::json!({ "type": "string" });
    }
    if spec == "hex" {
        return serde_json::json!({
            "type": "string",
            "description": "64-character lowercase hex identity"
        });
    }
    if spec == "b" {
        return serde_json::json!({ "type": "boolean" });
    }
    if spec == "blake3" {
        return serde_json::json!({
            "type": "string",
            "description": "BLAKE3 digest formatted as blake3:<64 lowercase hex>"
        });
    }
    if spec == "derivation" {
        return serde_json::json!({
            "type": "object",
            "properties": {
                "derivation_blake3": {
                    "type": "string",
                    "description": "BLAKE3 digest of the derivation (blake3:<64 lowercase hex>)"
                },
                "parent_tree_blake3": {
                    "type": "string",
                    "description": "BLAKE3 digest of the parent tree (blake3:<64 lowercase hex>)"
                },
                "output_tree_blake3": {
                    "type": "string",
                    "description": "BLAKE3 digest of the output tree (blake3:<64 lowercase hex>)"
                },
                "op_kind": { "type": "string" },
                "early_cutoff_hit": { "type": "boolean" }
            },
            "required": [
                "derivation_blake3",
                "parent_tree_blake3",
                "output_tree_blake3",
                "op_kind"
            ],
            "additionalProperties": false
        });
    }
    if spec == "[s]" {
        return serde_json::json!({ "type": "array", "items": { "type": "string" } });
    }
    if spec == "[o]" {
        return serde_json::json!({ "type": "array", "items": { "type": "object" } });
    }
    if let Some(min) = spec
        .strip_prefix("[i")
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|digits| digits.parse::<u64>().ok())
    {
        return serde_json::json!({ "type": "array", "items": { "type": "integer", "minimum": min } });
    }
    if let Some(values) = spec.strip_prefix("e:") {
        let variants: Vec<&str> = values.split(',').collect();
        return serde_json::json!({ "type": "string", "enum": variants });
    }
    if let Some(description) = spec.strip_prefix("d:") {
        return serde_json::json!({ "type": "string", "description": description });
    }
    if let Some(bounds) = spec.strip_prefix('i') {
        if let Some((min, max)) = bounds.split_once("..")
            && let (Ok(min), Ok(max)) = (min.parse::<u64>(), max.parse::<u64>())
        {
            return serde_json::json!({ "type": "integer", "minimum": min, "maximum": max });
        }
        if let Ok(min) = bounds.parse::<u64>() {
            return serde_json::json!({ "type": "integer", "minimum": min });
        }
    }
    serde_json::json!({ "type": "string" })
}

fn build_object(fields: &str, additional_properties: bool) -> serde_json::Value {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for raw in fields.split(';') {
        if raw.is_empty() {
            continue;
        }
        let (is_required, field) = match raw.strip_prefix('*') {
            Some(rest) => (true, rest),
            None => (false, raw),
        };
        let Some((name, spec)) = field.split_once(':') else {
            continue;
        };
        properties.insert(name.to_owned(), prop_schema(spec));
        if is_required {
            required.push(serde_json::Value::String(name.to_owned()));
        }
    }
    let mut schema = serde_json::Map::new();
    schema.insert(
        "type".to_owned(),
        serde_json::Value::String("object".to_owned()),
    );
    schema.insert(
        "properties".to_owned(),
        serde_json::Value::Object(properties),
    );
    if !required.is_empty() {
        schema.insert("required".to_owned(), serde_json::Value::Array(required));
    }
    schema.insert(
        "additionalProperties".to_owned(),
        serde_json::Value::Bool(additional_properties),
    );
    serde_json::Value::Object(schema)
}

fn build_schema(spec: &str) -> serde_json::Value {
    if spec == "empty" {
        serde_json::json!({ "type": "object", "properties": {}, "additionalProperties": false })
    } else if spec == "open" {
        serde_json::json!({ "type": "object", "additionalProperties": true })
    } else if let Some(fields) = spec.strip_prefix("open:") {
        build_object(fields, true)
    } else {
        build_object(spec, false)
    }
}

/// Complete catalog of all 88 extended MCP operation schemas.
pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(EXTENDED_OPERATION_COUNT);
    for line in catalog::CATALOG.lines() {
        let mut parts = line.splitn(3, '|');
        let (Some(name), Some(desc), Some(schema)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        items.push(serde_json::json!({
            "name": name,
            "description": format!("{desc} {}", super::UNTRUSTED),
            "inputSchema": build_schema(schema),
        }));
    }
    items
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    #[test]
    fn catalog_builds_all_unique_valid_object_schemas() {
        let specs = super::all();
        assert_eq!(specs.len(), super::EXTENDED_OPERATION_COUNT);
        let mut names = BTreeSet::new();
        for spec in &specs {
            let name = spec
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            assert!(!name.is_empty());
            assert!(names.insert(name), "duplicate tool spec name {name}");
            let desc = spec
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            assert!(desc.ends_with(super::super::UNTRUSTED));
            let schema = spec
                .get("inputSchema")
                .and_then(serde_json::Value::as_object)
                .unwrap_or_else(|| unreachable!());
            assert_eq!(
                schema.get("type").and_then(serde_json::Value::as_str),
                Some("object")
            );
            if let Some(required) = schema.get("required").and_then(serde_json::Value::as_array) {
                let props = schema
                    .get("properties")
                    .and_then(serde_json::Value::as_object)
                    .unwrap_or_else(|| unreachable!());
                for field in required {
                    let key = field.as_str().unwrap_or_default();
                    assert!(
                        props.contains_key(key),
                        "{name} requires missing property {key}"
                    );
                }
            }
        }
    }
}
