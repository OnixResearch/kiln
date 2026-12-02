//! Target parsing, typed runbook parameter coercion, and single dispatch body building.

pub fn parse_dispatch_target(raw: &str) -> Result<(&str, &str), String> {
    if raw.is_empty()
        || raw.len() > 1280
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err("developer --target requires REPO@REF".into());
    }
    let Some((repo, reference)) = raw.split_once('@') else {
        return Err("developer --target requires REPO@REF".into());
    };
    if repo.is_empty()
        || repo.len() > 256
        || reference.is_empty()
        || reference.len() > 1024
        || reference.contains('@')
        || reference.starts_with('-')
        || reference.contains("..")
    {
        return Err("developer --target requires REPO@REF".into());
    }
    Ok((repo, reference))
}

fn is_canonical_i64(raw: &str) -> bool {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
}

pub fn extract_runbook_param_kinds(
    list_response: &serde_json::Value,
    runbook_id: &str,
) -> Option<std::collections::BTreeMap<String, String>> {
    if list_response
        .get("schema")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| s != crate::runbooks::RUNBOOKS_VIEW_SCHEMA)
    {
        return None;
    }
    let runbooks = list_response.get("runbooks")?.as_array()?;
    let runbook = runbooks
        .iter()
        .find(|rb| rb.get("id").and_then(serde_json::Value::as_str) == Some(runbook_id))?;
    let params = runbook.get("params")?.as_array()?;
    let kinds = params
        .iter()
        .filter_map(|param| {
            let name = param.get("name").and_then(serde_json::Value::as_str)?;
            let kind = param.get("kind").and_then(serde_json::Value::as_str)?;
            Some((name.to_owned(), kind.to_owned()))
        })
        .collect();
    Some(kinds)
}

pub fn parse_param_value(raw: &str) -> serde_json::Value {
    match raw {
        "true" => serde_json::Value::Bool(true),
        "false" => serde_json::Value::Bool(false),
        _ if is_canonical_i64(raw) => match raw.parse::<i64>() {
            Ok(n) => serde_json::Value::Number(n.into()),
            Err(_) => serde_json::Value::String(raw.to_owned()),
        },
        _ => serde_json::Value::String(raw.to_owned()),
    }
}

pub fn parse_param_value_for_kind(raw: &str, kind: Option<&str>) -> serde_json::Value {
    match kind {
        Some("bool") => match raw {
            "true" => serde_json::Value::Bool(true),
            "false" => serde_json::Value::Bool(false),
            _ => serde_json::Value::String(raw.to_owned()),
        },
        Some("integer") => {
            if is_canonical_i64(raw)
                && let Ok(n) = raw.parse::<i64>()
            {
                serde_json::Value::Number(n.into())
            } else {
                serde_json::Value::String(raw.to_owned())
            }
        }
        Some("enum" | "relative_path") => serde_json::Value::String(raw.to_owned()),
        _ => parse_param_value(raw),
    }
}

pub fn parse_dispatch_params(
    entries: &[String],
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    parse_dispatch_params_with_schema(entries, None)
}

const MAX_DISPATCH_PARAMS: usize = 256;

pub fn parse_dispatch_params_with_schema(
    entries: &[String],
    param_kinds: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    if entries.len() > MAX_DISPATCH_PARAMS {
        return Err("developer --param count exceeds bound".into());
    }
    let mut map = serde_json::Map::with_capacity(entries.len());
    for entry in entries {
        let Some((key, raw_value)) = entry.split_once('=') else {
            return Err("developer --param requires KEY=VALUE".into());
        };
        if !crate::runbooks::valid_param_name(key) {
            return Err("developer --param key invalid".into());
        }
        if map.contains_key(key) {
            return Err("developer duplicate --param key".into());
        }
        let kind = param_kinds
            .and_then(|kinds| kinds.get(key))
            .map(String::as_str);
        map.insert(key.to_owned(), parse_param_value_for_kind(raw_value, kind));
    }
    Ok(map)
}

pub fn dispatch_body(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<(String, String, serde_json::Value), String> {
    dispatch_body_with_schema(options, None)
}

pub fn dispatch_body_with_schema(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
    param_kinds: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<(String, String, serde_json::Value), String> {
    let runbook = super::super::actions::required_option(options, "--runbook")?;
    if !crate::runbooks::valid_runbook_id(runbook) {
        return Err("developer runbook identity invalid".into());
    }
    let request_id = super::super::actions::required_option(options, "--request-id")?;
    if !crate::profile::identifier(request_id) {
        return Err("developer request identity invalid".into());
    }
    let target = super::super::actions::required_option(options, "--target")?;
    parse_dispatch_target(target)?;
    let output = super::super::actions::output_mode(options)?;
    let empty = Vec::new();
    let params =
        parse_dispatch_params_with_schema(options.get("--param").unwrap_or(&empty), param_kinds)?;
    Ok((
        runbook.to_owned(),
        output.to_owned(),
        serde_json::json!({
            "request_id": request_id,
            "target": target,
            "params": serde_json::Value::Object(params),
        }),
    ))
}
