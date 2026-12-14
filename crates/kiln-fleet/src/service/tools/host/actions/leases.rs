//! Claim lifecycle and attempt handoff request builders.

const MIN_WAIT_SECS: u64 = 1;
const MAX_WAIT_SECS: u64 = 300;

enum ListCardinality {
    AllowEmpty,
    NonEmpty,
}

enum ClaimScopeInput {
    Single(String),
    Multiple(Vec<String>),
}

pub(super) fn build_acquire(
    arguments: &serde_json::Value,
    holder_tool: &str,
) -> Result<super::PreparedRequest, String> {
    let purpose = require_non_empty_str(arguments, "kiln_claim", "purpose")?;
    let session = require_non_empty_str(arguments, "kiln_claim", "session")?;
    let lease_minutes = opt_positive_u64(arguments, "kiln_claim", "lease_minutes")?;
    let mut body = serde_json::json!({
        "purpose": purpose,
        "session": session,
        "tool": holder_tool,
    });
    let Some(object) = body.as_object_mut() else {
        return Err("kiln_claim internal body construction error".to_owned());
    };
    let scope_input = parse_claim_scope(arguments)?;
    let has_scope = match scope_input {
        Some(ClaimScopeInput::Single(single)) => {
            object.insert("scope".into(), serde_json::json!(single));
            true
        }
        Some(ClaimScopeInput::Multiple(scopes)) => {
            object.insert("scopes".into(), serde_json::json!(scopes));
            true
        }
        None => false,
    };
    let has_files = insert_non_empty_string_array(arguments, "kiln_claim", "files", object)?;
    let has_repo = insert_optional_claim_fields(arguments, lease_minutes, object)?;
    if has_files && !has_repo {
        return Err("kiln_claim files requires a non-empty string repo".to_owned());
    }
    if !has_scope && !has_files {
        return Err("kiln_claim requires `scope` or `files` with `repo`".to_owned());
    }
    Ok(super::json_tracked(
        "POST",
        "/v1/claims".to_owned(),
        Some(body),
        super::ClaimTrackEffect::Claim { lease_minutes },
    ))
}

fn parse_claim_scope(arguments: &serde_json::Value) -> Result<Option<ClaimScopeInput>, String> {
    let Some(raw) = arguments.get("scope").filter(|val| !val.is_null()) else {
        return Ok(None);
    };
    match raw {
        serde_json::Value::String(single) => {
            if single.trim().is_empty() {
                return Err("kiln_claim scope must not be empty".to_owned());
            }
            Ok(Some(ClaimScopeInput::Single(single.clone())))
        }
        serde_json::Value::Array(_) => {
            let scopes = parse_string_list(raw, "kiln_claim", "scope", ListCardinality::NonEmpty)?;
            Ok(Some(ClaimScopeInput::Multiple(scopes)))
        }
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Object(_) => Err(
            "kiln_claim scope must be a non-empty string or non-empty array of strings".to_owned(),
        ),
    }
}

fn require_non_empty_str(
    arguments: &serde_json::Value,
    operation: &str,
    key: &str,
) -> Result<String, String> {
    let value = super::require_str(arguments, operation, key)?;
    if value.trim().is_empty() {
        return Err(format!("{operation} {key} must not be empty"));
    }
    Ok(value)
}

fn insert_optional_claim_fields(
    arguments: &serde_json::Value,
    lease_minutes: Option<u64>,
    object: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<bool, String> {
    if let Some(minutes) = lease_minutes {
        object.insert("lease_minutes".into(), serde_json::json!(minutes));
    }
    let has_repo = if let Some(raw_repo) = arguments.get("repo").filter(|val| !val.is_null()) {
        let repo = raw_repo
            .as_str()
            .filter(|val| !val.trim().is_empty())
            .ok_or("kiln_claim repo must be a non-empty string")?;
        object.insert("repo".into(), serde_json::json!(repo));
        true
    } else {
        false
    };
    if let Some(raw_pinned) = arguments.get("pinned").filter(|val| !val.is_null()) {
        let pinned = parse_string_list(
            raw_pinned,
            "kiln_claim",
            "pinned",
            ListCardinality::AllowEmpty,
        )?;
        object.insert("pinned".into(), serde_json::json!(pinned));
    }
    if let Some(raw_force) = arguments.get("force_whole").filter(|val| !val.is_null()) {
        let is_force_whole = raw_force
            .as_bool()
            .ok_or("kiln_claim force_whole must be a boolean")?;
        object.insert("force_whole".into(), serde_json::json!(is_force_whole));
    }
    if let Some(raw_reason) = arguments.get("reason").filter(|val| !val.is_null()) {
        let reason = raw_reason
            .as_str()
            .ok_or("kiln_claim reason must be a string")?;
        object.insert("reason".into(), serde_json::json!(reason));
    }
    if let Some(raw_wait) = arguments.get("wait_secs").filter(|val| !val.is_null()) {
        let wait = raw_wait
            .as_u64()
            .filter(|secs| (MIN_WAIT_SECS..=MAX_WAIT_SECS).contains(secs))
            .ok_or("kiln_claim wait_secs must be an integer between 1 and 300")?;
        object.insert("wait_secs".into(), serde_json::json!(wait));
    }
    Ok(has_repo)
}

fn insert_non_empty_string_array(
    arguments: &serde_json::Value,
    operation: &str,
    key: &str,
    object: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<bool, String> {
    let Some(raw) = arguments.get(key).filter(|val| !val.is_null()) else {
        return Ok(false);
    };
    let items = parse_string_list(raw, operation, key, ListCardinality::NonEmpty)?;
    object.insert(key.into(), serde_json::json!(items));
    Ok(true)
}

fn parse_string_list(
    raw: &serde_json::Value,
    operation: &str,
    key: &str,
    cardinality: ListCardinality,
) -> Result<Vec<String>, String> {
    let items = raw
        .as_array()
        .ok_or_else(|| format!("{operation} {key} must be an array of strings"))?;
    if matches!(cardinality, ListCardinality::NonEmpty) && items.is_empty() {
        return Err(format!("{operation} {key} must not be empty"));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .filter(|val| !val.trim().is_empty())
            .ok_or_else(|| format!("{operation} {key} items must be non-empty strings"))?;
        out.push(text.to_owned());
    }
    Ok(out)
}

fn opt_positive_u64(
    arguments: &serde_json::Value,
    operation: &str,
    key: &str,
) -> Result<Option<u64>, String> {
    let Some(raw) = arguments.get(key).filter(|val| !val.is_null()) else {
        return Ok(None);
    };
    let value = raw
        .as_u64()
        .filter(|val| *val >= 1)
        .ok_or_else(|| format!("{operation} {key} must be a positive integer"))?;
    Ok(Some(value))
}

pub(super) fn build_touched(
    arguments: &serde_json::Value,
    tracker: &super::super::cadence::ClaimTracker,
) -> Result<super::PreparedRequest, String> {
    let claim_id =
        super::super::codec::identity(&super::require_str(arguments, "kiln_touched", "claim")?)?;
    let fence = tracker.resolve_fence(
        &claim_id,
        super::opt_u64(arguments, "fence"),
        "kiln_touched",
    )?;
    let raw_files = arguments
        .get("files")
        .ok_or("kiln_touched needs an array files")?;
    let files = parse_string_list(
        raw_files,
        "kiln_touched",
        "files",
        ListCardinality::AllowEmpty,
    )?;
    let mut body = serde_json::json!({
        "fence": fence,
        "files": files,
    });
    if let Some(raw_pinned) = arguments.get("pinned").filter(|val| !val.is_null()) {
        let pinned = parse_string_list(
            raw_pinned,
            "kiln_touched",
            "pinned",
            ListCardinality::AllowEmpty,
        )?;
        if let Some(object) = body.as_object_mut() {
            object.insert("pinned".into(), serde_json::json!(pinned));
        }
    }
    Ok(super::json_tracked(
        "POST",
        format!("/v1/claims/{claim_id}/touched"),
        Some(body),
        super::ClaimTrackEffect::Touch {
            claim_id,
            used_fence: fence,
        },
    ))
}

fn build_claim_fence_post(
    arguments: &serde_json::Value,
    tracker: &super::super::cadence::ClaimTracker,
    tool: &str,
    suffix: &str,
    extra: Option<(&str, serde_json::Value)>,
    effect: impl FnOnce(String, u64) -> super::ClaimTrackEffect,
) -> Result<super::PreparedRequest, String> {
    let claim_id = super::super::codec::identity(&super::require_str(arguments, tool, "claim")?)?;
    let fence = tracker.resolve_fence(&claim_id, super::opt_u64(arguments, "fence"), tool)?;
    let mut body = serde_json::json!({ "fence": fence });
    if let (Some((key, val)), Some(object)) = (extra, body.as_object_mut()) {
        object.insert(key.into(), val);
    }
    Ok(super::json_tracked(
        "POST",
        format!("/v1/claims/{claim_id}/{suffix}"),
        Some(body),
        effect(claim_id, fence),
    ))
}

pub(super) fn build_renew(
    arguments: &serde_json::Value,
    tracker: &super::super::cadence::ClaimTracker,
) -> Result<super::PreparedRequest, String> {
    let extra = super::opt_u64(arguments, "lease_minutes")
        .map(|minutes| ("lease_minutes", serde_json::json!(minutes)));
    build_claim_fence_post(
        arguments,
        tracker,
        "kiln_renew",
        "renew",
        extra,
        |claim_id, used_fence| super::ClaimTrackEffect::Renew {
            claim_id,
            used_fence,
        },
    )
}

pub(super) fn build_release(
    arguments: &serde_json::Value,
    tracker: &super::super::cadence::ClaimTracker,
) -> Result<super::PreparedRequest, String> {
    let extra = super::opt_str(arguments, "note").map(|note| ("note", serde_json::json!(note)));
    build_claim_fence_post(
        arguments,
        tracker,
        "kiln_release",
        "release",
        extra,
        |claim_id, _| super::ClaimTrackEffect::Release { claim_id },
    )
}

pub(super) fn build_batch_renew(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let session = super::require_str(arguments, "kiln_renew_session", "session")?;
    if session.trim().is_empty() {
        return Err("kiln_renew_session session must not be empty".to_owned());
    }
    let mut body = serde_json::json!({ "session": session });
    if let Some(object) = body.as_object_mut() {
        if let Some(raw_tool) = arguments.get("tool") {
            let tool = raw_tool
                .as_str()
                .ok_or("kiln_renew_session tool must be a string")?;
            object.insert("tool".into(), serde_json::json!(tool));
        }
        if let Some(minutes) = super::opt_u64(arguments, "lease_minutes") {
            object.insert("lease_minutes".into(), serde_json::json!(minutes));
        }
    }
    Ok(super::json_tracked(
        "POST",
        "/v1/claims/renew-session".to_owned(),
        Some(body),
        super::ClaimTrackEffect::RenewSession,
    ))
}

pub(super) fn build_handoff(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let attempt =
        super::super::codec::identity(&super::require_str(arguments, "kiln_handoff", "attempt")?)?;
    let body = serde_json::json!({
        "fence": super::require_u64(arguments, "kiln_handoff", "fence")?,
        "commit": super::require_str(arguments, "kiln_handoff", "commit")?,
    });
    Ok(super::json_post(
        format!("/v1/attempts/{attempt}/handoff"),
        body,
    ))
}
