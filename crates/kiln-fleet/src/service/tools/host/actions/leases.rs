//! Claim lifecycle and attempt handoff request builders.

pub(super) fn build_acquire(
    arguments: &serde_json::Value,
    holder_tool: &str,
) -> Result<super::PreparedRequest, String> {
    let lease_minutes = super::opt_u64(arguments, "lease_minutes");
    let mut body = serde_json::json!({
        "scope": super::require_str(arguments, "kiln_claim", "scope")?,
        "purpose": super::require_str(arguments, "kiln_claim", "purpose")?,
        "session": super::require_str(arguments, "kiln_claim", "session")?,
        "tool": holder_tool,
    });
    if let (Some(minutes), Some(object)) = (lease_minutes, body.as_object_mut()) {
        object.insert("lease_minutes".into(), serde_json::json!(minutes));
    }
    Ok(super::json_tracked(
        "POST",
        "/v1/claims".to_owned(),
        Some(body),
        super::ClaimTrackEffect::Claim { lease_minutes },
    ))
}

pub(super) fn build_renew(
    arguments: &serde_json::Value,
    tracker: &super::super::cadence::ClaimTracker,
) -> Result<super::PreparedRequest, String> {
    let claim_id =
        super::super::codec::identity(&super::require_str(arguments, "kiln_renew", "claim")?)?;
    let fence =
        tracker.resolve_fence(&claim_id, super::opt_u64(arguments, "fence"), "kiln_renew")?;
    let mut body = serde_json::json!({ "fence": fence });
    if let (Some(minutes), Some(object)) = (
        super::opt_u64(arguments, "lease_minutes"),
        body.as_object_mut(),
    ) {
        object.insert("lease_minutes".into(), serde_json::json!(minutes));
    }
    Ok(super::json_tracked(
        "POST",
        format!("/v1/claims/{claim_id}/renew"),
        Some(body),
        super::ClaimTrackEffect::Renew {
            claim_id,
            used_fence: fence,
        },
    ))
}

pub(super) fn build_release(
    arguments: &serde_json::Value,
    tracker: &super::super::cadence::ClaimTracker,
) -> Result<super::PreparedRequest, String> {
    let claim_id =
        super::super::codec::identity(&super::require_str(arguments, "kiln_release", "claim")?)?;
    let fence = tracker.resolve_fence(
        &claim_id,
        super::opt_u64(arguments, "fence"),
        "kiln_release",
    )?;
    let mut body = serde_json::json!({ "fence": fence });
    if let (Some(note), Some(object)) = (super::opt_str(arguments, "note"), body.as_object_mut()) {
        object.insert("note".into(), serde_json::json!(note));
    }
    Ok(super::json_tracked(
        "POST",
        format!("/v1/claims/{claim_id}/release"),
        Some(body),
        super::ClaimTrackEffect::Release { claim_id },
    ))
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
