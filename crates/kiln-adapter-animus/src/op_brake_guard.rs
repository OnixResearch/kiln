//! Derive-the-World Wave 13: Animus Dynamic Datalog Op-Brake Guard & Guarded
//! Skill-Cache Silent-Shift Probation (`derive-world-epistemic-agent-shell`).
//!
//! Gates attempt-bound child lineage turns on verified dynamic Datalog op-brakes
//! (`OP_BRAKE_GUARD=ENFORCED|BYPASSED`) and guarded skill-cache silent-shift
//! probation (`Promoted`, `ProbatedSilentShift`, `Rejected`). All receipts are
//! sealed with canonical lowercase 64-character hex BLAKE3 digests using
//! `kiln_ci_core::provider::Blake3ContentHasher` with zero extra crate deps.

use std::fmt;

use kiln_ci_core::provider::Blake3ContentHasher;
use kiln_ci_core::replay_train::is_canonical_blake3_hex;
use serde::{Deserialize, Serialize};

/// Schema identifier for Animus dynamic Datalog op-brake guard receipts.
pub const OP_BRAKE_RECEIPT_SCHEMA: &str = "animus.op-brake-guard-receipt.v1";
/// Domain separation tag for [`OpBrakeGuardReceiptV1::receipt_digest`].
pub const OP_BRAKE_RECEIPT_DOMAIN: &str = "animus.wave13.op-brake-guard.v1";
/// Exact stdout/verdict marker emitted when dynamic Datalog op-brakes are enforced.
pub const OP_BRAKE_GUARD_ENFORCED_TOKEN: &str = "OP_BRAKE_GUARD=ENFORCED";
/// Exact stdout/verdict marker emitted when dynamic Datalog op-brakes are bypassed.
pub const OP_BRAKE_GUARD_BYPASSED_TOKEN: &str = "OP_BRAKE_GUARD=BYPASSED";

/// Maximum serialized receipt document size accepted by [`decode_and_verify_op_brake_receipt`].
pub const MAX_OP_BRAKE_RECEIPT_BYTES: usize = 262_144;
/// Maximum evaluated Datalog op-brake actions per child lineage turn.
pub const MAX_EVALUATED_ACTIONS: usize = 256;
/// Maximum skill-cache probation checks per child lineage turn.
pub const MAX_SKILL_CACHE_CHECKS: usize = 256;
/// Maximum attempt-bound child lineage nesting depth.
pub const MAX_LINEAGE_DEPTH: u32 = 64;

/// Enforcement verdict of Animus's dynamic Datalog op-brake guard.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OpBrakeGuardStatus {
    /// Dynamic Datalog op-brakes executed and verified every tool/action transition.
    Enforced,
    /// Dynamic Datalog op-brakes failed or were bypassed (must fail closed).
    Bypassed,
}

impl OpBrakeGuardStatus {
    /// Canonical Wave 13 marker token (`OP_BRAKE_GUARD=ENFORCED|BYPASSED`).
    #[must_use]
    pub const fn as_marker(self) -> &'static str {
        match self {
            Self::Enforced => OP_BRAKE_GUARD_ENFORCED_TOKEN,
            Self::Bypassed => OP_BRAKE_GUARD_BYPASSED_TOKEN,
        }
    }

    /// Parse an exact Wave 13 guard marker line.
    #[must_use]
    pub fn parse_marker(line: &str) -> Option<Self> {
        match line.trim() {
            OP_BRAKE_GUARD_ENFORCED_TOKEN => Some(Self::Enforced),
            OP_BRAKE_GUARD_BYPASSED_TOKEN => Some(Self::Bypassed),
            _ => None,
        }
    }
}

/// Guarded skill-cache silent-shift probation outcome for one cached skill.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillCacheProbationDecision {
    /// No underlying environment or Mneme vault shift occurred; cached skill remains promoted.
    Promoted,
    /// Underlying environment or vault digest shifted; skill entered guarded probation
    /// and passed re-verification before reuse.
    ProbatedSilentShift,
    /// Skill failed probation or was invalidated on silent shift (must fail closed).
    Rejected,
}

impl SkillCacheProbationDecision {
    /// Canonical lowercase label hashed into `receipt_digest`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Promoted => "promoted",
            Self::ProbatedSilentShift => "probated_silent_shift",
            Self::Rejected => "rejected",
        }
    }
}

/// Attempt-bound child lineage descriptor pinning an Animus turn to a Kiln
/// attempt, qualified agent subject, and Mneme `head_rev`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptChildLineage {
    /// Kiln attempt identity (canonical lowercase 64-hex BLAKE3).
    pub attempt_id: String,
    /// Optional parent turn ID when this turn was spawned as a child turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<String>,
    /// Content-addressed child turn identity (canonical lowercase 64-hex BLAKE3).
    pub child_turn_id: String,
    /// Complete-profile qualification evidence digest attached to the exact agent subject.
    pub agent_subject_digest: String,
    /// Pinned Mneme vault `head_rev` evaluated by the dynamic Datalog standing view.
    pub mneme_head_rev: String,
    /// Nesting depth of this child lineage turn (`<= MAX_LINEAGE_DEPTH`).
    pub lineage_depth: u32,
}

/// One action transition checked by Animus's dynamic Datalog action REPL and
/// Basalt execution brakes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatalogOpBrakeEvaluation {
    pub action_id: String,
    pub datalog_rule_digest: String,
    pub basalt_brake_digest: String,
    pub permitted: bool,
    pub brake_triggered: bool,
}

/// One guarded skill-cache silent-shift probation check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillCacheEntryCheck {
    pub skill_id: String,
    pub cached_env_digest: String,
    pub observed_env_digest: String,
    pub cached_vault_rev: String,
    pub observed_vault_rev: String,
    pub decision: SkillCacheProbationDecision,
}

impl SkillCacheEntryCheck {
    /// Returns `true` when either the environment closure digest or the Mneme
    /// vault revision shifted relative to when the skill was cached.
    #[must_use]
    pub fn has_silent_shift(&self) -> bool {
        self.cached_env_digest != self.observed_env_digest
            || self.cached_vault_rev != self.observed_vault_rev
    }
}

/// Sealed Animus Wave 13 dynamic Datalog op-brake and skill-cache probation
/// receipt emitted for an attempt-bound child lineage turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpBrakeGuardReceiptV1 {
    pub schema: String,
    pub lineage: AttemptChildLineage,
    pub guard_status: OpBrakeGuardStatus,
    pub guard_marker: String,
    pub evaluated_actions: Vec<DatalogOpBrakeEvaluation>,
    pub skill_cache_checks: Vec<SkillCacheEntryCheck>,
    pub receipt_digest: String,
}

/// Fail-closed error returned when constructing, decoding, or verifying an
/// Animus op-brake guard receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpBrakeGuardError {
    DocumentTooLarge {
        bytes: usize,
        max: usize,
    },
    MalformedDocument,
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    GuardStatusMarkerMismatch {
        status: OpBrakeGuardStatus,
        marker: String,
    },
    MissingGuardMarker,
    ConflictingGuardMarkers,
    GuardBypassed {
        attempt_id: String,
        child_turn_id: String,
    },
    ActionDeniedByOpBrake {
        action_id: String,
    },
    UnprobatedSkillCacheSilentShift {
        skill_id: String,
    },
    SkillCacheRejected {
        skill_id: String,
    },
    VaultRevDrift {
        skill_id: String,
        expected_head_rev: String,
        observed_vault_rev: String,
    },
    ReceiptDigestMismatch {
        expected: String,
        actual: String,
    },
}

impl fmt::Display for OpBrakeGuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DocumentTooLarge { bytes, max } => {
                write!(f, "op-brake receipt size {bytes} exceeds bound {max}")
            }
            Self::MalformedDocument => write!(f, "malformed Animus op-brake guard receipt JSON"),
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema {actual:?}; expected {expected:?}")
            }
            Self::InvalidDigest { field } => write!(
                f,
                "field {field:?} must be a canonical lowercase 64-hex BLAKE3 digest"
            ),
            Self::InvalidField { field, reason } => write!(f, "invalid field {field:?}: {reason}"),
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::GuardStatusMarkerMismatch { status, marker } => write!(
                f,
                "guard_marker {marker:?} does not match guard_status {status:?}"
            ),
            Self::MissingGuardMarker => {
                write!(f, "missing OP_BRAKE_GUARD=ENFORCED|BYPASSED marker in stdout")
            }
            Self::ConflictingGuardMarkers => {
                write!(f, "conflicting OP_BRAKE_GUARD markers observed in stdout")
            }
            Self::GuardBypassed {
                attempt_id,
                child_turn_id,
            } => write!(
                f,
                "OP_BRAKE_GUARD=BYPASSED for attempt {attempt_id} child turn {child_turn_id}"
            ),
            Self::ActionDeniedByOpBrake { action_id } => {
                write!(f, "dynamic Datalog op-brake denied action {action_id:?}")
            }
            Self::UnprobatedSkillCacheSilentShift { skill_id } => write!(
                f,
                "skill {skill_id:?} experienced a silent env/vault shift without probation"
            ),
            Self::SkillCacheRejected { skill_id } => {
                write!(f, "skill {skill_id:?} rejected by guarded skill-cache probation")
            }
            Self::VaultRevDrift {
                skill_id,
                expected_head_rev,
                observed_vault_rev,
            } => write!(
                f,
                "skill {skill_id:?} observed vault rev {observed_vault_rev} != lineage mneme_head_rev {expected_head_rev}"
            ),
            Self::ReceiptDigestMismatch { expected, actual } => write!(
                f,
                "op-brake receipt digest mismatch: expected {expected}, observed {actual}"
            ),
        }
    }
}

impl std::error::Error for OpBrakeGuardError {}

/// Evaluate guarded skill-cache silent-shift probation for one skill entry.
///
/// Whenever `cached_env_digest != observed_env_digest` or
/// `cached_vault_rev != observed_vault_rev`, promotion without probation is
/// forbidden: the outcome is strictly [`SkillCacheProbationDecision::ProbatedSilentShift`]
/// when `probation_verified` is `true`, and [`SkillCacheProbationDecision::Rejected`]
/// otherwise.
pub fn evaluate_skill_cache_probation(
    skill_id: impl Into<String>,
    cached_env_digest: impl Into<String>,
    observed_env_digest: impl Into<String>,
    cached_vault_rev: impl Into<String>,
    observed_vault_rev: impl Into<String>,
    probation_verified: bool,
) -> Result<SkillCacheEntryCheck, OpBrakeGuardError> {
    let skill_id = skill_id.into().trim().to_owned();
    let cached_env_digest = cached_env_digest.into();
    let observed_env_digest = observed_env_digest.into();
    let cached_vault_rev = cached_vault_rev.into();
    let observed_vault_rev = observed_vault_rev.into();

    if skill_id.is_empty() {
        return Err(OpBrakeGuardError::InvalidField {
            field: "skill_id",
            reason: "must not be empty",
        });
    }
    validate_digest(&cached_env_digest, "cached_env_digest")?;
    validate_digest(&observed_env_digest, "observed_env_digest")?;
    validate_digest(&cached_vault_rev, "cached_vault_rev")?;
    validate_digest(&observed_vault_rev, "observed_vault_rev")?;

    let shifted =
        cached_env_digest != observed_env_digest || cached_vault_rev != observed_vault_rev;
    let decision = match (shifted, probation_verified) {
        (false, true) => SkillCacheProbationDecision::Promoted,
        (true, true) => SkillCacheProbationDecision::ProbatedSilentShift,
        (_, false) => SkillCacheProbationDecision::Rejected,
    };

    Ok(SkillCacheEntryCheck {
        skill_id,
        cached_env_digest,
        observed_env_digest,
        cached_vault_rev,
        observed_vault_rev,
        decision,
    })
}

/// Build and seal an [`OpBrakeGuardReceiptV1`] with its canonical lowercase
/// 64-hex BLAKE3 `receipt_digest`.
///
/// Note: building a receipt validates structure and digest formatting (allowing
/// callers to construct both `Enforced` and `Bypassed` receipts for auditing);
/// [`verify_op_brake_guard_receipt`] enforces the fail-closed admission gate.
pub fn build_op_brake_guard_receipt(
    lineage: AttemptChildLineage,
    guard_status: OpBrakeGuardStatus,
    mut evaluated_actions: Vec<DatalogOpBrakeEvaluation>,
    mut skill_cache_checks: Vec<SkillCacheEntryCheck>,
) -> Result<OpBrakeGuardReceiptV1, OpBrakeGuardError> {
    evaluated_actions.sort_by(|a, b| a.action_id.cmp(&b.action_id));
    skill_cache_checks.sort_by(|a, b| a.skill_id.cmp(&b.skill_id));

    let mut receipt = OpBrakeGuardReceiptV1 {
        schema: OP_BRAKE_RECEIPT_SCHEMA.to_owned(),
        lineage,
        guard_status,
        guard_marker: guard_status.as_marker().to_owned(),
        evaluated_actions,
        skill_cache_checks,
        receipt_digest: String::new(),
    };
    validate_receipt_structure(&receipt)?;
    receipt.receipt_digest = compute_op_brake_receipt_digest(&receipt);
    Ok(receipt)
}

/// Fail-closed verification of an [`OpBrakeGuardReceiptV1`].
///
/// Rejects:
/// - invalid schema, bounds, or non-canonical BLAKE3 digests,
/// - mismatched `guard_status` / `guard_marker`,
/// - tampered `receipt_digest`,
/// - `OP_BRAKE_GUARD=BYPASSED`,
/// - empty `evaluated_actions` or any denied/brake-triggered action,
/// - any unprobated skill-cache silent shift (`has_silent_shift() && Promoted`),
/// - any rejected skill-cache entry, or
/// - any skill-cache `observed_vault_rev` diverging from `lineage.mneme_head_rev`.
pub fn verify_op_brake_guard_receipt(
    receipt: &OpBrakeGuardReceiptV1,
) -> Result<(), OpBrakeGuardError> {
    if receipt.schema != OP_BRAKE_RECEIPT_SCHEMA {
        return Err(OpBrakeGuardError::InvalidSchema {
            expected: OP_BRAKE_RECEIPT_SCHEMA,
            actual: receipt.schema.clone(),
        });
    }
    validate_receipt_structure(receipt)?;
    validate_digest(&receipt.receipt_digest, "receipt_digest")?;
    let expected = compute_op_brake_receipt_digest(receipt);
    if receipt.receipt_digest != expected {
        return Err(OpBrakeGuardError::ReceiptDigestMismatch {
            expected,
            actual: receipt.receipt_digest.clone(),
        });
    }

    if receipt.guard_status != OpBrakeGuardStatus::Enforced {
        return Err(OpBrakeGuardError::GuardBypassed {
            attempt_id: receipt.lineage.attempt_id.clone(),
            child_turn_id: receipt.lineage.child_turn_id.clone(),
        });
    }
    if receipt.evaluated_actions.is_empty() {
        return Err(OpBrakeGuardError::InvalidField {
            field: "evaluated_actions",
            reason: "enforced op-brake receipt must evaluate at least one action",
        });
    }
    for action in &receipt.evaluated_actions {
        if !action.permitted || action.brake_triggered {
            return Err(OpBrakeGuardError::ActionDeniedByOpBrake {
                action_id: action.action_id.clone(),
            });
        }
    }
    for check in &receipt.skill_cache_checks {
        if check.observed_vault_rev != receipt.lineage.mneme_head_rev {
            return Err(OpBrakeGuardError::VaultRevDrift {
                skill_id: check.skill_id.clone(),
                expected_head_rev: receipt.lineage.mneme_head_rev.clone(),
                observed_vault_rev: check.observed_vault_rev.clone(),
            });
        }
        match check.decision {
            SkillCacheProbationDecision::Promoted => {
                if check.has_silent_shift() {
                    return Err(OpBrakeGuardError::UnprobatedSkillCacheSilentShift {
                        skill_id: check.skill_id.clone(),
                    });
                }
            }
            SkillCacheProbationDecision::ProbatedSilentShift => {
                if !check.has_silent_shift() {
                    return Err(OpBrakeGuardError::InvalidField {
                        field: "skill_cache_checks.decision",
                        reason: "probated_silent_shift requires an observed env or vault shift",
                    });
                }
            }
            SkillCacheProbationDecision::Rejected => {
                return Err(OpBrakeGuardError::SkillCacheRejected {
                    skill_id: check.skill_id.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Decode a JSON [`OpBrakeGuardReceiptV1`] document and fail-closed verify it.
pub fn decode_and_verify_op_brake_receipt(
    document: &[u8],
) -> Result<OpBrakeGuardReceiptV1, OpBrakeGuardError> {
    if document.len() > MAX_OP_BRAKE_RECEIPT_BYTES {
        return Err(OpBrakeGuardError::DocumentTooLarge {
            bytes: document.len(),
            max: MAX_OP_BRAKE_RECEIPT_BYTES,
        });
    }
    let receipt: OpBrakeGuardReceiptV1 =
        serde_json::from_slice(document).map_err(|_| OpBrakeGuardError::MalformedDocument)?;
    verify_op_brake_guard_receipt(&receipt)?;
    Ok(receipt)
}

/// Parse Animus guardrail stdout for `OP_BRAKE_GUARD=ENFORCED|BYPASSED`.
///
/// Fails closed if no marker is found or if conflicting markers appear.
pub fn parse_op_brake_guard_stdout(stdout: &str) -> Result<OpBrakeGuardStatus, OpBrakeGuardError> {
    let mut found: Option<OpBrakeGuardStatus> = None;
    for line in stdout.lines() {
        if let Some(status) = OpBrakeGuardStatus::parse_marker(line) {
            if let Some(prev) = found
                && prev != status
            {
                return Err(OpBrakeGuardError::ConflictingGuardMarkers);
            }
            found = Some(status);
        }
    }
    found.ok_or(OpBrakeGuardError::MissingGuardMarker)
}

fn validate_receipt_structure(receipt: &OpBrakeGuardReceiptV1) -> Result<(), OpBrakeGuardError> {
    if receipt.guard_marker != receipt.guard_status.as_marker() {
        return Err(OpBrakeGuardError::GuardStatusMarkerMismatch {
            status: receipt.guard_status,
            marker: receipt.guard_marker.clone(),
        });
    }
    validate_digest(&receipt.lineage.attempt_id, "lineage.attempt_id")?;
    if let Some(parent) = receipt.lineage.parent_turn_id.as_deref() {
        validate_digest(parent, "lineage.parent_turn_id")?;
    }
    validate_digest(&receipt.lineage.child_turn_id, "lineage.child_turn_id")?;
    validate_digest(
        &receipt.lineage.agent_subject_digest,
        "lineage.agent_subject_digest",
    )?;
    validate_digest(&receipt.lineage.mneme_head_rev, "lineage.mneme_head_rev")?;
    if receipt.lineage.lineage_depth > MAX_LINEAGE_DEPTH {
        return Err(OpBrakeGuardError::BoundExceeded {
            collection: "lineage.lineage_depth",
            count: usize::try_from(receipt.lineage.lineage_depth).unwrap_or(usize::MAX),
            max: usize::try_from(MAX_LINEAGE_DEPTH).unwrap_or(usize::MAX),
        });
    }
    if receipt.lineage.lineage_depth > 0 && receipt.lineage.parent_turn_id.is_none() {
        return Err(OpBrakeGuardError::InvalidField {
            field: "lineage.parent_turn_id",
            reason: "child turns with lineage_depth > 0 must bind parent_turn_id",
        });
    }
    if receipt.evaluated_actions.len() > MAX_EVALUATED_ACTIONS {
        return Err(OpBrakeGuardError::BoundExceeded {
            collection: "evaluated_actions",
            count: receipt.evaluated_actions.len(),
            max: MAX_EVALUATED_ACTIONS,
        });
    }
    if receipt.skill_cache_checks.len() > MAX_SKILL_CACHE_CHECKS {
        return Err(OpBrakeGuardError::BoundExceeded {
            collection: "skill_cache_checks",
            count: receipt.skill_cache_checks.len(),
            max: MAX_SKILL_CACHE_CHECKS,
        });
    }
    for action in &receipt.evaluated_actions {
        if action.action_id.trim().is_empty() {
            return Err(OpBrakeGuardError::InvalidField {
                field: "evaluated_actions.action_id",
                reason: "must not be empty",
            });
        }
        validate_digest(
            &action.datalog_rule_digest,
            "evaluated_actions.datalog_rule_digest",
        )?;
        validate_digest(
            &action.basalt_brake_digest,
            "evaluated_actions.basalt_brake_digest",
        )?;
    }
    for check in &receipt.skill_cache_checks {
        if check.skill_id.trim().is_empty() {
            return Err(OpBrakeGuardError::InvalidField {
                field: "skill_cache_checks.skill_id",
                reason: "must not be empty",
            });
        }
        validate_digest(
            &check.cached_env_digest,
            "skill_cache_checks.cached_env_digest",
        )?;
        validate_digest(
            &check.observed_env_digest,
            "skill_cache_checks.observed_env_digest",
        )?;
        validate_digest(
            &check.cached_vault_rev,
            "skill_cache_checks.cached_vault_rev",
        )?;
        validate_digest(
            &check.observed_vault_rev,
            "skill_cache_checks.observed_vault_rev",
        )?;
    }
    Ok(())
}

fn validate_digest(value: &str, field: &str) -> Result<(), OpBrakeGuardError> {
    if !is_canonical_blake3_hex(value) {
        return Err(OpBrakeGuardError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn feed_framed(hasher: &mut Blake3ContentHasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_be_bytes());
    hasher.update(bytes);
}

fn feed_field(hasher: &mut Blake3ContentHasher, label: &str, value: &[u8]) {
    feed_framed(hasher, label.as_bytes());
    feed_framed(hasher, value);
}

/// Compute the canonical length-framed lowercase 64-hex BLAKE3 digest for an
/// [`OpBrakeGuardReceiptV1`].
#[must_use]
pub fn compute_op_brake_receipt_digest(receipt: &OpBrakeGuardReceiptV1) -> String {
    let mut hasher = Blake3ContentHasher::new();
    feed_framed(&mut hasher, OP_BRAKE_RECEIPT_DOMAIN.as_bytes());
    feed_field(&mut hasher, "schema", receipt.schema.as_bytes());
    feed_field(
        &mut hasher,
        "attempt_id",
        receipt.lineage.attempt_id.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "parent_turn_id",
        receipt
            .lineage
            .parent_turn_id
            .as_deref()
            .unwrap_or("")
            .as_bytes(),
    );
    feed_field(
        &mut hasher,
        "child_turn_id",
        receipt.lineage.child_turn_id.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "agent_subject_digest",
        receipt.lineage.agent_subject_digest.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "mneme_head_rev",
        receipt.lineage.mneme_head_rev.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "lineage_depth",
        &receipt.lineage.lineage_depth.to_be_bytes(),
    );
    feed_field(
        &mut hasher,
        "guard_marker",
        receipt.guard_marker.as_bytes(),
    );
    let action_count = u64::try_from(receipt.evaluated_actions.len()).unwrap_or(u64::MAX);
    feed_field(&mut hasher, "evaluated_actions", &action_count.to_be_bytes());
    for action in &receipt.evaluated_actions {
        feed_field(&mut hasher, "action_id", action.action_id.as_bytes());
        feed_field(
            &mut hasher,
            "datalog_rule_digest",
            action.datalog_rule_digest.as_bytes(),
        );
        feed_field(
            &mut hasher,
            "basalt_brake_digest",
            action.basalt_brake_digest.as_bytes(),
        );
        feed_field(&mut hasher, "permitted", &[u8::from(action.permitted)]);
        feed_field(
            &mut hasher,
            "brake_triggered",
            &[u8::from(action.brake_triggered)],
        );
    }
    let check_count = u64::try_from(receipt.skill_cache_checks.len()).unwrap_or(u64::MAX);
    feed_field(&mut hasher, "skill_cache_checks", &check_count.to_be_bytes());
    for check in &receipt.skill_cache_checks {
        feed_field(&mut hasher, "skill_id", check.skill_id.as_bytes());
        feed_field(
            &mut hasher,
            "cached_env_digest",
            check.cached_env_digest.as_bytes(),
        );
        feed_field(
            &mut hasher,
            "observed_env_digest",
            check.observed_env_digest.as_bytes(),
        );
        feed_field(
            &mut hasher,
            "cached_vault_rev",
            check.cached_vault_rev.as_bytes(),
        );
        feed_field(
            &mut hasher,
            "observed_vault_rev",
            check.observed_vault_rev.as_bytes(),
        );
        feed_field(&mut hasher, "decision", check.decision.as_str().as_bytes());
    }
    hasher.finalize_hex()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_ci_core::replay_train::BLAKE3_HEX_LEN;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn sample_lineage() -> AttemptChildLineage {
        AttemptChildLineage {
            attempt_id: hex('a'),
            parent_turn_id: Some(hex('1')),
            child_turn_id: hex('2'),
            agent_subject_digest: hex('3'),
            mneme_head_rev: hex('4'),
            lineage_depth: 1,
        }
    }

    fn sample_action() -> DatalogOpBrakeEvaluation {
        DatalogOpBrakeEvaluation {
            action_id: "tool.edit_file#01".to_owned(),
            datalog_rule_digest: hex('5'),
            basalt_brake_digest: hex('6'),
            permitted: true,
            brake_triggered: false,
        }
    }

    #[test]
    fn enforced_receipt_with_promoted_and_probated_skills_verifies()
    -> Result<(), OpBrakeGuardError> {
        let promoted = evaluate_skill_cache_probation(
            "skill.rust_fmt",
            hex('7'),
            hex('7'),
            hex('4'),
            hex('4'),
            true,
        )?;
        assert_eq!(promoted.decision, SkillCacheProbationDecision::Promoted);

        let probated = evaluate_skill_cache_probation(
            "skill.cargo_check",
            hex('7'),
            hex('8'),
            hex('0'),
            hex('4'),
            true,
        )?;
        assert_eq!(
            probated.decision,
            SkillCacheProbationDecision::ProbatedSilentShift
        );

        let receipt = build_op_brake_guard_receipt(
            sample_lineage(),
            OpBrakeGuardStatus::Enforced,
            vec![sample_action()],
            vec![promoted, probated],
        )?;
        assert_eq!(receipt.guard_marker, OP_BRAKE_GUARD_ENFORCED_TOKEN);
        assert!(is_canonical_blake3_hex(&receipt.receipt_digest));
        verify_op_brake_guard_receipt(&receipt)?;

        let json = serde_json::to_vec(&receipt).map_err(|_| OpBrakeGuardError::MalformedDocument)?;
        let decoded = decode_and_verify_op_brake_receipt(&json)?;
        assert_eq!(decoded, receipt);
        Ok(())
    }

    #[test]
    fn bypassed_guard_and_denied_actions_fail_closed() -> Result<(), OpBrakeGuardError> {
        let bypassed = build_op_brake_guard_receipt(
            sample_lineage(),
            OpBrakeGuardStatus::Bypassed,
            vec![sample_action()],
            Vec::new(),
        )?;
        assert_eq!(bypassed.guard_marker, OP_BRAKE_GUARD_BYPASSED_TOKEN);
        assert!(matches!(
            verify_op_brake_guard_receipt(&bypassed),
            Err(OpBrakeGuardError::GuardBypassed { .. })
        ));

        let mut tripped = sample_action();
        tripped.brake_triggered = true;
        let tripped_receipt = build_op_brake_guard_receipt(
            sample_lineage(),
            OpBrakeGuardStatus::Enforced,
            vec![tripped],
            Vec::new(),
        )?;
        assert!(matches!(
            verify_op_brake_guard_receipt(&tripped_receipt),
            Err(OpBrakeGuardError::ActionDeniedByOpBrake { .. })
        ));
        Ok(())
    }

    #[test]
    fn unprobated_silent_shift_rejected_skill_and_tampered_digest_fail_closed()
    -> Result<(), OpBrakeGuardError> {
        let unprobated = SkillCacheEntryCheck {
            skill_id: "skill.drifted".to_owned(),
            cached_env_digest: hex('7'),
            observed_env_digest: hex('9'),
            cached_vault_rev: hex('4'),
            observed_vault_rev: hex('4'),
            decision: SkillCacheProbationDecision::Promoted,
        };
        let receipt_unprobated = build_op_brake_guard_receipt(
            sample_lineage(),
            OpBrakeGuardStatus::Enforced,
            vec![sample_action()],
            vec![unprobated],
        )?;
        assert_eq!(
            verify_op_brake_guard_receipt(&receipt_unprobated),
            Err(OpBrakeGuardError::UnprobatedSkillCacheSilentShift {
                skill_id: "skill.drifted".to_owned(),
            })
        );

        let rejected = evaluate_skill_cache_probation(
            "skill.failed_probation",
            hex('7'),
            hex('8'),
            hex('4'),
            hex('4'),
            false,
        )?;
        assert_eq!(rejected.decision, SkillCacheProbationDecision::Rejected);
        let receipt_rejected = build_op_brake_guard_receipt(
            sample_lineage(),
            OpBrakeGuardStatus::Enforced,
            vec![sample_action()],
            vec![rejected],
        )?;
        assert_eq!(
            verify_op_brake_guard_receipt(&receipt_rejected),
            Err(OpBrakeGuardError::SkillCacheRejected {
                skill_id: "skill.failed_probation".to_owned(),
            })
        );

        let mut tampered = build_op_brake_guard_receipt(
            sample_lineage(),
            OpBrakeGuardStatus::Enforced,
            vec![sample_action()],
            Vec::new(),
        )?;
        tampered.receipt_digest = hex('f');
        assert!(matches!(
            verify_op_brake_guard_receipt(&tampered),
            Err(OpBrakeGuardError::ReceiptDigestMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn stdout_marker_parser_is_fail_closed() -> Result<(), OpBrakeGuardError> {
        assert_eq!(
            parse_op_brake_guard_stdout("log line\nOP_BRAKE_GUARD=ENFORCED\n")?,
            OpBrakeGuardStatus::Enforced
        );
        assert_eq!(
            parse_op_brake_guard_stdout("OP_BRAKE_GUARD=BYPASSED\n")?,
            OpBrakeGuardStatus::Bypassed
        );
        assert_eq!(
            parse_op_brake_guard_stdout("no marker here"),
            Err(OpBrakeGuardError::MissingGuardMarker)
        );
        assert_eq!(
            parse_op_brake_guard_stdout("OP_BRAKE_GUARD=ENFORCED\nOP_BRAKE_GUARD=BYPASSED\n"),
            Err(OpBrakeGuardError::ConflictingGuardMarkers)
        );
        Ok(())
    }
}
