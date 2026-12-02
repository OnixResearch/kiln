#[derive(serde::Serialize)]
struct JwtProtectedHeader<'a> {
    alg: &'static str,
    typ: &'static str,
    kid: &'a str,
}

fn validate_candidate_fields(
    request: &super::WorkloadTokenRequest,
) -> crate::types::CoreResult<(
    Option<alloc::string::String>,
    alloc::vec::Vec<super::UcanCapability>,
)> {
    super::codec::validate_claim_field(
        &request.repository,
        "repository",
        super::MAX_CLAIM_FIELD_BYTES,
    )?;
    super::codec::validate_claim_field(
        &request.revision,
        "revision",
        super::MAX_CLAIM_FIELD_BYTES,
    )?;
    super::codec::validate_claim_field(&request.branch, "branch", super::MAX_CLAIM_FIELD_BYTES)?;
    super::codec::validate_claim_field(
        &request.candidate_id,
        "candidate_id",
        super::MAX_IDENTITY_FIELD_BYTES,
    )?;
    super::codec::validate_claim_field(&request.actor, "actor", super::MAX_IDENTITY_FIELD_BYTES)?;
    if let Some(attempt_id) = request.attempt_id.as_deref() {
        super::codec::validate_claim_field(attempt_id, "attempt_id", super::MAX_CLAIM_FIELD_BYTES)?;
    }
    match request.format {
        super::WorkloadTokenFormat::OidcJwt => Ok((None, alloc::vec::Vec::new())),
        super::WorkloadTokenFormat::Ucan => {
            if request.requested_capabilities.is_empty()
                || request.requested_capabilities.len() > super::MAX_UCAN_CAPABILITIES
            {
                return Err(crate::support::refusal(
                    "workload_identity_ucan_capabilities",
                    "requested_capabilities",
                    "UCAN tokens require between 1 and MAX_UCAN_CAPABILITIES capabilities",
                ));
            }
            for cap in &request.requested_capabilities {
                super::codec::validate_claim_field(
                    &cap.with,
                    "requested_capabilities.with",
                    super::MAX_CLAIM_FIELD_BYTES,
                )?;
                super::codec::validate_claim_field(
                    &cap.can,
                    "requested_capabilities.can",
                    super::MAX_CLAIM_FIELD_BYTES,
                )?;
            }
            Ok((
                Some(alloc::string::String::from(super::UCAN_SPEC_VERSION)),
                request.requested_capabilities.clone(),
            ))
        }
    }
}

fn compute_token_times(now_ms: u64, ttl_secs: u64) -> crate::types::CoreResult<(u64, u64, u64)> {
    let iat = now_ms / super::MS_PER_SECOND;
    let exp = iat.checked_add(ttl_secs).ok_or_else(|| {
        crate::support::refusal(
            "workload_identity_time_overflow",
            "now_ms",
            "token expiration seconds overflow",
        )
    })?;
    let ttl_ms = ttl_secs.checked_mul(super::MS_PER_SECOND).ok_or_else(|| {
        crate::support::refusal(
            "workload_identity_time_overflow",
            "requested_ttl_secs",
            "token TTL milliseconds overflow",
        )
    })?;
    let expires_ms = now_ms.checked_add(ttl_ms).ok_or_else(|| {
        crate::support::refusal(
            "workload_identity_time_overflow",
            "now_ms",
            "token expiration milliseconds overflow",
        )
    })?;
    Ok((iat, exp, expires_ms))
}

fn encode_prepared_token(
    jti: alloc::string::String,
    claims: super::WorkloadTokenClaims,
    format: super::WorkloadTokenFormat,
    kid: &str,
    expires_ms: u64,
) -> crate::types::CoreResult<super::PreparedWorkloadToken> {
    let header = JwtProtectedHeader {
        alg: "EdDSA",
        typ: format.jwt_typ(),
        kid,
    };
    let header_json = serde_json::to_vec(&header).map_err(|_| {
        crate::support::refusal(
            "workload_identity_encoding",
            "header",
            "failed to encode JWT protected header",
        )
    })?;
    let claims_json = serde_json::to_vec(&claims).map_err(|_| {
        crate::support::refusal(
            "workload_identity_encoding",
            "claims",
            "failed to encode workload token claims",
        )
    })?;

    let protected_header_b64 = super::codec::base64url_encode(&header_json);
    let payload_b64 = super::codec::base64url_encode(&claims_json);
    let signing_input = alloc::format!("{protected_header_b64}.{payload_b64}");

    Ok(super::PreparedWorkloadToken {
        jti,
        claims,
        protected_header_b64,
        payload_b64,
        signing_input,
        expires_ms,
    })
}

/// Validate policy, candidate bindings, TTL bounds, capabilities, and optional revocation view,
/// then construct deterministic JWT/UCAN signing input for Ed25519 signing in the shell.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] refusal without side effects on any policy or input failure.
pub fn prepare_workload_token(
    policy: &super::WorkloadIdentityPolicy,
    request: &super::WorkloadTokenRequest,
    now_ms: u64,
    kid: &str,
    revocation_snapshot: Option<&revocation_view_core::RevocationSnapshot>,
) -> crate::types::CoreResult<super::PreparedWorkloadToken> {
    let ttl_secs = super::check::validate_request_and_ttl(policy, request, kid)?;
    let (ucan_version, att) = validate_candidate_fields(request)?;
    if let Some(snapshot) = revocation_snapshot {
        super::check::verify_revocations(snapshot, now_ms, &request.actor, &request.candidate_id)?;
    }

    let (iat, exp, expires_ms) = compute_token_times(now_ms, ttl_secs)?;
    let jti = super::check::derive_jti(&super::check::JtiInput {
        policy,
        request,
        kid,
        now_ms,
        iat,
        exp,
        capabilities: &att,
    })?;
    let sub = alloc::format!(
        "repo:{}:branch:{}:candidate:{}:actor:{}",
        request.repository,
        request.branch,
        request.candidate_id,
        request.actor
    );

    let claims = super::WorkloadTokenClaims {
        iss: policy.issuer_url.clone(),
        sub,
        aud: request.audience.clone(),
        iat,
        nbf: iat,
        exp,
        jti: jti.clone(),
        repository: request.repository.clone(),
        revision: request.revision.clone(),
        branch: request.branch.clone(),
        candidate_id: request.candidate_id.clone(),
        attempt_id: request.attempt_id.clone(),
        fence: request.fence,
        actor: request.actor.clone(),
        is_pull_request: request.is_pull_request,
        ucan_version,
        att,
    };

    encode_prepared_token(jti, claims, request.format, kid, expires_ms)
}
