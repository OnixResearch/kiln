use alloc::string::ToString;

pub(super) struct JtiInput<'a> {
    pub(super) policy: &'a super::WorkloadIdentityPolicy,
    pub(super) request: &'a super::WorkloadTokenRequest,
    pub(super) kid: &'a str,
    pub(super) now_ms: u64,
    pub(super) iat: u64,
    pub(super) exp: u64,
    pub(super) capabilities: &'a [super::UcanCapability],
}

pub(super) fn verify_revocations(
    snapshot: &revocation_view_core::RevocationSnapshot,
    now_ms: u64,
    actor: &str,
    candidate_id: &str,
) -> crate::types::CoreResult<()> {
    let requirement = revocation_view_core::CurrentnessRequirement {
        source: snapshot.source(),
        minimum_generation: snapshot.generation(),
        current_time: revocation_view_core::UnixTime::from_seconds(now_ms / super::MS_PER_SECOND),
    };
    for (field, subject) in [("actor", actor), ("candidate_id", candidate_id)] {
        let entry = crate::admission::derive_revocation_entry(subject, 0).map_err(|err| {
            crate::support::refusal("workload_identity_revocation_input", field, &err.message)
        })?;
        match revocation_view_core::lookup(snapshot, requirement, entry) {
            revocation_view_core::LookupDecision::NotRevoked => {}
            revocation_view_core::LookupDecision::Revoked => {
                return Err(crate::support::refusal(
                    "workload_identity_revoked",
                    field,
                    "workload identity actor or candidate is revoked",
                ));
            }
            revocation_view_core::LookupDecision::Unknown(reason) => {
                return Err(crate::support::refusal(
                    "workload_identity_revocation_untrusted",
                    field,
                    &alloc::format!("revocation snapshot cannot certify {field}: {reason:?}"),
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn derive_jti(input: &JtiInput<'_>) -> crate::types::CoreResult<alloc::string::String> {
    let mut bytes = alloc::vec::Vec::new();
    crate::support::push_field(&mut bytes, super::WORKLOAD_TOKEN_JTI_DOMAIN, "domain")?;
    crate::support::push_field(&mut bytes, &input.policy.issuer_url, "issuer_url")?;
    crate::support::push_field(&mut bytes, input.kid, "kid")?;
    crate::support::push_field(&mut bytes, &input.request.audience, "audience")?;
    crate::support::push_field(&mut bytes, input.request.format.as_tag(), "format")?;
    crate::support::push_field(&mut bytes, &input.request.repository, "repository")?;
    crate::support::push_field(&mut bytes, &input.request.revision, "revision")?;
    crate::support::push_field(&mut bytes, &input.request.branch, "branch")?;
    crate::support::push_field(&mut bytes, &input.request.candidate_id, "candidate_id")?;
    match input.request.attempt_id.as_deref() {
        Some(attempt_id) => {
            crate::support::push_field(&mut bytes, "1", "attempt_id_present")?;
            crate::support::push_field(&mut bytes, attempt_id, "attempt_id")?;
        }
        None => crate::support::push_field(&mut bytes, "0", "attempt_id_present")?,
    }
    match input.request.fence {
        Some(fence) => {
            crate::support::push_field(&mut bytes, "1", "fence_present")?;
            crate::support::push_field(&mut bytes, &fence.to_string(), "fence")?;
        }
        None => crate::support::push_field(&mut bytes, "0", "fence_present")?,
    }
    crate::support::push_field(
        &mut bytes,
        if input.request.is_pull_request {
            "1"
        } else {
            "0"
        },
        "is_pull_request",
    )?;
    crate::support::push_field(&mut bytes, &input.request.actor, "actor")?;
    crate::support::push_field(&mut bytes, &input.now_ms.to_string(), "now_ms")?;
    crate::support::push_field(&mut bytes, &input.iat.to_string(), "iat")?;
    crate::support::push_field(&mut bytes, &input.exp.to_string(), "exp")?;
    crate::support::push_field(&mut bytes, &input.capabilities.len().to_string(), "att_len")?;
    for cap in input.capabilities {
        crate::support::push_field(&mut bytes, &cap.with, "att.with")?;
        crate::support::push_field(&mut bytes, &cap.can, "att.can")?;
    }
    let identity = crate::support::content_identity(&bytes)?;
    Ok(identity.as_str().to_string())
}

pub(super) fn validate_request_and_ttl(
    policy: &super::WorkloadIdentityPolicy,
    request: &super::WorkloadTokenRequest,
    kid: &str,
) -> crate::types::CoreResult<u64> {
    super::codec::validate_issuer_url(&policy.issuer_url)?;
    super::codec::validate_kid(kid)?;
    if policy.allowed_audiences.len() > super::MAX_AUDIENCE_ALLOWLIST {
        return Err(crate::support::refusal(
            "workload_identity_policy",
            "allowed_audiences",
            "policy.allowed_audiences exceeds MAX_AUDIENCE_ALLOWLIST",
        ));
    }
    super::codec::validate_claim_field(
        &request.audience,
        "audience",
        super::MAX_CLAIM_FIELD_BYTES,
    )?;
    if !policy
        .allowed_audiences
        .iter()
        .any(|allowed| allowed == &request.audience)
    {
        return Err(crate::support::refusal(
            "workload_identity_audience",
            "audience",
            "requested audience is not permitted by policy.allowed_audiences",
        ));
    }
    if request.is_pull_request && !policy.allow_pr_issuance {
        return Err(crate::support::refusal(
            "workload_identity_pr_denied",
            "is_pull_request",
            "workload token issuance is denied for pull requests",
        ));
    }
    let effective_max_ttl = policy.max_ttl_secs.min(super::MAX_WORKLOAD_TOKEN_TTL_SECS);
    if effective_max_ttl < super::MIN_WORKLOAD_TOKEN_TTL_SECS {
        return Err(crate::support::refusal(
            "workload_identity_ttl",
            "max_ttl_secs",
            "policy max_ttl_secs is below MIN_WORKLOAD_TOKEN_TTL_SECS",
        ));
    }
    let ttl_secs = request
        .requested_ttl_secs
        .unwrap_or(policy.default_ttl_secs);
    if !(super::MIN_WORKLOAD_TOKEN_TTL_SECS..=effective_max_ttl).contains(&ttl_secs) {
        return Err(crate::support::refusal(
            "workload_identity_ttl",
            "requested_ttl_secs",
            "requested or default TTL is outside allowed bounds",
        ));
    }
    Ok(ttl_secs)
}
