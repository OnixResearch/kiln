use alloc::string::ToString;

/// Validate and hash a plaintext API token into a domain-tagged BLAKE3 hex digest.
///
/// # Errors
/// Refuses tokens missing the `kiln_` prefix, outside `MIN_API_TOKEN_BYTES..=MAX_API_TOKEN_BYTES`,
/// or containing whitespace, control characters, or non-ASCII bytes.
pub fn hash_api_token(plaintext: &str) -> crate::types::CoreResult<alloc::string::String> {
    if !plaintext.starts_with(super::API_TOKEN_PREFIX) {
        return Err(crate::support::refusal(
            "fleet_token_prefix",
            "token",
            "api token must start with the required prefix",
        ));
    }
    if plaintext.len() < super::MIN_API_TOKEN_BYTES
        || !crate::support::bounded_token(plaintext, super::MAX_API_TOKEN_BYTES)
    {
        return Err(crate::support::refusal(
            "fleet_token_format",
            "token",
            "api token must be bounded ASCII graphic text within length bounds",
        ));
    }
    let mut bytes = alloc::vec::Vec::new();
    crate::support::push_field(&mut bytes, super::API_TOKEN_HASH_DOMAIN, "domain")?;
    crate::support::push_field(&mut bytes, plaintext, "token")?;
    Ok(crate::support::content_identity(&bytes)?
        .as_str()
        .to_string())
}

fn validate_mint_spec(spec: &super::ApiTokenMintSpec) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_line(&spec.label, super::MAX_TOKEN_LABEL_BYTES) {
        return Err(crate::support::refusal(
            "fleet_token_label",
            "label",
            "token label must be non-empty single-line text within byte bound",
        ));
    }
    if !crate::support::bounded_line(&spec.owner, super::MAX_TOKEN_OWNER_BYTES) {
        return Err(crate::support::refusal(
            "fleet_token_owner",
            "owner",
            "token owner must be non-empty single-line text within byte bound",
        ));
    }
    if spec.allowed_repos.len() > super::MAX_TOKEN_REPOS {
        return Err(crate::support::refusal(
            "fleet_token_repos_limit",
            "allowed_repos",
            "allowed_repos exceeds maximum repository scope count",
        ));
    }
    for pattern in &spec.allowed_repos {
        if !super::check::is_valid_repo_pattern(pattern) {
            return Err(crate::support::refusal(
                "fleet_token_repo_pattern",
                "allowed_repos",
                "repository scope pattern must be `owner/repo`, `owner/*`, or `*`",
            ));
        }
    }
    Ok(())
}

fn compute_expiry_ms(ttl_secs: Option<u64>, now_ms: u64) -> crate::types::CoreResult<u64> {
    let effective = ttl_secs.unwrap_or(super::DEFAULT_TOKEN_TTL_SECS);
    if !(super::MIN_TOKEN_TTL_SECS..=super::MAX_TOKEN_TTL_SECS).contains(&effective) {
        return Err(crate::support::refusal(
            "fleet_token_ttl",
            "ttl_secs",
            "token TTL must be within configured minimum and maximum bounds",
        ));
    }
    let ttl_ms = effective
        .checked_mul(super::MILLIS_PER_SECOND)
        .ok_or_else(|| {
            crate::support::refusal(
                "fleet_token_ttl_overflow",
                "ttl_secs",
                "token TTL overflows milliseconds",
            )
        })?;
    now_ms.checked_add(ttl_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_token_expiry_overflow",
            "now_ms",
            "token expiry overflows u64",
        )
    })
}

/// Validate `spec` and `plaintext_token` and mint a new [`super::ApiTokenRecord`].
///
/// # Errors
/// Refuses invalid token format, invalid label/owner/repository patterns, excess
/// repository scopes, out-of-range TTL, or timestamp overflow.
pub fn mint_api_token_record(
    spec: &super::ApiTokenMintSpec,
    plaintext_token: &str,
    now_ms: u64,
) -> crate::types::CoreResult<super::ApiTokenRecord> {
    validate_mint_spec(spec)?;
    let expires_ms = compute_expiry_ms(spec.ttl_secs, now_ms)?;
    let digest_blake3 = hash_api_token(plaintext_token)?;

    let mut id_bytes = alloc::vec::Vec::new();
    crate::support::push_field(&mut id_bytes, super::API_TOKEN_ID_DOMAIN, "domain")?;
    crate::support::push_field(&mut id_bytes, &digest_blake3, "digest_blake3")?;
    crate::support::push_field(&mut id_bytes, &spec.owner, "owner")?;
    crate::support::push_field(&mut id_bytes, &spec.label, "label")?;
    crate::support::push_field(&mut id_bytes, spec.role.as_tag(), "role")?;
    crate::support::push_field(&mut id_bytes, &now_ms.to_string(), "created_ms")?;
    crate::support::push_field(&mut id_bytes, &expires_ms.to_string(), "expires_ms")?;
    let token_id = crate::support::content_identity(&id_bytes)?
        .as_str()
        .to_string();

    Ok(super::ApiTokenRecord {
        token_id,
        label: spec.label.clone(),
        owner: spec.owner.clone(),
        role: spec.role,
        allowed_repos: spec.allowed_repos.clone(),
        digest_blake3,
        created_ms: now_ms,
        expires_ms,
        revoked_at_ms: None,
    })
}
