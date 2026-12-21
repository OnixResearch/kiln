//! Zero-loss coding-agent session handoff bundle transported atomically
//! alongside a live Cloud Hypervisor guest checkpoint.
//!
//! Preserves:
//! - Bounded PTY scrollback ring bytes + BLAKE3 digest
//! - `jj` `@` working-copy operation ID and Aspen CAS tree digest
//! - Active Kiln claim lease IDs, scopes, expiries, and fencing tokens
//! - Optional host-agnostic [`super::GuestOverlayEndpoint`]

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const CODING_AGENT_HANDOFF_SCHEMA: &str = "kiln.coding-agent-session-handoff.v1";
pub const MAX_PTY_SCROLLBACK_BYTES: usize = 256 * 1_024;
pub const MAX_HANDOFF_CLAIMS: usize = 16;
pub const MAX_JJ_OP_ID_BYTES: usize = 128;
pub const MAX_CLAIM_SCOPE_BYTES: usize = 256;

const HANDOFF_BUNDLE_DOMAIN: &str = "kiln.coding-agent-session-handoff.v1";
const PTY_SCROLLBACK_DOMAIN: &str = "kiln.coding-agent-pty-scrollback.v1";

/// One active Kiln claim lease preserved across a live guest move.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimLeaseToken {
    pub claim_id: crate::types::ContentId,
    pub scope: String,
    pub fence_token: u64,
    pub lease_expires_ms: u64,
}

impl ClaimLeaseToken {
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        self.claim_id.validate()?;
        if self.fence_token == 0 || self.lease_expires_ms == 0 {
            return Err(crate::support::refusal(
                "coding_agent_handoff_claim",
                "handoff.active_claims",
                "claim lease token requires non-zero fence_token and lease_expires_ms",
            ));
        }
        if !crate::support::bounded_line(&self.scope, MAX_CLAIM_SCOPE_BYTES) {
            return Err(crate::support::refusal(
                "coding_agent_handoff_claim_scope",
                "handoff.active_claims.scope",
                "claim lease scope must be a bounded non-empty line",
            ));
        }
        Ok(())
    }
}

/// Inputs used to seal a [`CodingAgentSessionHandoff`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodingAgentHandoffInput {
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub source_host: String,
    pub destination_host: String,
    pub epoch: u64,
    pub placement_fence: u64,
    pub pty_scrollback_bytes: Vec<u8>,
    pub jj_op_id: String,
    pub aspen_cas_tree_digest: crate::types::ContentId,
    pub active_claims: Vec<ClaimLeaseToken>,
    pub overlay_endpoint: Option<super::GuestOverlayEndpoint>,
}

/// Cryptographically sealed coding-agent session handoff payload transported
/// alongside the Cloud Hypervisor checkpoint and verified before resume.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentSessionHandoff {
    pub schema: String,
    pub attempt: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub source_host: String,
    pub destination_host: String,
    pub epoch: u64,
    pub placement_fence: u64,
    pub pty_scrollback_digest: crate::types::ContentId,
    pub pty_scrollback_bytes: Vec<u8>,
    pub jj_op_id: String,
    pub aspen_cas_tree_digest: crate::types::ContentId,
    pub active_claims: Vec<ClaimLeaseToken>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub overlay_endpoint: Option<super::GuestOverlayEndpoint>,
    pub bundle_digest: crate::types::ContentId,
}

fn hash_pty_scrollback(bytes: &[u8]) -> crate::types::CoreResult<crate::types::ContentId> {
    if bytes.len() > MAX_PTY_SCROLLBACK_BYTES {
        return Err(crate::support::refusal(
            "coding_agent_handoff_pty_bound",
            "handoff.pty_scrollback_bytes",
            "PTY scrollback ring exceeds maximum bounded size",
        ));
    }
    let mut payload = Vec::with_capacity(bytes.len().saturating_add(64));
    crate::support::push_field(&mut payload, PTY_SCROLLBACK_DOMAIN, "handoff.pty")?;
    let len_u64 = u64::try_from(bytes.len()).map_err(|_| {
        crate::support::refusal(
            "coding_agent_handoff_pty_bound",
            "handoff.pty_scrollback_bytes",
            "PTY scrollback length overflow",
        )
    })?;
    payload.extend_from_slice(&len_u64.to_be_bytes());
    payload.extend_from_slice(bytes);
    crate::support::content_identity(&payload)
}

fn validate_jj_op_id(jj_op_id: &str) -> crate::types::CoreResult<()> {
    if jj_op_id.is_empty()
        || jj_op_id.len() > MAX_JJ_OP_ID_BYTES
        || !jj_op_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(crate::support::refusal(
            "coding_agent_handoff_jj_op",
            "handoff.jj_op_id",
            "jj working-copy operation id must be bounded non-empty hex",
        ));
    }
    Ok(())
}

fn canonicalize_claims(
    claims: &[ClaimLeaseToken],
) -> crate::types::CoreResult<Vec<ClaimLeaseToken>> {
    if claims.len() > MAX_HANDOFF_CLAIMS {
        return Err(crate::support::refusal(
            "coding_agent_handoff_claims_bound",
            "handoff.active_claims",
            "active Kiln claim lease count exceeds bound",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut sorted = Vec::with_capacity(claims.len());
    for claim in claims {
        claim.validate()?;
        if !seen.insert(claim.claim_id.as_str()) {
            return Err(crate::support::refusal(
                "coding_agent_handoff_duplicate_claim",
                "handoff.active_claims",
                "duplicate Kiln claim lease id in handoff bundle",
            ));
        }
        sorted.push(claim.clone());
    }
    sorted.sort();
    Ok(sorted)
}

fn compute_bundle_digest(
    handoff: &CodingAgentSessionHandoff,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = Vec::new();
    for field in [
        HANDOFF_BUNDLE_DOMAIN,
        handoff.schema.as_str(),
        handoff.attempt.as_str(),
        handoff.session.as_str(),
        handoff.source_host.as_str(),
        handoff.destination_host.as_str(),
        handoff.pty_scrollback_digest.as_str(),
        handoff.jj_op_id.as_str(),
        handoff.aspen_cas_tree_digest.as_str(),
    ] {
        crate::support::push_field(&mut bytes, field, "handoff.bundle")?;
    }
    bytes.extend_from_slice(&handoff.epoch.to_be_bytes());
    bytes.extend_from_slice(&handoff.placement_fence.to_be_bytes());
    let claim_count = u64::try_from(handoff.active_claims.len()).map_err(|_| {
        crate::support::refusal(
            "coding_agent_handoff_claims_bound",
            "handoff.active_claims",
            "claim count overflow",
        )
    })?;
    bytes.extend_from_slice(&claim_count.to_be_bytes());
    for claim in &handoff.active_claims {
        crate::support::push_field(&mut bytes, claim.claim_id.as_str(), "handoff.claim")?;
        crate::support::push_field(&mut bytes, claim.scope.as_str(), "handoff.claim")?;
        bytes.extend_from_slice(&claim.fence_token.to_be_bytes());
        bytes.extend_from_slice(&claim.lease_expires_ms.to_be_bytes());
    }
    match &handoff.overlay_endpoint {
        Some(overlay) => {
            bytes.push(1);
            crate::support::push_field(
                &mut bytes,
                overlay.binding_digest.as_str(),
                "handoff.overlay",
            )?;
        }
        None => bytes.push(0),
    }
    crate::support::content_identity(&bytes)
}

fn validate_hosts_and_fence(
    source_host: &str,
    destination_host: &str,
    epoch: u64,
    placement_fence: u64,
) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_token(source_host, super::MAX_GUEST_MOVE_HOST_BYTES)
        || !crate::support::bounded_token(destination_host, super::MAX_GUEST_MOVE_HOST_BYTES)
        || source_host == destination_host
    {
        return Err(crate::support::refusal(
            "coding_agent_handoff_host",
            "handoff.host",
            "source_host and destination_host must be distinct bounded tokens",
        ));
    }
    if epoch == 0 || placement_fence == 0 {
        return Err(crate::support::refusal(
            "coding_agent_handoff_fence",
            "handoff.fence",
            "coding-agent handoff requires non-zero epoch and placement_fence",
        ));
    }
    Ok(())
}

fn validate_optional_overlay(
    overlay: Option<&super::GuestOverlayEndpoint>,
    destination_host: &str,
    epoch: u64,
    placement_fence: u64,
) -> crate::types::CoreResult<()> {
    if let Some(ep) = overlay {
        ep.validate()?;
        if ep.route_attachment.host != destination_host
            || ep.route_attachment.epoch != epoch
            || ep.route_attachment.placement_fence != placement_fence
        {
            return Err(crate::support::refusal(
                "coding_agent_handoff_overlay_mismatch",
                "handoff.overlay_endpoint",
                "overlay endpoint attachment does not match handoff destination host, epoch, or fence",
            ));
        }
    }
    Ok(())
}

impl CodingAgentSessionHandoff {
    /// Seal a coding-agent session handoff bundle for atomic migration transport.
    pub fn seal(input: CodingAgentHandoffInput) -> crate::types::CoreResult<Self> {
        input.attempt.validate()?;
        input.session.validate()?;
        input.aspen_cas_tree_digest.validate()?;
        validate_hosts_and_fence(
            &input.source_host,
            &input.destination_host,
            input.epoch,
            input.placement_fence,
        )?;
        validate_jj_op_id(&input.jj_op_id)?;
        let pty_scrollback_digest = hash_pty_scrollback(&input.pty_scrollback_bytes)?;
        let active_claims = canonicalize_claims(&input.active_claims)?;
        validate_optional_overlay(
            input.overlay_endpoint.as_ref(),
            &input.destination_host,
            input.epoch,
            input.placement_fence,
        )?;
        let placeholder_digest = input.aspen_cas_tree_digest.clone();
        let mut bundle = Self {
            schema: CODING_AGENT_HANDOFF_SCHEMA.to_string(),
            attempt: input.attempt,
            session: input.session,
            source_host: input.source_host,
            destination_host: input.destination_host,
            epoch: input.epoch,
            placement_fence: input.placement_fence,
            pty_scrollback_digest,
            pty_scrollback_bytes: input.pty_scrollback_bytes,
            jj_op_id: input.jj_op_id,
            aspen_cas_tree_digest: input.aspen_cas_tree_digest,
            active_claims,
            overlay_endpoint: input.overlay_endpoint,
            bundle_digest: placeholder_digest,
        };
        bundle.bundle_digest = compute_bundle_digest(&bundle)?;
        Ok(bundle)
    }

    /// Verify every cryptographic digest, PTY scrollback hash, `jj` `@` op ID,
    /// Aspen CAS tree digest, Kiln claim lease tokens, optional overlay binding,
    /// and monotonic `(epoch, placement_fence)` match before resuming destination.
    pub fn verify(
        &self,
        expected_attempt: &crate::types::ContentId,
        expected_session: &crate::types::ContentId,
        expected_epoch: u64,
        expected_fence: u64,
    ) -> crate::types::CoreResult<()> {
        if self.schema != CODING_AGENT_HANDOFF_SCHEMA {
            return Err(crate::support::refusal(
                "coding_agent_handoff_schema",
                "handoff.schema",
                "coding-agent handoff schema mismatch",
            ));
        }
        self.attempt.validate()?;
        self.session.validate()?;
        self.pty_scrollback_digest.validate()?;
        self.aspen_cas_tree_digest.validate()?;
        self.bundle_digest.validate()?;
        validate_hosts_and_fence(
            &self.source_host,
            &self.destination_host,
            self.epoch,
            self.placement_fence,
        )?;
        validate_jj_op_id(&self.jj_op_id)?;

        if &self.attempt != expected_attempt || &self.session != expected_session {
            return Err(crate::support::refusal(
                "coding_agent_handoff_identity",
                "handoff.identity",
                "coding-agent handoff attempt or session does not match migration target",
            ));
        }
        if self.epoch != expected_epoch || self.placement_fence != expected_fence {
            return Err(crate::support::refusal(
                "coding_agent_handoff_stale_fence",
                "handoff.fence",
                "coding-agent handoff epoch or placement_fence does not match granted placement",
            ));
        }
        let observed_pty_digest = hash_pty_scrollback(&self.pty_scrollback_bytes)?;
        if observed_pty_digest != self.pty_scrollback_digest {
            return Err(crate::support::refusal(
                "coding_agent_handoff_pty_tampered",
                "handoff.pty_scrollback_digest",
                "PTY scrollback bytes do not match sealed BLAKE3 digest",
            ));
        }
        let canonical_claims = canonicalize_claims(&self.active_claims)?;
        if canonical_claims != self.active_claims {
            return Err(crate::support::refusal(
                "coding_agent_handoff_claims_order",
                "handoff.active_claims",
                "coding-agent handoff claim lease list is not in canonical sorted order",
            ));
        }
        validate_optional_overlay(
            self.overlay_endpoint.as_ref(),
            &self.destination_host,
            self.epoch,
            self.placement_fence,
        )?;
        let expected_bundle = compute_bundle_digest(self)?;
        if expected_bundle != self.bundle_digest {
            return Err(crate::support::refusal(
                "coding_agent_handoff_tampered",
                "handoff.bundle_digest",
                "coding-agent session handoff bundle digest mismatch",
            ));
        }
        Ok(())
    }

    /// Convenience check binding this handoff bundle to an exact [`super::GuestMovePlan`].
    pub fn verify_against_plan(&self, plan: &super::GuestMovePlan) -> crate::types::CoreResult<()> {
        if self.source_host != plan.source_host || self.destination_host != plan.request.destination
        {
            return Err(crate::support::refusal(
                "coding_agent_handoff_host_mismatch",
                "handoff.host",
                "coding-agent handoff hosts do not match guest move plan",
            ));
        }
        self.verify(
            &plan.request.attempt,
            &plan.request.session,
            plan.target_placement_version,
            plan.request.fence,
        )
    }
}
