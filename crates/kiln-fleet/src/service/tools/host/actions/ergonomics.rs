//! Request builders for ergonomic work queries (`kiln_work`) and composite
//! MCP primitives (`kiln_status`, `kiln_fence`).

const MAX_WORK_LIMIT: u64 = 200;
const DEFAULT_STATUS_WORK_LIMIT: usize = 10;
const MAX_STATUS_WORK_LIMIT: u64 = 50;

const WORK_ALLOWED_KEYS: &[&str] = &["repo", "actionable_only", "compact", "limit", "offset"];
const STATUS_ALLOWED_KEYS: &[&str] = &["repo", "work_limit"];

const FENCE_CLAIM_KEYS: &[&str] = &[
    "scope",
    "files",
    "repo",
    "pinned",
    "force_whole",
    "reason",
    "wait_secs",
    "purpose",
    "session",
    "lease_minutes",
];
const FENCE_WIDEN_KEYS: &[&str] = &["claim", "fence", "scope", "lease_minutes", "request_id"];
const FENCE_NARROW_KEYS: &[&str] = &["claim", "fence", "scope", "request_id"];
const FENCE_RENEW_KEYS: &[&str] = &["claim", "fence", "lease_minutes"];
const FENCE_TOUCHED_KEYS: &[&str] = &["claim", "fence", "files", "pinned"];
const FENCE_RELEASE_KEYS: &[&str] = &["claim", "fence", "note"];

pub(super) fn build_work(arguments: &serde_json::Value) -> Result<super::PreparedRequest, String> {
    let obj = require_object(arguments, "kiln_work")?;
    reject_unknown_keys(obj, "kiln_work", WORK_ALLOWED_KEYS)?;

    let mut params: Vec<(&str, String)> = Vec::with_capacity(5);
    if let Some(raw_repo) = obj.get("repo").filter(|val| !val.is_null()) {
        let repo = raw_repo
            .as_str()
            .ok_or("kiln_work repo must be a string")?;
        let validated = crate::projects::validate_repo_name(repo)
            .map_err(|msg| format!("kiln_work repo invalid: {msg}"))?;
        params.push(("repo", validated));
    }
    if let Some(raw_actionable) = obj.get("actionable_only").filter(|val| !val.is_null()) {
        let is_actionable_only = raw_actionable
            .as_bool()
            .ok_or("kiln_work actionable_only must be a boolean")?;
        params.push((
            "actionable_only",
            if is_actionable_only { "true" } else { "false" }.to_owned(),
        ));
    }
    if let Some(raw_compact) = obj.get("compact").filter(|val| !val.is_null()) {
        let is_compact = raw_compact
            .as_bool()
            .ok_or("kiln_work compact must be a boolean")?;
        params.push((
            "compact",
            if is_compact { "true" } else { "false" }.to_owned(),
        ));
    }
    if let Some(raw_limit) = obj.get("limit").filter(|val| !val.is_null()) {
        let limit = raw_limit
            .as_u64()
            .filter(|val| (1..=MAX_WORK_LIMIT).contains(val))
            .ok_or_else(|| {
                format!("kiln_work limit must be an integer within 1..={MAX_WORK_LIMIT}")
            })?;
        params.push(("limit", limit.to_string()));
    }
    if let Some(raw_offset) = obj.get("offset").filter(|val| !val.is_null()) {
        let offset = raw_offset
            .as_u64()
            .ok_or("kiln_work offset must be a non-negative integer")?;
        params.push(("offset", offset.to_string()));
    }

    let path = append_encoded_query("/v1/work", &params);
    Ok(super::json_get(path))
}

pub(super) fn build_status(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let obj = require_object(arguments, "kiln_status")?;
    reject_unknown_keys(obj, "kiln_status", STATUS_ALLOWED_KEYS)?;

    let repo = if let Some(raw_repo) = obj.get("repo").filter(|val| !val.is_null()) {
        let raw = raw_repo
            .as_str()
            .ok_or("kiln_status repo must be a string")?;
        Some(
            crate::projects::validate_repo_name(raw)
                .map_err(|msg| format!("kiln_status repo invalid: {msg}"))?,
        )
    } else {
        None
    };

    let work_limit = if let Some(raw_limit) = obj.get("work_limit").filter(|val| !val.is_null()) {
        let parsed = raw_limit
            .as_u64()
            .filter(|val| (1..=MAX_STATUS_WORK_LIMIT).contains(val))
            .ok_or_else(|| {
                format!(
                    "kiln_status work_limit must be an integer within 1..={MAX_STATUS_WORK_LIMIT}"
                )
            })?;
        usize::try_from(parsed).map_err(|_| "kiln_status work_limit out of range".to_owned())?
    } else {
        DEFAULT_STATUS_WORK_LIMIT
    };

    Ok(super::PreparedRequest::StatusDigest(super::StatusRequest {
        repo,
        work_limit,
    }))
}

pub(super) fn build_fence(
    arguments: &serde_json::Value,
    holder_tool: &str,
    tracker: &super::super::cadence::ClaimTracker,
) -> Result<super::PreparedRequest, String> {
    let obj = require_object(arguments, "kiln_fence")?;
    let action = obj
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or("kiln_fence requires a string `action` (`claim` | `widen` | `narrow` | `renew` | `touched` | `release`)")?;

    let allowed = match action {
        "claim" => FENCE_CLAIM_KEYS,
        "widen" => FENCE_WIDEN_KEYS,
        "narrow" => FENCE_NARROW_KEYS,
        "renew" => FENCE_RENEW_KEYS,
        "touched" => FENCE_TOUCHED_KEYS,
        "release" => FENCE_RELEASE_KEYS,
        other => {
            return Err(format!(
                "kiln_fence unknown action `{other}`; expected one of claim, widen, narrow, renew, touched, release"
            ));
        }
    };

    let mut forwarded = serde_json::Map::with_capacity(obj.len());
    for (key, value) in obj {
        if key == "action" {
            continue;
        }
        if !allowed.contains(&key.as_str()) {
            return Err(format!(
                "kiln_fence action `{action}` does not accept parameter `{key}`"
            ));
        }
        forwarded.insert(key.clone(), value.clone());
    }
    let inner = serde_json::Value::Object(forwarded);

    match action {
        "claim" => super::leases::build_acquire(&inner, holder_tool),
        "widen" => super::resolve_addon("kiln_claim_widen", &inner, tracker),
        "narrow" => super::resolve_addon("kiln_claim_narrow", &inner, tracker),
        "renew" => super::leases::build_renew(&inner, tracker),
        "touched" => super::leases::build_touched(&inner, tracker),
        "release" => super::leases::build_release(&inner, tracker),
        _ => Err(format!("kiln_fence unknown action `{action}`")),
    }
}

fn require_object<'a>(
    arguments: &'a serde_json::Value,
    tool: &str,
) -> Result<&'a serde_json::Map<String, serde_json::Value>, String> {
    arguments
        .as_object()
        .ok_or_else(|| format!("{tool} arguments must be a JSON object"))
}

fn reject_unknown_keys(
    obj: &serde_json::Map<String, serde_json::Value>,
    tool: &str,
    allowed: &[&str],
) -> Result<(), String> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{tool} does not accept parameter `{key}`"));
        }
    }
    Ok(())
}

pub(in crate::service::tools::host) fn append_encoded_query(
    base: &str,
    params: &[(&str, String)],
) -> String {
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

fn encode_query_value(raw: &str) -> String {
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
