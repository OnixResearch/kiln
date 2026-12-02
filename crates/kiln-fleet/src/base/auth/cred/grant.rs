use rcan::Capability as _;

pub use super::wire::{RcanCapability, RcanDelegationMintRequest, VerifiedRcanDelegation};

struct ChainState {
    root_pub: Option<[u8; 32]>,
    expected_issuer_pub: Option<[u8; 32]>,
    prev_cap: Option<RcanCapability>,
    prev_exp: Option<u64>,
    leaf_audience_pub: [u8; 32],
}

fn check_chain_link(
    state: &mut ChainState,
    idx: usize,
    token_bytes: &[u8],
    now_secs: u64,
) -> Result<(), String> {
    if token_bytes.len() > super::MAX_RCAN_TOKEN_BYTES {
        return Err(format!(
            "rcan_delegation_oversized: token at depth {idx} exceeds {} bytes",
            super::MAX_RCAN_TOKEN_BYTES
        ));
    }
    let token = rcan::Rcan::<RcanCapability>::decode(token_bytes).map_err(|err| {
        format!("rcan_delegation_signature: token at depth {idx} failed verification: {err}")
    })?;
    token.capability().validate()?;
    let expires_at = match token.expires() {
        rcan::Expires::At(ts) => *ts,
        rcan::Expires::Never => {
            return Err(format!(
                "rcan_delegation_unbounded_expiry: token at depth {idx} must carry finite expiration"
            ));
        }
    };
    if expires_at < now_secs {
        return Err(format!(
            "rcan_delegation_expired: token at depth {idx} expired at {expires_at} (< {now_secs})"
        ));
    }
    let issuer_bytes = *token.issuer().as_bytes();
    let audience_bytes = *token.audience().as_bytes();
    if idx == 0 {
        if !matches!(token.capability_origin(), rcan::CapabilityOrigin::Issuer) {
            return Err(
                "rcan_delegation_origin: root token must have CapabilityOrigin::Issuer".into(),
            );
        }
        state.root_pub = Some(issuer_bytes);
    } else {
        check_delegated_link(state, idx, &token, issuer_bytes, expires_at)?;
    }
    state.expected_issuer_pub = Some(audience_bytes);
    state.leaf_audience_pub = audience_bytes;
    state.prev_cap = Some(token.capability().clone());
    state.prev_exp = Some(expires_at);
    Ok(())
}

fn check_delegated_link(
    state: &ChainState,
    idx: usize,
    token: &rcan::Rcan<RcanCapability>,
    issuer_bytes: [u8; 32],
    expires_at: u64,
) -> Result<(), String> {
    let expected_root = state
        .root_pub
        .ok_or_else(|| "rcan_delegation_origin: missing root issuer public key".to_owned())?;
    match token.capability_origin() {
        rcan::CapabilityOrigin::Delegation(origin) if *origin.as_bytes() == expected_root => {}
        _ => {
            return Err(format!(
                "rcan_delegation_origin: token at depth {idx} has mismatched capability origin"
            ));
        }
    }
    if state.expected_issuer_pub != Some(issuer_bytes) {
        return Err(format!(
            "rcan_delegation_linkage: token at depth {idx} issuer does not match parent audience"
        ));
    }
    if let Some(parent_cap) = &state.prev_cap
        && !parent_cap.permits(token.capability())
    {
        return Err(format!(
            "rcan_delegation_scope_escalation: token at depth {idx} exceeds parent capability"
        ));
    }
    if let Some(parent_exp) = state.prev_exp
        && expires_at > parent_exp
    {
        return Err(format!(
            "rcan_delegation_expiry_escalation: token at depth {idx} expiry {expires_at} exceeds parent {parent_exp}"
        ));
    }
    Ok(())
}

fn decode_and_check_chain(
    chain: &[Vec<u8>],
    now_secs: u64,
) -> Result<([u8; 32], [u8; 32], RcanCapability, u64), String> {
    if chain.is_empty() {
        return Err("rcan_delegation_empty: delegation chain must not be empty".into());
    }
    if chain.len() > super::MAX_RCAN_DELEGATION_DEPTH {
        return Err(format!(
            "rcan_delegation_depth_exceeded: chain depth {} exceeds MAX_RCAN_DELEGATION_DEPTH ({})",
            chain.len(),
            super::MAX_RCAN_DELEGATION_DEPTH
        ));
    }
    let mut state = ChainState {
        root_pub: None,
        expected_issuer_pub: None,
        prev_cap: None,
        prev_exp: None,
        leaf_audience_pub: [0u8; 32],
    };
    for (idx, token_bytes) in chain.iter().enumerate() {
        check_chain_link(&mut state, idx, token_bytes, now_secs)?;
    }
    let root = state
        .root_pub
        .ok_or_else(|| "rcan_delegation_empty: missing root".to_owned())?;
    let leaf_cap = state
        .prev_cap
        .ok_or_else(|| "rcan_delegation_empty: missing leaf cap".to_owned())?;
    let leaf_exp = state
        .prev_exp
        .ok_or_else(|| "rcan_delegation_empty: missing leaf exp".to_owned())?;
    Ok((root, state.leaf_audience_pub, leaf_cap, leaf_exp))
}

/// Mint a root or strictly attenuated child `rcan 0.4.1` capability delegation.
///
/// # Errors
/// Returns a diagnostic string on invalid capability, key, TTL, depth, or escalation.
pub fn mint_rcan_delegation(
    request: &RcanDelegationMintRequest<'_>,
) -> Result<Vec<Vec<u8>>, String> {
    request.capability.validate()?;
    if request.ttl_secs == 0 || request.ttl_secs > super::MAX_RCAN_DELEGATION_TTL_SECS {
        return Err(format!(
            "rcan_delegation_ttl: ttl_secs {} must lie within 1..={}",
            request.ttl_secs,
            super::MAX_RCAN_DELEGATION_TTL_SECS
        ));
    }
    if request.parent_chain.len() >= super::MAX_RCAN_DELEGATION_DEPTH {
        return Err(format!(
            "rcan_delegation_depth_exceeded: delegating beyond parent depth {} exceeds MAX_RCAN_DELEGATION_DEPTH ({})",
            request.parent_chain.len(),
            super::MAX_RCAN_DELEGATION_DEPTH
        ));
    }
    let _aud_key =
        ed25519_dalek::VerifyingKey::from_bytes(request.audience_public_key).map_err(|err| {
            format!("rcan_delegation_key: invalid audience Ed25519 public key: {err}")
        })?;
    let expires_at_secs = request
        .now_secs
        .checked_add(request.ttl_secs)
        .ok_or_else(|| "rcan_delegation_ttl: expiry timestamp overflow".to_owned())?;
    let issuer_verifying_bytes = ed25519_dalek::SigningKey::from_bytes(request.issuer_seed)
        .verifying_key()
        .to_bytes();
    let origin_root_pub = resolve_parent_origin(request, issuer_verifying_bytes, expires_at_secs)?;
    let payload_bytes = super::wire::encode_payload(
        &issuer_verifying_bytes,
        request.audience_public_key,
        origin_root_pub.as_ref(),
        request.capability,
        expires_at_secs,
    )?;
    let (signed_issuer_pub, signature_bytes) =
        super::wire::sign_payload(request.issuer_seed, &payload_bytes);
    if signed_issuer_pub != issuer_verifying_bytes {
        return Err("rcan_delegation_key: derived issuer public key mismatch".into());
    }
    let mut wire = Vec::with_capacity(
        1_usize
            .saturating_add(payload_bytes.len())
            .saturating_add(signature_bytes.len()),
    );
    wire.push(rcan::VERSION);
    wire.extend_from_slice(&payload_bytes);
    wire.extend_from_slice(&signature_bytes);
    let decoded = rcan::Rcan::<RcanCapability>::decode(&wire)
        .map_err(|err| format!("rcan_delegation_encode: rcan self-verification failed: {err}"))?;
    let mut next_chain = Vec::with_capacity(request.parent_chain.len().saturating_add(1));
    next_chain.extend(request.parent_chain.iter().cloned());
    next_chain.push(decoded.encode());
    Ok(next_chain)
}

fn resolve_parent_origin(
    request: &RcanDelegationMintRequest<'_>,
    issuer_verifying_bytes: [u8; 32],
    expires_at_secs: u64,
) -> Result<Option<[u8; 32]>, String> {
    if request.parent_chain.is_empty() {
        return Ok(None);
    }
    let (root_pub, parent_aud, parent_cap, parent_exp) =
        decode_and_check_chain(request.parent_chain, request.now_secs)?;
    if issuer_verifying_bytes != parent_aud {
        return Err(
            "rcan_delegation_issuer_mismatch: delegating signer does not match parent audience"
                .into(),
        );
    }
    if !parent_cap.permits(request.capability) {
        return Err(
            "rcan_delegation_scope_escalation: child capability exceeds parent capability".into(),
        );
    }
    if expires_at_secs > parent_exp {
        return Err(format!(
            "rcan_delegation_expiry_escalation: child expiry {expires_at_secs} exceeds parent {parent_exp}"
        ));
    }
    Ok(Some(root_pub))
}

/// Verify an `rcan 0.4.1` delegation proof chain.
///
/// # Errors
/// Fails closed on invalid/expired/tampered chain or scope/audience mismatch.
pub fn verify_rcan_delegation(
    chain: &[Vec<u8>],
    root_public_key: &[u8; 32],
    invoker_public_key: &[u8; 32],
    required_capability: &RcanCapability,
    now_secs: u64,
) -> Result<VerifiedRcanDelegation, String> {
    required_capability.validate()?;
    let (observed_root, leaf_audience, leaf_cap, leaf_exp) =
        decode_and_check_chain(chain, now_secs)?;
    if &observed_root != root_public_key {
        return Err("rcan_delegation_root_mismatch: chain root issuer mismatch".into());
    }
    if &leaf_audience != invoker_public_key {
        return Err(
            "rcan_delegation_invoker_mismatch: chain leaf audience does not match invoker".into(),
        );
    }
    if leaf_cap.audience != required_capability.audience {
        return Err(format!(
            "rcan_delegation_audience_mismatch: delegated audience '{}' does not match required '{}'",
            leaf_cap.audience, required_capability.audience
        ));
    }
    if !leaf_cap.permits(required_capability) {
        return Err(
            "rcan_delegation_scope_denied: delegated capability does not permit required scope/actions"
                .into(),
        );
    }
    Ok(VerifiedRcanDelegation {
        root_public_key: observed_root,
        invoker_public_key: leaf_audience,
        capability: leaf_cap,
        expires_at_secs: leaf_exp,
        depth: chain.len(),
    })
}
