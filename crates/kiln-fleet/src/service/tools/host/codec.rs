//! Identifier validators, client-name normalization, and JSON-RPC reply builders.

/// Path identities are exactly 64 lowercase hex characters.
pub(super) fn identity(value: &str) -> Result<String, String> {
    crate::service::tools::addon::check::hex_identity(value, "identity")
}

/// Swarm member names match `[a-z0-9][a-z0-9-]*` within 64 bytes.
pub(super) fn valid_member_name(value: &str) -> Result<String, String> {
    let mut bytes = value.bytes();
    let is_valid = !value.is_empty()
        && value.len() <= kiln_fleet_core::MAX_MEMBER_NAME_BYTES
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if is_valid {
        Ok(value.to_owned())
    } else {
        Err("member must match [a-z0-9][a-z0-9-]* within 64 bytes".to_owned())
    }
}

/// Holder tool for an MCP client name.
#[must_use]
pub fn tool_for_client(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let has_token = |wanted: &str| tokens.contains(&wanted);
    if lower.contains("claude") {
        return "claude-code".to_owned();
    }
    if lower.contains("codex") {
        return "codex".to_owned();
    }
    if has_token("omp") || has_token("pi") || lower.contains("oh-my-pi") {
        return "omp".to_owned();
    }
    if lower.contains("antigravity") || has_token("agy") || lower.contains("gemini") {
        return "antigravity".to_owned();
    }
    let sanitised: String = lower
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .take(super::MAX_TOOL_BYTES)
        .collect();
    let trimmed = sanitised.trim_matches('-');
    if trimmed.is_empty() {
        super::FALLBACK_TOOL.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(in crate::service::tools) fn valid_machine_label(value: &str) -> Result<String, String> {
    if crate::config::machine_label(value) {
        Ok(value.to_owned())
    } else {
        Err("machine must be a lowercase machine label [a-z0-9][a-z0-9-]*".to_owned())
    }
}

pub(in crate::service) fn validate_owned_id(
    value: &str,
    valid: bool,
    field: &str,
    expectation: &str,
) -> Result<String, String> {
    if valid {
        Ok(value.to_owned())
    } else {
        Err(format!("{field} must be {expectation}"))
    }
}

pub(in crate::service) fn valid_path_id(value: &str, field: &str) -> Result<String, String> {
    validate_owned_id(
        value,
        kiln_types::is_valid_segment(value, 128),
        field,
        "a valid path identifier",
    )
}

#[must_use]
pub(super) fn result_reply(id: &serde_json::Value, result: serde_json::Value) -> String {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

#[must_use]
pub(super) fn error_reply(id: &serde_json::Value, code: i64, message: &str) -> String {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        .to_string()
}
