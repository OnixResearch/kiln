//! Read-only JSON parsers for control-plane tokens, approvals, remediations, and OIDC metadata.

use alloc::string::ToString;

fn parse_string_array(
    value: Option<&crate::doc::JsonValue>,
) -> alloc::vec::Vec<alloc::string::String> {
    value
        .and_then(crate::doc::JsonValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(crate::doc::JsonValue::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Parse `GET /v1/tokens` JSON into read-only [`super::ApiTokenSummary`] records.
///
/// Any `digest_blake3`, `plaintext`, or `token` fields in the payload are intentionally ignored.
#[must_use]
pub fn parse_tokens_json(raw: &str) -> alloc::vec::Vec<super::ApiTokenSummary> {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return alloc::vec::Vec::new();
    };
    let Some(rows) = value
        .get("tokens")
        .and_then(crate::doc::JsonValue::as_array)
    else {
        return alloc::vec::Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let token_id = row
                .get("token_id")
                .and_then(crate::doc::JsonValue::as_str)?
                .to_string();
            if token_id.is_empty() {
                return None;
            }
            let label = row
                .get("label")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let owner = row
                .get("owner")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let role = row
                .get("role")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("read_only")
                .to_string();
            let allowed_repos = parse_string_array(row.get("allowed_repos"));
            let created_ms = row
                .get("created_ms")
                .and_then(crate::doc::JsonValue::as_u64)
                .unwrap_or(0);
            let expires_ms = row
                .get("expires_ms")
                .and_then(crate::doc::JsonValue::as_u64)
                .unwrap_or(0);
            let revoked_at_ms = row
                .get("revoked_at_ms")
                .and_then(crate::doc::JsonValue::as_u64);
            Some(super::ApiTokenSummary {
                token_id,
                label,
                owner,
                role,
                allowed_repos,
                created_ms,
                expires_ms,
                revoked_at_ms,
            })
        })
        .collect()
}

/// Parse `GET /v1/approvals/pending` (or approval list) JSON into [`super::PrApprovalSummary`] records.
#[must_use]
pub fn parse_approvals_json(raw: &str) -> alloc::vec::Vec<super::PrApprovalSummary> {
    let Ok(value) = crate::doc::parse_json(raw) else {
        return alloc::vec::Vec::new();
    };
    let Some(rows) = value
        .get("approvals")
        .and_then(crate::doc::JsonValue::as_array)
    else {
        return alloc::vec::Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let approval_id = row
                .get("approval_id")
                .and_then(crate::doc::JsonValue::as_str)?
                .to_string();
            if approval_id.is_empty() {
                return None;
            }
            let repository = row
                .get("repository")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let pull_request_number = row
                .get("pull_request_number")
                .and_then(crate::doc::JsonValue::as_u64)
                .unwrap_or(0);
            let candidate_id = row
                .get("candidate_id")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let revision = row
                .get("revision")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let author = row
                .get("author")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let status = row
                .get("status")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("pending")
                .to_string();
            let decided_by = row
                .get("decided_by")
                .and_then(crate::doc::JsonValue::as_str)
                .map(ToString::to_string);
            let reason = row
                .get("reason")
                .and_then(crate::doc::JsonValue::as_str)
                .map(ToString::to_string);
            Some(super::PrApprovalSummary {
                approval_id,
                repository,
                pull_request_number,
                candidate_id,
                revision,
                author,
                status,
                decided_by,
                reason,
            })
        })
        .collect()
}

fn parse_remediation_outcome(
    decision: &crate::doc::JsonValue,
    outcome: &str,
    branch: &str,
) -> Option<(alloc::string::String, u32)> {
    match outcome {
        "disabled" => Some((
            alloc::string::String::from("remediation disabled by policy"),
            0,
        )),
        "branch_not_eligible" => Some((
            alloc::format!("branch '{branch}' is outside auto_remediate_branches"),
            0,
        )),
        "skip_active_duplicate" => {
            let active = decision
                .get("active_candidate_id")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("unknown");
            Some((
                alloc::format!("active remediation already running for {active}"),
                0,
            ))
        }
        "defer_cooldown" => {
            let retry_after = decision
                .get("retry_after_ms")
                .and_then(crate::doc::JsonValue::as_u64)
                .unwrap_or(0);
            Some((
                alloc::format!("cooldown active; retry after {retry_after}ms"),
                0,
            ))
        }
        "enqueue_repair_work" => {
            let summary = decision
                .get("prompt_summary")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("repair work enqueued")
                .to_string();
            let attempt = decision
                .get("attempt_number")
                .and_then(crate::doc::JsonValue::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1);
            Some((summary, attempt))
        }
        "escalate_operator" => {
            let why = decision
                .get("reason")
                .and_then(crate::doc::JsonValue::as_str)
                .unwrap_or("operator escalation required")
                .to_string();
            let exhausted = decision
                .get("attempts_exhausted")
                .and_then(crate::doc::JsonValue::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            Some((why, exhausted))
        }
        _ => None,
    }
}

/// Parse a `POST /v1/remediate/plan` tagged `RemediationDecision` payload into a [`super::RemediationSummary`].
#[must_use]
pub fn parse_remediation_decision_json(
    raw: &str,
    fallback_repository: &str,
    fallback_branch: &str,
) -> Option<super::RemediationSummary> {
    let value = crate::doc::parse_json(raw).ok()?;
    let decision = value.get("decision").unwrap_or(&value);
    let outcome = decision
        .get("outcome")
        .and_then(crate::doc::JsonValue::as_str)?;
    let fingerprint = decision
        .get("fingerprint")
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let repository = decision
        .get("repository")
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or(fallback_repository)
        .to_string();
    let branch = decision
        .get("branch")
        .and_then(crate::doc::JsonValue::as_str)
        .unwrap_or(fallback_branch)
        .to_string();
    let (reason, attempt_number) = parse_remediation_outcome(decision, outcome, &branch)?;
    Some(super::RemediationSummary {
        fingerprint,
        repository,
        branch,
        action_kind: outcome.to_string(),
        reason,
        attempt_number,
    })
}

/// Parse OIDC discovery (`/.well-known/openid-configuration`) and JWKS (`/.well-known/jwks.json`)
/// payloads into a read-only [`super::WorkloadIdentitySummary`].
///
/// Fails closed (returns `None`) if the issuer is empty or no valid JWK with a `kid` is present.
#[must_use]
pub fn parse_workload_identity_json(
    discovery_raw: &str,
    jwks_raw: &str,
    allowed_audiences: alloc::vec::Vec<alloc::string::String>,
) -> Option<super::WorkloadIdentitySummary> {
    let discovery = crate::doc::parse_json(discovery_raw).ok()?;
    let jwks = crate::doc::parse_json(jwks_raw).ok()?;
    let issuer = discovery
        .get("issuer")
        .and_then(crate::doc::JsonValue::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let keys = jwks.get("keys").and_then(crate::doc::JsonValue::as_array)?;
    if keys.is_empty() {
        return None;
    }
    let active_kid = keys
        .iter()
        .find_map(|key| key.get("kid").and_then(crate::doc::JsonValue::as_str))
        .filter(|kid| !kid.is_empty())?
        .to_string();
    Some(super::WorkloadIdentitySummary {
        issuer,
        active_kid,
        key_count: keys.len(),
        allowed_audiences,
    })
}
