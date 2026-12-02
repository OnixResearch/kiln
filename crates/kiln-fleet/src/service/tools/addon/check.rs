//! Argument validators, query encoding, and JSON helpers for extended MCP operations.

const HEX_IDENTITY_LEN: usize = 64;
const MAX_PANE_LEN: usize = 128;
const MAX_SLURM_JOB_ID_LEN: usize = 64;
const MAX_FINALIZER_ID_LEN: usize = 128;

/// Validate a 64-character lowercase hex identity.
pub(super) fn hex_identity(value: &str, field: &str) -> Result<String, String> {
    if value.len() == HEX_IDENTITY_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(value.to_owned())
    } else {
        Err(format!("{field} must be a 64-character lowercase hex id"))
    }
}

pub(super) fn valid_machine(value: &str) -> Result<String, String> {
    if crate::config::machine_label(value) {
        Ok(value.to_owned())
    } else {
        Err("machine must be a lowercase machine label [a-z0-9][a-z0-9-]*".to_owned())
    }
}

pub(super) fn valid_pane(value: &str) -> Result<String, String> {
    if !value.is_empty()
        && value.len() <= MAX_PANE_LEN
        && !value.contains('/')
        && !value.contains("..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'?' | b'#' | b'%' | b'\\'))
    {
        Ok(value.to_owned())
    } else {
        Err("pane must be a valid pane identifier".to_owned())
    }
}

pub(super) fn valid_slurm_job_id(value: &str) -> Result<String, String> {
    if !value.is_empty()
        && value.len() <= MAX_SLURM_JOB_ID_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        Ok(value.to_owned())
    } else {
        Err("job_id must be a valid Slurm job identifier".to_owned())
    }
}

pub(super) fn valid_finalizer_id(value: &str) -> Result<String, String> {
    if !value.is_empty()
        && value.len() <= MAX_FINALIZER_ID_LEN
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        Ok(value.to_owned())
    } else {
        Err("attempt_id must be a valid finalizer attempt identifier".to_owned())
    }
}

pub(super) fn encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(super) fn decode_percent(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        let Some(&byte) = bytes.get(idx) else {
            break;
        };
        if byte == b'%' {
            let Some(hex) = raw.get(idx.saturating_add(1)..idx.saturating_add(3)) else {
                return Err("malformed percent-encoding in URI".to_owned());
            };
            let decoded = u8::from_str_radix(hex, 16)
                .map_err(|_| "malformed hex escape in URI".to_owned())?;
            out.push(decoded);
            idx = idx.saturating_add(3);
        } else {
            out.push(byte);
            idx = idx.saturating_add(1);
        }
    }
    String::from_utf8(out).map_err(|_| "URI component is not valid UTF-8".to_owned())
}

pub(super) fn append_query(base: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return base.to_owned();
    }
    let query = params
        .iter()
        .map(|(key, value)| format!("{key}={}", encode_query_value(value)))
        .collect::<Vec<String>>()
        .join("&");
    format!("{base}?{query}")
}

pub(super) fn strip_keys(arguments: &serde_json::Value, keys: &[&str]) -> serde_json::Value {
    let Some(obj) = arguments.as_object() else {
        return serde_json::json!({});
    };
    let mut out = serde_json::Map::with_capacity(obj.len());
    for (key, value) in obj {
        if !keys.contains(&key.as_str()) {
            out.insert(key.clone(), value.clone());
        }
    }
    serde_json::Value::Object(out)
}

pub(super) fn req_str<'a>(
    arguments: &'a serde_json::Value,
    name: &str,
    key: &str,
) -> Result<&'a str, String> {
    arguments
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("{name} needs a string {key}"))
}

pub(super) fn require_str(
    arguments: &serde_json::Value,
    name: &str,
    key: &str,
) -> Result<(), String> {
    req_str(arguments, name, key).map(|_| ())
}

pub(super) fn require_u64(
    arguments: &serde_json::Value,
    name: &str,
    key: &str,
) -> Result<(), String> {
    if opt_u64(arguments, key).is_none() {
        return Err(format!("{name} needs an integer {key}"));
    }
    Ok(())
}

pub(super) fn require_bool(
    arguments: &serde_json::Value,
    name: &str,
    key: &str,
) -> Result<(), String> {
    if opt_bool(arguments, key).is_none() {
        return Err(format!("{name} needs a boolean {key}"));
    }
    Ok(())
}

pub(super) fn require_array(
    arguments: &serde_json::Value,
    name: &str,
    key: &str,
    label: &str,
) -> Result<(), String> {
    if !arguments.get(key).is_some_and(serde_json::Value::is_array) {
        return Err(format!("{name} needs {label} {key}"));
    }
    Ok(())
}

pub(super) fn opt_str<'a>(arguments: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(serde_json::Value::as_str)
}

pub(super) fn opt_u64(arguments: &serde_json::Value, key: &str) -> Option<u64> {
    arguments.get(key).and_then(serde_json::Value::as_u64)
}

pub(super) fn opt_bool(arguments: &serde_json::Value, key: &str) -> Option<bool> {
    arguments.get(key).and_then(serde_json::Value::as_bool)
}

pub(super) fn bool_query(is_enabled: bool) -> String {
    if is_enabled { "true" } else { "false" }.to_owned()
}
