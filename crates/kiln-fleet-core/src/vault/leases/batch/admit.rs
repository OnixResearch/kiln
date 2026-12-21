//! Input validation and normalization for atomic claim sets.

use alloc::string::ToString;

pub(super) fn validate_request(
    req: &super::AcquireSetRequest,
) -> crate::types::CoreResult<super::NormalizedSet> {
    if req.scopes.is_empty() || req.scopes.len() > super::super::MAX_SCOPES_PER_CLAIM {
        return Err(crate::support::refusal(
            "fleet_claim_scopes",
            "scopes",
            "claim set must contain between 1 and MAX_SCOPES_PER_CLAIM scopes",
        ));
    }
    req.holder.validate()?;
    if !crate::support::bounded_line(&req.purpose, super::super::MAX_PURPOSE_BYTES) {
        return Err(crate::support::refusal(
            "fleet_claim_purpose",
            "purpose",
            "purpose is empty, oversized or contains a control character",
        ));
    }
    if let Some(attempt) = &req.attempt {
        attempt.validate()?;
    }
    super::super::liveness::validate_liveness_identity(
        req.holder_pid,
        req.rex_block_id.as_deref(),
    )?;
    let scopes = normalize_scopes(&req.scopes)?;
    let pinned = normalize_pinned(&req.pinned)?;
    for scope in &scopes {
        super::super::checks::admit_lease_for(scope, req.lease_ms)?;
    }
    let whole_reason = validate_whole_policy(&scopes, req)?;
    Ok(super::NormalizedSet {
        scopes,
        pinned,
        whole_reason,
    })
}

fn normalize_scopes(
    raw: &[crate::scope::FleetScope],
) -> crate::types::CoreResult<alloc::vec::Vec<crate::scope::FleetScope>> {
    let first = raw.first().ok_or_else(|| {
        crate::support::refusal("fleet_claim_scopes", "scopes", "scopes must not be empty")
    })?;
    first.validate()?;
    let mut deduped = alloc::vec::Vec::with_capacity(raw.len());
    for scope in raw {
        scope.validate()?;
        if scope.target != first.target {
            return Err(crate::support::refusal(
                "fleet_claim_scopes",
                "scopes",
                "all scopes in a claim set must share one target",
            ));
        }
        if scope.is_whole() {
            return Ok(alloc::vec![scope.clone()]);
        }
        if !deduped.contains(scope) {
            deduped.push(scope.clone());
        }
    }
    Ok(deduped)
}

fn normalize_pinned(
    raw: &[alloc::string::String],
) -> crate::types::CoreResult<alloc::vec::Vec<alloc::string::String>> {
    if raw.len() > super::super::MAX_SCOPES_PER_CLAIM {
        return Err(crate::support::refusal(
            "fleet_claim_pinned_limit",
            "pinned",
            "pinned units exceed maximum scope bound",
        ));
    }
    let mut out = alloc::vec::Vec::with_capacity(raw.len());
    for entry in raw {
        let norm =
            super::super::checks::validate_relative_path(entry, "fleet_claim_pinned", "pinned")?;
        if !out.contains(&norm) {
            out.push(norm);
        }
    }
    Ok(out)
}

fn validate_whole_policy(
    scopes: &[crate::scope::FleetScope],
    req: &super::AcquireSetRequest,
) -> crate::types::CoreResult<Option<alloc::string::String>> {
    if !scopes.iter().any(crate::scope::FleetScope::is_whole_repo) {
        return Ok(None);
    }
    let reason = req
        .whole_reason
        .as_deref()
        .filter(|value| crate::support::bounded_line(value, super::super::MAX_WHOLE_REASON_BYTES))
        .ok_or_else(|| {
            crate::support::refusal(
                "fleet_claim_whole_reason",
                "whole_reason",
                "whole-repository claim requires a non-empty reason",
            )
        })?;
    if !req.known_units.is_empty() && !req.force_whole {
        return Err(crate::support::refusal(
            "fleet_claim_whole_refused",
            "scope",
            &alloc::format!(
                "whole-repository claim refused; claim narrow units ({}) or pass force_whole=true with whole_reason",
                req.known_units.join(", ")
            ),
        ));
    }
    Ok(Some(reason.to_string()))
}
