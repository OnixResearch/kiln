//! Deterministic secret-key detection and free-form text redaction.

const SECRET_KEY_FRAGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "x-api-key",
    "x_api_key",
    "access_token",
    "refresh_token",
    "client_secret",
    "private_key",
    "private-key",
    "authorization",
    "bearer",
    "credential",
    "cookie",
    "signing_key",
    "ssh_key",
];

const SECRET_VALUE_MARKERS: &[&str] = &[
    "BEGIN PRIVATE KEY",
    "BEGIN RSA PRIVATE KEY",
    "BEGIN OPENSSH PRIVATE KEY",
    "BEGIN EC PRIVATE KEY",
    "BEGIN DSA PRIVATE KEY",
    "API_KEY=",
    "SECRET_KEY=",
    "PASSWORD=",
    "RAW_SECRET:",
    "Authorization:",
    "X-Api-Key:",
    "Bearer ",
    "ghp_",
    "github_pat_",
    "glpat-",
    "sk-live-",
    "sk-proj-",
    "sk-ant-",
];

const PREFIX_SECRET_MARKERS: &[&str] = &[
    "Bearer ",
    "X-Api-Key: ",
    "X-Api-Key:",
    "API_KEY=",
    "SECRET_KEY=",
    "PASSWORD=",
    "RAW_SECRET:",
];

const STANDALONE_TOKEN_PREFIXES: &[&str] = &[
    "ghp_",
    "github_pat_",
    "glpat-",
    "sk-live-",
    "sk-proj-",
    "sk-ant-",
];

pub(super) fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SECRET_KEY_FRAGMENTS
        .iter()
        .any(|fragment| lower.contains(fragment))
}

pub(super) fn contains_secret_marker(text: &str) -> bool {
    SECRET_VALUE_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
}

pub(super) fn value_has_secret(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => contains_secret_marker(text),
        serde_json::Value::Array(items) => items.iter().any(value_has_secret),
        serde_json::Value::Object(map) => map
            .iter()
            .any(|(key, entry)| is_sensitive_key(key) || value_has_secret(entry)),
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            false
        }
    }
}

fn is_token_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b',' | b';' | b'"' | b'\'' | b')' | b']' | b'}')
}

fn scrub_pem_blocks(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        if let Some(before) = rest.get(..begin_pos) {
            output.push_str(before);
        }
        let after_begin = rest.get(begin_pos..).unwrap_or("");
        if let Some(key_pos) = after_begin.find("PRIVATE KEY-----") {
            output.push_str(super::policy::REDACTED_MARKER);
            let search_end_from = key_pos.saturating_add("PRIVATE KEY-----".len());
            let tail = after_begin.get(search_end_from..).unwrap_or("");
            if let Some(end_pos) = tail.find("-----END ") {
                let after_end = tail.get(end_pos..).unwrap_or("");
                if let Some(end_key_pos) = after_end.find("PRIVATE KEY-----") {
                    let resume = end_key_pos.saturating_add("PRIVATE KEY-----".len());
                    rest = after_end.get(resume..).unwrap_or("");
                    continue;
                }
            }
            rest = "";
        } else {
            output.push_str("-----BEGIN ");
            rest = after_begin.get("-----BEGIN ".len()..).unwrap_or("");
        }
    }
    output.push_str(rest);
    output
}

fn scrub_prefixed_marker(input: &str, marker: &str, should_keep_prefix: bool) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(marker) {
        if let Some(before) = rest.get(..pos) {
            output.push_str(before);
        }
        let after_marker_start = pos.saturating_add(marker.len());
        let after_marker = rest.get(after_marker_start..).unwrap_or("");
        if should_keep_prefix {
            output.push_str(marker);
        }
        if let Some(already) = after_marker.strip_prefix(super::policy::REDACTED_MARKER) {
            output.push_str(super::policy::REDACTED_MARKER);
            rest = already;
            continue;
        }
        let token_len = after_marker
            .as_bytes()
            .iter()
            .position(|byte| is_token_delimiter(*byte))
            .unwrap_or(after_marker.len());
        if token_len > 0 || !should_keep_prefix {
            output.push_str(super::policy::REDACTED_MARKER);
        }
        rest = after_marker.get(token_len..).unwrap_or("");
    }
    output.push_str(rest);
    output
}

// r[impl kiln.eco.infra.observability.redaction]
/// Deterministically scrub bearer tokens, API keys, `ghp_`/`github_pat_` tokens,
/// and PEM private-key blocks from free-form text, replacing secret spans with
/// [`super::REDACTED_MARKER`] (`"[REDACTED]"`).
#[must_use]
pub fn scrub_secret_text(text: &str) -> String {
    let mut scrubbed = scrub_pem_blocks(text);
    for marker in PREFIX_SECRET_MARKERS {
        scrubbed = scrub_prefixed_marker(&scrubbed, marker, true);
    }
    for prefix in STANDALONE_TOKEN_PREFIXES {
        scrubbed = scrub_prefixed_marker(&scrubbed, prefix, false);
    }
    scrubbed
}
