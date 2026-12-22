const MAX_SCHEMA_NODES: usize = 4096;

pub struct ClassifyInput<'a> {
    pub status: u16,
    pub body: &'a [u8],
    pub is_truncated: bool,
    pub schema: &'a serde_json::Value,
    pub components: &'a serde_json::Value,
}

pub fn openapi_path() -> std::path::PathBuf {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap_or(manifest_dir)
        .join("contracts/http-api/openapi.json")
}

pub fn load_openapi() -> crate::harness::TestResult<serde_json::Value> {
    let text = std::fs::read_to_string(openapi_path())?;
    Ok(serde_json::from_str(&text)?)
}

fn resolve_schema<'a>(
    schema: &'a serde_json::Value,
    components: &'a serde_json::Value,
) -> Result<&'a serde_json::Value, String> {
    let Some(reference) = schema.get("$ref").and_then(serde_json::Value::as_str) else {
        return Ok(schema);
    };
    let name = reference
        .strip_prefix("#/components/schemas/")
        .ok_or_else(|| format!("unsupported reference {reference}"))?;
    components
        .get("schemas")
        .and_then(|schemas| schemas.get(name))
        .ok_or_else(|| format!("unresolved reference {reference}"))
}

fn type_matches(name: &str, value: &serde_json::Value) -> Result<bool, String> {
    Ok(match name {
        "string" => value.is_string(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        other => return Err(format!("unsupported schema type {other}")),
    })
}

fn validate_scalar_constraints(
    value: &serde_json::Value,
    schema: &serde_json::Value,
) -> Result<bool, String> {
    const SUPPORTED: [&str; 10] = [
        "type",
        "properties",
        "required",
        "additionalProperties",
        "items",
        "maxItems",
        "enum",
        "nullable",
        "description",
        "format",
    ];
    if let Some(keyword) = schema
        .as_object()
        .ok_or("schema must be an object")?
        .keys()
        .find(|keyword| !SUPPORTED.contains(&keyword.as_str()))
    {
        return Err(format!("unsupported schema keyword {keyword}"));
    }
    if value.is_null() {
        return if schema.get("nullable").and_then(serde_json::Value::as_bool) == Some(true) {
            Ok(true)
        } else {
            Err("unexpected null".into())
        };
    }
    if let Some(name) = schema.get("type") {
        let name = name.as_str().ok_or("schema type must be a string")?;
        if !type_matches(name, value)? {
            return Err(format!("type mismatch: expected {name}"));
        }
    }
    if let Some(allowed) = schema.get("enum")
        && !allowed
            .as_array()
            .is_some_and(|allowed| allowed.contains(value))
    {
        return Err("enum mismatch".into());
    }
    Ok(false)
}

struct ValidationStack<'a> {
    items: Vec<(&'a serde_json::Value, &'a serde_json::Value)>,
}

impl<'a> ValidationStack<'a> {
    fn new(root_value: &'a serde_json::Value, root_schema: &'a serde_json::Value) -> Self {
        let mut items = Vec::with_capacity(64);
        items.push((root_value, root_schema));
        Self { items }
    }

    fn push(
        &mut self,
        value: &'a serde_json::Value,
        schema: &'a serde_json::Value,
    ) -> Result<(), String> {
        if self.items.len() >= MAX_SCHEMA_NODES {
            return Err("schema validation stack limit exceeded".into());
        }
        self.items.push((value, schema));
        Ok(())
    }

    fn pop(&mut self) -> Option<(&'a serde_json::Value, &'a serde_json::Value)> {
        self.items.pop()
    }
}

fn queue_object_children<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    schema: &'a serde_json::Value,
    stack: &mut ValidationStack<'a>,
) -> Result<(), String> {
    for required in schema
        .get("required")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let key = required
            .as_str()
            .ok_or("required entries must be strings")?;
        if !object.contains_key(key) {
            return Err(format!("missing required {key}"));
        }
    }
    let properties = schema
        .get("properties")
        .and_then(serde_json::Value::as_object);
    let is_closed = schema
        .get("additionalProperties")
        .and_then(serde_json::Value::as_bool)
        == Some(false);
    for (key, field) in object {
        match properties.and_then(|props| props.get(key)) {
            Some(property) => stack.push(field, property)?,
            None if is_closed => return Err(format!("unexpected property {key}")),
            None => {}
        }
    }
    Ok(())
}

fn queue_array_children<'a>(
    items: &'a [serde_json::Value],
    schema: &'a serde_json::Value,
    stack: &mut ValidationStack<'a>,
) -> Result<(), String> {
    if let Some(max) = schema.get("maxItems").and_then(serde_json::Value::as_u64) {
        let count = u64::try_from(items.len()).map_err(|_| "array length overflow".to_owned())?;
        if count > max {
            return Err("too many items".into());
        }
    }
    if let Some(item_schema) = schema.get("items") {
        for item in items {
            stack.push(item, item_schema)?;
        }
    }
    Ok(())
}

/// Independent OpenAPI 3.0 subset validator; unknown constructs fail closed.
pub fn validate(
    root_value: &serde_json::Value,
    root_schema: &serde_json::Value,
    components: &serde_json::Value,
) -> Result<(), String> {
    let mut stack = ValidationStack::new(root_value, root_schema);
    let mut visited: usize = 0;
    while let Some((value, raw_schema)) = stack.pop() {
        visited = visited.saturating_add(1);
        if visited > MAX_SCHEMA_NODES {
            return Err("schema validation node limit exceeded".into());
        }
        let schema = resolve_schema(raw_schema, components)?;
        if validate_scalar_constraints(value, schema)? {
            continue;
        }
        if let Some(object) = value.as_object() {
            queue_object_children(object, schema, &mut stack)?;
        }
        if let Some(items) = value.as_array() {
            queue_array_children(items, schema, &mut stack)?;
        }
    }
    Ok(())
}

pub fn schema_for(openapi: &serde_json::Value, name: &str) -> serde_json::Value {
    openapi
        .get("components")
        .unwrap_or(&serde_json::Value::Null)
        .get("schemas")
        .unwrap_or(&serde_json::Value::Null)
        .get(name)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

/// Bounded lockstep client fixture: the byte bound applies before parsing and
/// no request is retried. A 2xx classification is never execution evidence.
pub fn classify(input: &ClassifyInput<'_>) -> &'static str {
    if input.is_truncated || input.body.len() > crate::harness::CLIENT_BODY_LIMIT {
        return "transport";
    }
    match input.status {
        401 => "authentication",
        403 => "authorization",
        404 => "not_found",
        200..=299 => match serde_json::from_slice::<serde_json::Value>(input.body) {
            Ok(value) if validate(&value, input.schema, input.components).is_ok() => "ok",
            _ => "schema_mismatch",
        },
        _ => "unknown",
    }
}
