//! Kiln Basalt adapter boundary for deterministic policy-rebase audits emitting
//! and verifying `aspen.policy-audit-diff.v1` receipts.
//!
//! All evaluation is pure, clock-free, and network-free: every recorded turn
//! carries its UCAN attenuation chain and canonical state hash, and is evaluated
//! under `policy_v1` and rebased onto `policy_v2` via Basalt's `enforce` entry
//! point with explicit revocation sets. Wire format and BLAKE3 framing match
//! `basalt::policy_rebase` byte-for-byte.

use std::collections::BTreeSet;
use std::fmt;

use basalt::policy_projection::validate_projection;
use basalt::{CapabilityGrant, EnforcementRequest, Policy, enforce};
use serde::{Deserialize, Serialize};

/// Wire schema version for Aspen policy-rebase audit diff receipts.
pub const ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1: &str = "aspen.policy-audit-diff.v1";

/// Domain-separation tag for canonical `PolicyAuditDiffReceiptV1` BLAKE3 digests.
pub const POLICY_AUDIT_DIFF_DOMAIN_V1: &str = "aspen.policy-audit-diff.v1";

/// Domain-separation tag for deterministic `PolicyRebaseSnapshot` tree hashes.
pub const POLICY_TREE_HASH_DOMAIN_V1: &str = "basalt.policy-tree.v1";

/// Domain-separation tag for canonical effect-log turn stream hashes.
pub const EFFECT_LOG_HASH_DOMAIN_V1: &str = "aspen.effect-log-stream.v1";

/// Domain-separation tag for deterministic rebased state-hash divergence.
pub const REBASED_STATE_HASH_DOMAIN_V1: &str = "aspen.policy-rebase-state.v1";

/// Domain-separation tag for empty effect-log baseline state hashes.
pub const EMPTY_STATE_HASH_DOMAIN_V1: &str = "aspen.empty-world-state.v1";

/// Expected lowercase hexadecimal length of a BLAKE3-256 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Maximum recorded turns admitted in a single policy-rebase audit run.
pub const MAX_AUDIT_TURNS: usize = 16_384;

/// Maximum UCAN attenuation chain depth admitted on a recorded turn.
pub const MAX_UCAN_CHAIN_DEPTH: usize = 32;

/// Maximum byte length of bounded text fields on policy-rebase records.
pub const MAX_POLICY_REBASE_FIELD_BYTES: usize = 512;

/// Binary authorization outcome produced for a single recorded turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthzOutcome {
    /// Turn is authorized by both the UCAN attenuation chain and the Basalt policy.
    Allow,
    /// Turn is denied fail-closed.
    Deny,
}

impl AuthzOutcome {
    /// Return the stable snake-case wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }

    /// Return `true` when the outcome is [`Self::Allow`].
    #[must_use]
    pub const fn is_allow(self) -> bool {
        matches!(self, Self::Allow)
    }

    /// Return `true` when the outcome is [`Self::Deny`].
    #[must_use]
    pub const fn is_deny(self) -> bool {
        matches!(self, Self::Deny)
    }
}

/// Fail-closed denial classification attached to denied turns during policy rebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenialCategory {
    /// Turn carried no UCAN attenuation chain (ambient authority attempt).
    AmbientAuthorityMissingUcan,
    /// One or more tokens in the UCAN attenuation chain are revoked under this policy snapshot.
    RevokedUcan,
    /// Target contract id is absent from the policy snapshot.
    UnknownContract,
    /// Requested capability action is unrecognized by the target contract.
    UnrecognizedCapability,
    /// Requested resource falls outside the contract's permitted resource prefixes.
    ResourceOutOfScope,
    /// UCAN attenuation chain broke delegation linkage or attempted privilege escalation.
    AttenuationViolation,
    /// Basalt core enforcement denied the request.
    PolicyDenied,
}

impl DenialCategory {
    /// Return the stable snake-case wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AmbientAuthorityMissingUcan => "ambient_authority_missing_ucan",
            Self::RevokedUcan => "revoked_ucan",
            Self::UnknownContract => "unknown_contract",
            Self::UnrecognizedCapability => "unrecognized_capability",
            Self::ResourceOutOfScope => "resource_out_of_scope",
            Self::AttenuationViolation => "attenuation_violation",
            Self::PolicyDenied => "policy_denied",
        }
    }
}

/// One redacted UCAN link in an effect turn's attenuation chain (root to leaf).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UcanAttenuationLink {
    /// Stable content identifier of this UCAN token.
    pub token_cid: String,
    /// Issuer DID of this delegation link.
    pub issuer_did: String,
    /// Audience DID receiving this delegation link.
    pub audience_did: String,
    /// Resource scope granted by this link.
    pub resource: String,
    /// Capability ability granted by this link.
    pub ability: String,
}

impl UcanAttenuationLink {
    /// Construct a new UCAN attenuation link.
    #[must_use]
    pub fn new(
        token_cid: impl Into<String>,
        issuer_did: impl Into<String>,
        audience_did: impl Into<String>,
        resource: impl Into<String>,
        ability: impl Into<String>,
    ) -> Self {
        Self {
            token_cid: token_cid.into(),
            issuer_did: issuer_did.into(),
            audience_did: audience_did.into(),
            resource: resource.into(),
            ability: ability.into(),
        }
    }
}

/// One recorded effect turn in a deterministic Molten world replay stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRebaseTurn {
    /// Strictly increasing turn index within the recorded effect stream.
    pub turn_index: u64,
    /// Actor vat identifier that executed the turn.
    pub actor_vat_id: String,
    /// Basalt contract identifier governing this capability check.
    pub contract_id: String,
    /// Target resource accessed by the turn.
    pub resource: String,
    /// Requested capability action / ability.
    pub capability_action: String,
    /// Ordered UCAN attenuation chain (root -> leaf). Empty triggers ambient-authority denial.
    pub ucan_attenuation_chain: Vec<UcanAttenuationLink>,
    /// Canonical lowercase 64-hex BLAKE3 state hash recorded under `policy_v1`.
    pub state_hash: String,
}

/// Deterministic, clock-free Basalt policy + UCAN revocation snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRebaseSnapshot {
    /// Validated Basalt policy document.
    pub policy: Policy,
    /// Deterministic lowercase 64-hex BLAKE3 hash of `policy` + `revoked_token_cids`.
    pub policy_tree_hash: String,
    /// Explicit set of revoked UCAN token CIDs under this snapshot.
    pub revoked_token_cids: BTreeSet<String>,
}

impl PolicyRebaseSnapshot {
    /// Build and validate a deterministic policy snapshot from a [`Policy`] and revoked token set.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyRebaseError`] when the policy fails projection admission or any revoked
    /// token CID violates text bounds.
    pub fn new(
        policy: Policy,
        revoked_token_cids: BTreeSet<String>,
    ) -> Result<Self, PolicyRebaseError> {
        if !validate_projection(&policy).is_accepted() {
            return Err(PolicyRebaseError::InvalidPolicyProjection);
        }
        for cid in &revoked_token_cids {
            if !bounded_non_empty_text(cid, MAX_POLICY_REBASE_FIELD_BYTES) {
                return Err(PolicyRebaseError::InvalidRevokedTokenCid { cid: cid.clone() });
            }
        }
        let policy_tree_hash = compute_policy_tree_hash(&policy, &revoked_token_cids);
        Ok(Self {
            policy,
            policy_tree_hash,
            revoked_token_cids,
        })
    }

    /// Return a copy of this snapshot with an additional revoked UCAN CID and updated tree hash.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyRebaseError::InvalidRevokedTokenCid`] if `token_cid` violates field bounds.
    pub fn with_revoked_token_cid(
        &self,
        token_cid: impl Into<String>,
    ) -> Result<Self, PolicyRebaseError> {
        let mut revoked = self.revoked_token_cids.clone();
        revoked.insert(token_cid.into());
        Self::new(self.policy.clone(), revoked)
    }
}

/// Recorded authorization flip (`Allow -> Deny` or `Deny -> Allow`) detected during policy rebase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyTurnFlip {
    /// Exact turn index where the authorization outcome flipped.
    pub turn_index: u64,
    /// Actor vat identifier owning the flipped turn.
    pub actor_vat_id: String,
    /// Capability action evaluated on the turn.
    pub capability_action: String,
    /// Redacted ordered UCAN token CID attenuation chain presented by the turn.
    pub ucan_attenuation_chain: Vec<String>,
    /// Outcome under `policy_v1`.
    pub outcome_v1: AuthzOutcome,
    /// Outcome under `policy_v2`.
    pub outcome_v2: AuthzOutcome,
    /// Optional denial reason under `policy_v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denial_reason_v1: Option<DenialCategory>,
    /// Optional denial reason under `policy_v2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denial_reason_v2: Option<DenialCategory>,
    /// Canonical lowercase 64-hex BLAKE3 state hash recorded under `policy_v1`.
    pub state_hash_v1: String,
    /// Deterministic rebased lowercase 64-hex BLAKE3 state hash under `policy_v2`.
    pub state_hash_v2: String,
}

/// Deterministic `aspen.policy-audit-diff.v1` receipt emitted by policy-rebase audit replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyAuditDiffReceiptV1 {
    /// Wire schema version (`"aspen.policy-audit-diff.v1"`).
    pub schema_version: String,
    /// Lowercase 64-hex BLAKE3 hash of `policy_v1`.
    pub policy_v1_tree_hash: String,
    /// Lowercase 64-hex BLAKE3 hash of `policy_v2`.
    pub policy_v2_tree_hash: String,
    /// Lowercase 64-hex BLAKE3 hash of the recorded effect turn stream.
    pub effect_log_hash: String,
    /// Total turns replayed.
    pub total_turns: u64,
    /// Number of turns flipping from `Allow` under `policy_v1` to `Deny` under `policy_v2`.
    pub allow_to_deny_count: u64,
    /// Number of turns flipping from `Deny` under `policy_v1` to `Allow` under `policy_v2`.
    pub deny_to_allow_count: u64,
    /// Number of turns denied for missing UCAN attenuation chains under `policy_v2`.
    pub ambient_authority_denied_count: u64,
    /// Number of turns denied for revoked UCANs under `policy_v2`.
    pub revoked_ucan_denied_count: u64,
    /// Canonical lowercase 64-hex BLAKE3 final world state hash under `policy_v1`.
    pub final_state_hash_v1: String,
    /// Canonical lowercase 64-hex BLAKE3 final world state hash under `policy_v2`.
    pub final_state_hash_v2: String,
    /// Ordered list of turns whose authorization flipped across `policy_v1 -> policy_v2`.
    pub flips: Vec<PolicyTurnFlip>,
    /// Canonical lowercase 64-hex BLAKE3 digest sealing all fields above.
    pub receipt_digest: String,
}

/// Fail-closed policy-rebase audit errors at the Kiln Basalt adapter boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyRebaseError {
    /// Policy failed Basalt projection admission.
    InvalidPolicyProjection,
    /// A revoked token CID was empty, oversized, or contained control characters.
    InvalidRevokedTokenCid { cid: String },
    /// A digest field was not a canonical lowercase 64-hex BLAKE3 string.
    InvalidDigest { field: &'static str },
    /// Turn stream exceeded [`MAX_AUDIT_TURNS`].
    TurnLimitExceeded { count: usize, max: usize },
    /// Turn indices were not strictly increasing.
    NonMonotonicTurnIndex { previous: u64, current: u64 },
    /// A required turn field failed text or digest validation.
    InvalidTurnField { turn_index: u64, field: &'static str },
    /// UCAN attenuation chain exceeded [`MAX_UCAN_CHAIN_DEPTH`].
    UcanChainDepthExceeded {
        turn_index: u64,
        depth: usize,
        max: usize,
    },
    /// Receipt carried an unsupported schema version.
    UnsupportedSchemaVersion { version: String },
    /// Receipt summary counts or flip invariants did not match the recorded flips.
    ReceiptSummaryMismatch { field: &'static str },
    /// Receipt digest failed recomputation (tampering detected).
    ReceiptDigestMismatch { expected: String, actual: String },
    /// Strict gate rejected unexpected `Allow -> Deny` revocation flips.
    UnexpectedRevocations { allow_to_deny_count: u64 },
    /// Strict gate rejected ambient-authority attempts present in the turn stream.
    AmbientAuthorityDetected { denied_count: u64 },
}

impl fmt::Display for PolicyRebaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicyProjection => {
                f.write_str("policy failed Basalt projection admission")
            }
            Self::InvalidRevokedTokenCid { cid } => {
                write!(f, "invalid revoked UCAN token cid {cid:?}")
            }
            Self::InvalidDigest { field } => {
                write!(f, "invalid BLAKE3 digest for field {field}")
            }
            Self::TurnLimitExceeded { count, max } => {
                write!(f, "audit turn count {count} exceeds maximum {max}")
            }
            Self::NonMonotonicTurnIndex { previous, current } => {
                write!(f, "non-monotonic turn index {current} after {previous}")
            }
            Self::InvalidTurnField { turn_index, field } => {
                write!(f, "invalid field {field} on turn {turn_index}")
            }
            Self::UcanChainDepthExceeded {
                turn_index,
                depth,
                max,
            } => {
                write!(
                    f,
                    "UCAN chain depth {depth} on turn {turn_index} exceeds maximum {max}"
                )
            }
            Self::UnsupportedSchemaVersion { version } => {
                write!(f, "unsupported policy audit diff schema version {version:?}")
            }
            Self::ReceiptSummaryMismatch { field } => {
                write!(f, "policy audit diff receipt summary mismatch for {field}")
            }
            Self::ReceiptDigestMismatch { expected, actual } => {
                write!(
                    f,
                    "policy audit diff receipt digest mismatch: expected {expected}, actual {actual}"
                )
            }
            Self::UnexpectedRevocations {
                allow_to_deny_count,
            } => {
                write!(
                    f,
                    "policy rebase gate rejected {allow_to_deny_count} unexpected Allow -> Deny revocation(s)"
                )
            }
            Self::AmbientAuthorityDetected { denied_count } => {
                write!(
                    f,
                    "policy rebase gate rejected {denied_count} ambient-authority attempt(s)"
                )
            }
        }
    }
}

impl std::error::Error for PolicyRebaseError {}

/// Stateless Kiln adapter boundary for evaluating and verifying Basalt policy-rebase audits.
#[derive(Debug, Clone, Copy, Default)]
pub struct BasaltPolicyRebaseAdapter;

impl BasaltPolicyRebaseAdapter {
    /// Construct a new stateless adapter handle.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Evaluate a recorded effect turn stream under `policy_v1` and rebase it deterministically
    /// onto `policy_v2`, emitting a sealed `aspen.policy-audit-diff.v1` receipt.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyRebaseError`] when either snapshot or the turn stream is malformed.
    pub fn evaluate_audit(
        &self,
        policy_v1: &PolicyRebaseSnapshot,
        policy_v2: &PolicyRebaseSnapshot,
        turns: &[PolicyRebaseTurn],
    ) -> Result<PolicyAuditDiffReceiptV1, PolicyRebaseError> {
        evaluate_policy_rebase_audit(policy_v1, policy_v2, turns)
    }

    /// Verify a serialized/received `aspen.policy-audit-diff.v1` receipt fail-closed.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyRebaseError`] if schema, counts, flip monotonicity, or `receipt_digest`
    /// verification fails.
    pub fn verify_receipt(
        &self,
        receipt: &PolicyAuditDiffReceiptV1,
    ) -> Result<(), PolicyRebaseError> {
        verify_policy_audit_diff_receipt(receipt)
    }

    /// Evaluate a policy rebase and enforce fail-closed gating against unexpected revocations
    /// and ambient-authority attempts.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyRebaseError`] if evaluation fails, ambient authority was attempted when
    /// disallowed, or `Allow -> Deny` revocations occurred while `allow_revocations` is `false`.
    pub fn evaluate_and_gate(
        &self,
        policy_v1: &PolicyRebaseSnapshot,
        policy_v2: &PolicyRebaseSnapshot,
        turns: &[PolicyRebaseTurn],
        allow_revocations: bool,
        allow_ambient_authority: bool,
    ) -> Result<PolicyAuditDiffReceiptV1, PolicyRebaseError> {
        let receipt = self.evaluate_audit(policy_v1, policy_v2, turns)?;
        self.verify_receipt(&receipt)?;
        if !allow_ambient_authority && receipt.ambient_authority_denied_count > 0 {
            return Err(PolicyRebaseError::AmbientAuthorityDetected {
                denied_count: receipt.ambient_authority_denied_count,
            });
        }
        if !allow_revocations && receipt.allow_to_deny_count > 0 {
            return Err(PolicyRebaseError::UnexpectedRevocations {
                allow_to_deny_count: receipt.allow_to_deny_count,
            });
        }
        Ok(receipt)
    }
}

/// Compute the deterministic lowercase 64-hex BLAKE3 tree hash of a Basalt [`Policy`]
/// combined with its explicit `revoked_token_cids` set.
#[must_use]
pub fn compute_policy_tree_hash(policy: &Policy, revoked_token_cids: &BTreeSet<String>) -> String {
    let mut frame = CanonicalFrame::new(POLICY_TREE_HASH_DOMAIN_V1);
    frame.text("schema_version", &policy.schema_version);
    frame.count("contract_count", policy.contracts.len());
    for (key, contract) in &policy.contracts {
        frame.text("contract_key", key);
        frame.text("contract_id", &contract.id);
        frame.text("description", &contract.description);
        frame.count("resource_prefix_count", contract.resource_prefixes.len());
        for prefix in &contract.resource_prefixes {
            frame.text("resource_prefix", prefix);
        }
        frame.count("ability_count", contract.abilities.len());
        for ability in &contract.abilities {
            frame.text("ability", ability);
        }
    }
    frame.count("backend_count", policy.backends.len());
    for (key, backend) in &policy.backends {
        frame.text("backend_key", key);
        frame.text("backend_id", &backend.id);
        frame.text("backend_description", &backend.description);
        frame.bytes(
            "supports_higher_order",
            &[u8::from(backend.supports_higher_order)],
        );
    }
    frame.count("revoked_token_count", revoked_token_cids.len());
    for cid in revoked_token_cids {
        frame.text("revoked_token_cid", cid);
    }
    frame.finish_hex()
}

/// Compute the canonical lowercase 64-hex BLAKE3 hash of a recorded effect turn stream.
///
/// # Errors
///
/// Returns [`PolicyRebaseError`] if the stream violates structural or monotonicity bounds.
pub fn compute_effect_log_hash(turns: &[PolicyRebaseTurn]) -> Result<String, PolicyRebaseError> {
    validate_turn_stream(turns)?;
    Ok(hash_validated_turns(turns))
}

/// Evaluate a recorded effect turn stream under `policy_v1` and rebase it deterministically onto
/// `policy_v2`, emitting a sealed `aspen.policy-audit-diff.v1` receipt.
///
/// # Errors
///
/// Returns [`PolicyRebaseError`] if either policy fails projection validation, any snapshot
/// digest is malformed, or the turn stream violates structural/monotonicity bounds.
pub fn evaluate_policy_rebase_audit(
    policy_v1: &PolicyRebaseSnapshot,
    policy_v2: &PolicyRebaseSnapshot,
    turns: &[PolicyRebaseTurn],
) -> Result<PolicyAuditDiffReceiptV1, PolicyRebaseError> {
    validate_snapshot(policy_v1)?;
    validate_snapshot(policy_v2)?;
    validate_turn_stream(turns)?;

    let effect_log_hash = hash_validated_turns(turns);
    let mut flips = Vec::new();
    let mut allow_to_deny_count = 0_u64;
    let mut deny_to_allow_count = 0_u64;
    let mut ambient_authority_denied_count = 0_u64;
    let mut revoked_ucan_denied_count = 0_u64;

    let empty_hash = compute_empty_state_hash(&effect_log_hash);
    let mut final_state_hash_v1 = empty_hash.clone();
    let mut final_state_hash_v2 = empty_hash;
    let mut diverged = false;

    for turn in turns {
        let (outcome_v1, denial_v1) = evaluate_turn(policy_v1, turn);
        let (outcome_v2, denial_v2) = evaluate_turn(policy_v2, turn);

        if denial_v2 == Some(DenialCategory::AmbientAuthorityMissingUcan) {
            ambient_authority_denied_count = ambient_authority_denied_count.saturating_add(1);
        }
        if denial_v2 == Some(DenialCategory::RevokedUcan) {
            revoked_ucan_denied_count = revoked_ucan_denied_count.saturating_add(1);
        }

        final_state_hash_v1.clone_from(&turn.state_hash);
        if outcome_v1 != outcome_v2 {
            diverged = true;
            let state_hash_v2 = compute_rebased_state_hash(
                &final_state_hash_v2,
                turn,
                outcome_v2,
                denial_v2,
                &policy_v2.policy_tree_hash,
            );
            match (outcome_v1, outcome_v2) {
                (AuthzOutcome::Allow, AuthzOutcome::Deny) => {
                    allow_to_deny_count = allow_to_deny_count.saturating_add(1);
                }
                (AuthzOutcome::Deny, AuthzOutcome::Allow) => {
                    deny_to_allow_count = deny_to_allow_count.saturating_add(1);
                }
                _ => {}
            }
            flips.push(PolicyTurnFlip {
                turn_index: turn.turn_index,
                actor_vat_id: turn.actor_vat_id.clone(),
                capability_action: turn.capability_action.clone(),
                ucan_attenuation_chain: turn
                    .ucan_attenuation_chain
                    .iter()
                    .map(|link| link.token_cid.clone())
                    .collect(),
                outcome_v1,
                outcome_v2,
                denial_reason_v1: denial_v1,
                denial_reason_v2: denial_v2,
                state_hash_v1: turn.state_hash.clone(),
                state_hash_v2: state_hash_v2.clone(),
            });
            final_state_hash_v2 = state_hash_v2;
        } else if diverged {
            final_state_hash_v2 = compute_rebased_state_hash(
                &final_state_hash_v2,
                turn,
                outcome_v2,
                denial_v2,
                &policy_v2.policy_tree_hash,
            );
        } else {
            final_state_hash_v2.clone_from(&turn.state_hash);
        }
    }

    let total_turns = u64::try_from(turns.len()).unwrap_or(u64::MAX);
    let mut receipt = PolicyAuditDiffReceiptV1 {
        schema_version: ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1.to_owned(),
        policy_v1_tree_hash: policy_v1.policy_tree_hash.clone(),
        policy_v2_tree_hash: policy_v2.policy_tree_hash.clone(),
        effect_log_hash,
        total_turns,
        allow_to_deny_count,
        deny_to_allow_count,
        ambient_authority_denied_count,
        revoked_ucan_denied_count,
        final_state_hash_v1,
        final_state_hash_v2,
        flips,
        receipt_digest: String::new(),
    };
    receipt.receipt_digest = compute_receipt_digest(&receipt);
    Ok(receipt)
}

/// Verify an `aspen.policy-audit-diff.v1` receipt fail-closed against schema, digest format,
/// flip monotonicity, summary counts, and canonical BLAKE3 `receipt_digest`.
///
/// # Errors
///
/// Returns [`PolicyRebaseError`] if any check fails.
pub fn verify_policy_audit_diff_receipt(
    receipt: &PolicyAuditDiffReceiptV1,
) -> Result<(), PolicyRebaseError> {
    if receipt.schema_version != ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1 {
        return Err(PolicyRebaseError::UnsupportedSchemaVersion {
            version: receipt.schema_version.clone(),
        });
    }
    validate_digest("policy_v1_tree_hash", &receipt.policy_v1_tree_hash)?;
    validate_digest("policy_v2_tree_hash", &receipt.policy_v2_tree_hash)?;
    validate_digest("effect_log_hash", &receipt.effect_log_hash)?;
    validate_digest("final_state_hash_v1", &receipt.final_state_hash_v1)?;
    validate_digest("final_state_hash_v2", &receipt.final_state_hash_v2)?;
    validate_digest("receipt_digest", &receipt.receipt_digest)?;

    let mut allow_to_deny = 0_u64;
    let mut deny_to_allow = 0_u64;
    let mut previous_turn: Option<u64> = None;

    for flip in &receipt.flips {
        if previous_turn.is_some_and(|prev| flip.turn_index <= prev) {
            return Err(PolicyRebaseError::ReceiptSummaryMismatch {
                field: "flips.turn_index",
            });
        }
        previous_turn = Some(flip.turn_index);
        if flip.outcome_v1 == flip.outcome_v2 {
            return Err(PolicyRebaseError::ReceiptSummaryMismatch {
                field: "flips.outcome",
            });
        }
        validate_digest("flip.state_hash_v1", &flip.state_hash_v1)?;
        validate_digest("flip.state_hash_v2", &flip.state_hash_v2)?;
        match (flip.outcome_v1, flip.outcome_v2) {
            (AuthzOutcome::Allow, AuthzOutcome::Deny) => {
                allow_to_deny = allow_to_deny.saturating_add(1);
            }
            (AuthzOutcome::Deny, AuthzOutcome::Allow) => {
                deny_to_allow = deny_to_allow.saturating_add(1);
            }
            _ => {}
        }
    }

    if allow_to_deny != receipt.allow_to_deny_count {
        return Err(PolicyRebaseError::ReceiptSummaryMismatch {
            field: "allow_to_deny_count",
        });
    }
    if deny_to_allow != receipt.deny_to_allow_count {
        return Err(PolicyRebaseError::ReceiptSummaryMismatch {
            field: "deny_to_allow_count",
        });
    }
    let flip_count = u64::try_from(receipt.flips.len()).unwrap_or(u64::MAX);
    if flip_count > receipt.total_turns {
        return Err(PolicyRebaseError::ReceiptSummaryMismatch {
            field: "total_turns",
        });
    }

    let actual = compute_receipt_digest(receipt);
    if receipt.receipt_digest != actual {
        return Err(PolicyRebaseError::ReceiptDigestMismatch {
            expected: receipt.receipt_digest.clone(),
            actual,
        });
    }
    Ok(())
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest for a [`PolicyAuditDiffReceiptV1`]
/// (excluding `receipt_digest` itself).
#[must_use]
pub fn compute_receipt_digest(receipt: &PolicyAuditDiffReceiptV1) -> String {
    let mut frame = CanonicalFrame::new(POLICY_AUDIT_DIFF_DOMAIN_V1);
    frame.text("schema_version", &receipt.schema_version);
    frame.text("policy_v1_tree_hash", &receipt.policy_v1_tree_hash);
    frame.text("policy_v2_tree_hash", &receipt.policy_v2_tree_hash);
    frame.text("effect_log_hash", &receipt.effect_log_hash);
    frame.u64_le("total_turns", receipt.total_turns);
    frame.u64_le("allow_to_deny_count", receipt.allow_to_deny_count);
    frame.u64_le("deny_to_allow_count", receipt.deny_to_allow_count);
    frame.u64_le(
        "ambient_authority_denied_count",
        receipt.ambient_authority_denied_count,
    );
    frame.u64_le("revoked_ucan_denied_count", receipt.revoked_ucan_denied_count);
    frame.text("final_state_hash_v1", &receipt.final_state_hash_v1);
    frame.text("final_state_hash_v2", &receipt.final_state_hash_v2);
    frame.count("flip_count", receipt.flips.len());
    for flip in &receipt.flips {
        frame.u64_le("turn_index", flip.turn_index);
        frame.text("actor_vat_id", &flip.actor_vat_id);
        frame.text("capability_action", &flip.capability_action);
        frame.count("ucan_chain_len", flip.ucan_attenuation_chain.len());
        for cid in &flip.ucan_attenuation_chain {
            frame.text("ucan_cid", cid);
        }
        frame.text("outcome_v1", flip.outcome_v1.as_str());
        frame.text("outcome_v2", flip.outcome_v2.as_str());
        frame.text(
            "denial_reason_v1",
            flip.denial_reason_v1.map_or("none", DenialCategory::as_str),
        );
        frame.text(
            "denial_reason_v2",
            flip.denial_reason_v2.map_or("none", DenialCategory::as_str),
        );
        frame.text("state_hash_v1", &flip.state_hash_v1);
        frame.text("state_hash_v2", &flip.state_hash_v2);
    }
    frame.finish_hex()
}

/// Returns `true` iff `value` is an exact 64-character lowercase hexadecimal BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn bounded_non_empty_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}

fn evaluate_turn(
    snapshot: &PolicyRebaseSnapshot,
    turn: &PolicyRebaseTurn,
) -> (AuthzOutcome, Option<DenialCategory>) {
    if turn.ucan_attenuation_chain.is_empty() {
        return (
            AuthzOutcome::Deny,
            Some(DenialCategory::AmbientAuthorityMissingUcan),
        );
    }
    if turn
        .ucan_attenuation_chain
        .iter()
        .any(|link| snapshot.revoked_token_cids.contains(&link.token_cid))
    {
        return (AuthzOutcome::Deny, Some(DenialCategory::RevokedUcan));
    }
    if !attenuation_chain_covers_turn(&turn.ucan_attenuation_chain, turn) {
        return (
            AuthzOutcome::Deny,
            Some(DenialCategory::AttenuationViolation),
        );
    }
    let Some(contract) = snapshot.policy.contract(&turn.contract_id) else {
        return (AuthzOutcome::Deny, Some(DenialCategory::UnknownContract));
    };
    if !contract.permits_ability(&turn.capability_action) {
        return (
            AuthzOutcome::Deny,
            Some(DenialCategory::UnrecognizedCapability),
        );
    }
    if !contract.permits_resource(&turn.resource) {
        return (AuthzOutcome::Deny, Some(DenialCategory::ResourceOutOfScope));
    }

    let request = EnforcementRequest::new(&turn.contract_id, &turn.resource, &turn.capability_action)
        .with_capability(CapabilityGrant::new(
            &turn.resource,
            &turn.capability_action,
        ));
    match enforce(&snapshot.policy, &request) {
        Ok(receipt) if receipt.is_allowed() => (AuthzOutcome::Allow, None),
        Ok(_) | Err(_) => (AuthzOutcome::Deny, Some(DenialCategory::PolicyDenied)),
    }
}

fn attenuation_chain_covers_turn(chain: &[UcanAttenuationLink], turn: &PolicyRebaseTurn) -> bool {
    let Some(first) = chain.first() else {
        return false;
    };
    let mut prev = first;
    for next in chain.iter().skip(1) {
        if prev.audience_did != next.issuer_did {
            return false;
        }
        if !next.resource.starts_with(prev.resource.as_str()) {
            return false;
        }
        if next.ability != prev.ability {
            return false;
        }
        prev = next;
    }
    turn.resource.starts_with(prev.resource.as_str()) && prev.ability == turn.capability_action
}

fn validate_snapshot(snapshot: &PolicyRebaseSnapshot) -> Result<(), PolicyRebaseError> {
    if !validate_projection(&snapshot.policy).is_accepted() {
        return Err(PolicyRebaseError::InvalidPolicyProjection);
    }
    validate_digest("policy_tree_hash", &snapshot.policy_tree_hash)?;
    let expected = compute_policy_tree_hash(&snapshot.policy, &snapshot.revoked_token_cids);
    if snapshot.policy_tree_hash != expected {
        return Err(PolicyRebaseError::InvalidDigest {
            field: "policy_tree_hash",
        });
    }
    Ok(())
}

fn validate_turn_stream(turns: &[PolicyRebaseTurn]) -> Result<(), PolicyRebaseError> {
    if turns.len() > MAX_AUDIT_TURNS {
        return Err(PolicyRebaseError::TurnLimitExceeded {
            count: turns.len(),
            max: MAX_AUDIT_TURNS,
        });
    }
    let mut previous_index: Option<u64> = None;
    for turn in turns {
        if let Some(prev) = previous_index
            && turn.turn_index <= prev
        {
            return Err(PolicyRebaseError::NonMonotonicTurnIndex {
                previous: prev,
                current: turn.turn_index,
            });
        }
        previous_index = Some(turn.turn_index);
        validate_turn_fields(turn)?;
    }
    Ok(())
}

fn validate_turn_fields(turn: &PolicyRebaseTurn) -> Result<(), PolicyRebaseError> {
    if !bounded_non_empty_text(&turn.actor_vat_id, MAX_POLICY_REBASE_FIELD_BYTES) {
        return Err(PolicyRebaseError::InvalidTurnField {
            turn_index: turn.turn_index,
            field: "actor_vat_id",
        });
    }
    if !bounded_non_empty_text(&turn.contract_id, MAX_POLICY_REBASE_FIELD_BYTES) {
        return Err(PolicyRebaseError::InvalidTurnField {
            turn_index: turn.turn_index,
            field: "contract_id",
        });
    }
    if !bounded_non_empty_text(&turn.resource, MAX_POLICY_REBASE_FIELD_BYTES) {
        return Err(PolicyRebaseError::InvalidTurnField {
            turn_index: turn.turn_index,
            field: "resource",
        });
    }
    if !bounded_non_empty_text(&turn.capability_action, MAX_POLICY_REBASE_FIELD_BYTES) {
        return Err(PolicyRebaseError::InvalidTurnField {
            turn_index: turn.turn_index,
            field: "capability_action",
        });
    }
    if !is_canonical_blake3_hex(&turn.state_hash) {
        return Err(PolicyRebaseError::InvalidTurnField {
            turn_index: turn.turn_index,
            field: "state_hash",
        });
    }
    if turn.ucan_attenuation_chain.len() > MAX_UCAN_CHAIN_DEPTH {
        return Err(PolicyRebaseError::UcanChainDepthExceeded {
            turn_index: turn.turn_index,
            depth: turn.ucan_attenuation_chain.len(),
            max: MAX_UCAN_CHAIN_DEPTH,
        });
    }
    for link in &turn.ucan_attenuation_chain {
        for (field, value) in [
            ("ucan.token_cid", link.token_cid.as_str()),
            ("ucan.issuer_did", link.issuer_did.as_str()),
            ("ucan.audience_did", link.audience_did.as_str()),
            ("ucan.resource", link.resource.as_str()),
            ("ucan.ability", link.ability.as_str()),
        ] {
            if !bounded_non_empty_text(value, MAX_POLICY_REBASE_FIELD_BYTES) {
                return Err(PolicyRebaseError::InvalidTurnField {
                    turn_index: turn.turn_index,
                    field,
                });
            }
        }
    }
    Ok(())
}

fn validate_digest(field: &'static str, value: &str) -> Result<(), PolicyRebaseError> {
    if is_canonical_blake3_hex(value) {
        Ok(())
    } else {
        Err(PolicyRebaseError::InvalidDigest { field })
    }
}

fn hash_validated_turns(turns: &[PolicyRebaseTurn]) -> String {
    let mut frame = CanonicalFrame::new(EFFECT_LOG_HASH_DOMAIN_V1);
    frame.count("turn_count", turns.len());
    for turn in turns {
        frame.u64_le("turn_index", turn.turn_index);
        frame.text("actor_vat_id", &turn.actor_vat_id);
        frame.text("contract_id", &turn.contract_id);
        frame.text("resource", &turn.resource);
        frame.text("capability_action", &turn.capability_action);
        frame.count("ucan_chain_len", turn.ucan_attenuation_chain.len());
        for link in &turn.ucan_attenuation_chain {
            frame.text("token_cid", &link.token_cid);
            frame.text("issuer_did", &link.issuer_did);
            frame.text("audience_did", &link.audience_did);
            frame.text("resource", &link.resource);
            frame.text("ability", &link.ability);
        }
        frame.text("state_hash", &turn.state_hash);
    }
    frame.finish_hex()
}

fn compute_empty_state_hash(effect_log_hash: &str) -> String {
    let mut frame = CanonicalFrame::new(EMPTY_STATE_HASH_DOMAIN_V1);
    frame.text("effect_log_hash", effect_log_hash);
    frame.finish_hex()
}

fn compute_rebased_state_hash(
    previous_rebased_hash: &str,
    turn: &PolicyRebaseTurn,
    outcome_v2: AuthzOutcome,
    denial_v2: Option<DenialCategory>,
    policy_v2_tree_hash: &str,
) -> String {
    let mut frame = CanonicalFrame::new(REBASED_STATE_HASH_DOMAIN_V1);
    frame.text("previous_rebased_hash", previous_rebased_hash);
    frame.u64_le("turn_index", turn.turn_index);
    frame.text("actor_vat_id", &turn.actor_vat_id);
    frame.text("state_hash_v1", &turn.state_hash);
    frame.text("outcome_v2", outcome_v2.as_str());
    frame.text(
        "denial_v2",
        denial_v2.map_or("none", DenialCategory::as_str),
    );
    frame.text("policy_v2_tree_hash", policy_v2_tree_hash);
    frame.finish_hex()
}

struct CanonicalFrame(blake3::Hasher);

impl CanonicalFrame {
    fn new(domain: &str) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(domain.as_bytes());
        Self(hasher)
    }

    fn bytes(&mut self, label: &str, value: &[u8]) {
        self.part(label.as_bytes());
        self.part(value);
    }

    fn text(&mut self, label: &str, value: &str) {
        self.bytes(label, value.as_bytes());
    }

    fn u64_le(&mut self, label: &str, value: u64) {
        self.bytes(label, &value.to_le_bytes());
    }

    fn count(&mut self, label: &str, count: usize) {
        let encoded = u64::try_from(count).unwrap_or(u64::MAX);
        self.u64_le(label, encoded);
    }

    fn part(&mut self, value: &[u8]) {
        let length = u64::try_from(value.len()).unwrap_or(u64::MAX);
        self.0.update(&length.to_le_bytes());
        self.0.update(value);
    }

    fn finish_hex(self) -> String {
        self.0.finalize().to_hex().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn sample_policy_json() -> &'static str {
        r#"{
          "schema_version": "ucan-nickel-contracts.policy.v1",
          "contracts": {
            "document-write": {
              "id": "document-write",
              "description": "Write bounded document resources.",
              "resource_prefixes": ["did:key:z6Mkresource/docs/"],
              "abilities": ["document/read", "document/write"]
            }
          }
        }"#
    }

    fn sample_turns() -> Vec<PolicyRebaseTurn> {
        vec![
            PolicyRebaseTurn {
                turn_index: 1,
                actor_vat_id: "vat-alpha".to_owned(),
                contract_id: "document-write".to_owned(),
                resource: "did:key:z6Mkresource/docs/index".to_owned(),
                capability_action: "document/read".to_owned(),
                ucan_attenuation_chain: vec![UcanAttenuationLink::new(
                    "cid-alpha-001",
                    "did:key:z6MkRoot",
                    "did:key:z6MkVatAlpha",
                    "did:key:z6Mkresource/docs/",
                    "document/read",
                )],
                state_hash: hash_of("turn-1-state"),
            },
            PolicyRebaseTurn {
                turn_index: 2,
                actor_vat_id: "vat-beta".to_owned(),
                contract_id: "document-write".to_owned(),
                resource: "did:key:z6Mkresource/docs/report".to_owned(),
                capability_action: "document/write".to_owned(),
                ucan_attenuation_chain: vec![
                    UcanAttenuationLink::new(
                        "cid-beta-root",
                        "did:key:z6MkRoot",
                        "did:key:z6MkDeleg",
                        "did:key:z6Mkresource/docs/",
                        "document/write",
                    ),
                    UcanAttenuationLink::new(
                        "cid-beta-leaf",
                        "did:key:z6MkDeleg",
                        "did:key:z6MkVatBeta",
                        "did:key:z6Mkresource/docs/report",
                        "document/write",
                    ),
                ],
                state_hash: hash_of("turn-2-state"),
            },
        ]
    }

    // r[verify derive.aspen.policy_rebase]
    #[test]
    fn clean_policy_rebase_emits_verified_zero_flip_receipt() -> Result<(), Box<dyn std::error::Error>>
    {
        let policy = basalt::parse_policy_json(sample_policy_json())?;
        let snap_v1 = PolicyRebaseSnapshot::new(policy.clone(), BTreeSet::new())?;
        let snap_v2 = PolicyRebaseSnapshot::new(policy, BTreeSet::new())?;
        let adapter = BasaltPolicyRebaseAdapter::new();

        let receipt = adapter.evaluate_and_gate(&snap_v1, &snap_v2, &sample_turns(), false, false)?;
        assert_eq!(receipt.schema_version, ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1);
        assert_eq!(receipt.allow_to_deny_count, 0);
        assert_eq!(receipt.deny_to_allow_count, 0);
        assert_eq!(receipt.final_state_hash_v1, receipt.final_state_hash_v2);
        adapter.verify_receipt(&receipt)?;
        Ok(())
    }

    // r[verify derive.aspen.policy_rebase]
    // r[verify derive.aspen.fail_closed]
    #[test]
    fn revoked_ucan_flips_allow_to_deny_and_trips_strict_gate()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = basalt::parse_policy_json(sample_policy_json())?;
        let snap_v1 = PolicyRebaseSnapshot::new(policy, BTreeSet::new())?;
        let snap_v2 = snap_v1.with_revoked_token_cid("cid-beta-root")?;
        let adapter = BasaltPolicyRebaseAdapter::new();
        let turns = sample_turns();

        let strict_err = adapter.evaluate_and_gate(&snap_v1, &snap_v2, &turns, false, false);
        assert_eq!(
            strict_err,
            Err(PolicyRebaseError::UnexpectedRevocations {
                allow_to_deny_count: 1,
            })
        );

        let receipt = adapter.evaluate_and_gate(&snap_v1, &snap_v2, &turns, true, false)?;
        assert_eq!(receipt.allow_to_deny_count, 1);
        assert_eq!(receipt.revoked_ucan_denied_count, 1);
        assert_ne!(receipt.final_state_hash_v1, receipt.final_state_hash_v2);
        let flip = receipt.flips.first().ok_or("expected one flip")?;
        assert_eq!(flip.turn_index, 2);
        assert_eq!(flip.actor_vat_id, "vat-beta");
        assert_eq!(flip.outcome_v1, AuthzOutcome::Allow);
        assert_eq!(flip.outcome_v2, AuthzOutcome::Deny);
        assert_eq!(flip.denial_reason_v2, Some(DenialCategory::RevokedUcan));
        Ok(())
    }

    // r[verify derive.aspen.fail_closed]
    #[test]
    fn ambient_authority_and_tampered_receipts_fail_closed()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = basalt::parse_policy_json(sample_policy_json())?;
        let snap_v1 = PolicyRebaseSnapshot::new(policy.clone(), BTreeSet::new())?;
        let snap_v2 = PolicyRebaseSnapshot::new(policy, BTreeSet::new())?;
        let adapter = BasaltPolicyRebaseAdapter::new();

        let ambient_turn = vec![PolicyRebaseTurn {
            turn_index: 5,
            actor_vat_id: "vat-ambient".to_owned(),
            contract_id: "document-write".to_owned(),
            resource: "did:key:z6Mkresource/docs/report".to_owned(),
            capability_action: "document/write".to_owned(),
            ucan_attenuation_chain: Vec::new(),
            state_hash: hash_of("ambient-turn"),
        }];

        let ambient_err =
            adapter.evaluate_and_gate(&snap_v1, &snap_v2, &ambient_turn, false, false);
        assert_eq!(
            ambient_err,
            Err(PolicyRebaseError::AmbientAuthorityDetected { denied_count: 1 })
        );

        let mut receipt = adapter.evaluate_audit(&snap_v1, &snap_v2, &sample_turns())?;
        receipt.receipt_digest = hash_of("tampered-digest");
        assert!(matches!(
            adapter.verify_receipt(&receipt),
            Err(PolicyRebaseError::ReceiptDigestMismatch { .. })
        ));
        Ok(())
    }
}
