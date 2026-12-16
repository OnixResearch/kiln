//! Kiln Aspen adapter boundary binding Molten trace derivations
//! (`mantle.vcs.commit-derivation.v1`) to Basalt policy-rebase audit diffs
//! (`aspen.policy-audit-diff.v1`) with per-vat BLAKE3 early-cutoff reporting
//! and fail-closed verification.
//!
//! Pure FCIS adapter logic: zero ambient network, clock, or filesystem I/O.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Wire schema version matching `mantle.vcs.commit-derivation.v1`.
pub const COMMIT_DERIVATION_SCHEMA_V1: &str = "mantle.vcs.commit-derivation.v1";

/// Execution mode emitted for Molten trace derivations.
pub const MOLTEN_TRACE_DERIVATION_MODE: &str = "hermetic_recipe";

/// Wire schema version matching `aspen.policy-audit-diff.v1`.
pub const ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1: &str = "aspen.policy-audit-diff.v1";

/// Wire schema version for Kiln's combined Aspen policy-rebase verification report.
pub const KILN_ASPEN_POLICY_REBASE_REPORT_SCHEMA_V1: &str = "kiln.aspen.policy-rebase-report.v1";

/// Expected lowercase hexadecimal length of a BLAKE3-256 digest.
const BLAKE3_HEX_LEN: usize = 64;

/// Maximum parent tree digests admitted on a trace derivation binding.
pub const MAX_TRACE_PARENT_TREES: usize = 256;

/// Maximum vats admitted in a single policy-rebase run report.
pub const MAX_REBASE_VATS: usize = 4096;

const COMMIT_DERIVATION_DOMAIN_V1: &str = "mantle.vcs.commit-derivation.v1";
const MOLTEN_TRACE_RECIPE_DOMAIN_V1: &str = "aspen.molten-trace-recipe.v1";
const MOLTEN_TRACE_TOOL_CLOSURE_DOMAIN_V1: &str = "aspen.molten-trace-tool-closure.v1";
const POLICY_AUDIT_DIFF_DOMAIN_V1: &str = "aspen.policy-audit-diff.v1";
const KILN_ASPEN_POLICY_REBASE_REPORT_DOMAIN_V1: &str = "kiln.aspen.policy-rebase-report.v1";

/// Fail-closed verification errors for Kiln's Aspen policy-rebase adapter boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspenPolicyRebaseError {
    /// A digest field was not exactly 64 lowercase hexadecimal characters.
    InvalidDigest { field: String },
    /// A trace derivation carried an unsupported schema version or mode.
    UnsupportedDerivationSchema { schema_version: String, mode: String },
    /// `parent_tree_ids` exceeded limits, contained duplicates, or was unsorted.
    InvalidParentTreeIds,
    /// `recipe_digest`, `tool_closure_digest`, or `derivation_id` failed recomputation.
    DerivationTampered { field: String },
    /// `derivation_v1` and `derivation_v2` did not pin the same initial state, handler profile,
    /// or recorded effect log.
    DerivationPinMismatch { field: String },
    /// Audit receipt schema version did not match `aspen.policy-audit-diff.v1`.
    UnsupportedAuditSchema { version: String },
    /// Audit receipt policy tree hash or effect log hash did not match the bound derivations.
    CrossBindingMismatch { field: String },
    /// Audit receipt summary counts, flip invariants, or canonical BLAKE3 digest failed checks.
    AuditReceiptTampered { reason: String },
    /// A vat identifier was empty/invalid or duplicated across cutoff entries.
    InvalidVatCutoff { vat_id: String, reason: String },
    /// A vat claimed early cutoff despite having an authorization flip in the audit diff.
    EarlyCutoffContradictsAuditFlip { vat_id: String, turn_index: u64 },
    /// Gate rejected unexpected `Allow -> Deny` revocations.
    UnexpectedRevocationFlip { allow_to_deny_count: u64 },
    /// Gate rejected ambient-authority attempts recorded in the audit diff.
    AmbientAuthorityAttemptDetected { denied_count: u64 },
}

impl fmt::Display for AspenPolicyRebaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDigest { field } => {
                write!(f, "invalid BLAKE3 digest for field '{field}'")
            }
            Self::UnsupportedDerivationSchema {
                schema_version,
                mode,
            } => {
                write!(
                    f,
                    "unsupported trace derivation schema '{schema_version}' / mode '{mode}'"
                )
            }
            Self::InvalidParentTreeIds => {
                f.write_str("trace derivation parent_tree_ids must be sorted unique BLAKE3 digests")
            }
            Self::DerivationTampered { field } => {
                write!(f, "trace derivation digest verification failed for '{field}'")
            }
            Self::DerivationPinMismatch { field } => {
                write!(
                    f,
                    "rebased trace derivation changed pinned '{field}' (only policy_tree_hash may change)"
                )
            }
            Self::UnsupportedAuditSchema { version } => {
                write!(f, "unsupported Basalt policy audit diff schema '{version}'")
            }
            Self::CrossBindingMismatch { field } => {
                write!(
                    f,
                    "Basalt audit receipt does not match Aspen trace derivation on '{field}'"
                )
            }
            Self::AuditReceiptTampered { reason } => {
                write!(f, "Basalt audit receipt failed integrity check: {reason}")
            }
            Self::InvalidVatCutoff { vat_id, reason } => {
                write!(f, "invalid vat cutoff entry for '{vat_id}': {reason}")
            }
            Self::EarlyCutoffContradictsAuditFlip { vat_id, turn_index } => {
                write!(
                    f,
                    "vat '{vat_id}' claimed early cutoff but had authorization flip at turn {turn_index}"
                )
            }
            Self::UnexpectedRevocationFlip {
                allow_to_deny_count,
            } => {
                write!(
                    f,
                    "policy rebase gate rejected {allow_to_deny_count} unexpected Allow -> Deny revocation(s)"
                )
            }
            Self::AmbientAuthorityAttemptDetected { denied_count } => {
                write!(
                    f,
                    "policy rebase gate rejected {denied_count} ambient-authority attempt(s)"
                )
            }
        }
    }
}

impl std::error::Error for AspenPolicyRebaseError {}

/// Wire-compatible Molten trace derivation (`mantle.vcs.commit-derivation.v1`) bound at the
/// Kiln Aspen adapter boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspenTraceDerivationBindingV1 {
    pub schema_version: String,
    pub parent_tree_ids: Vec<String>,
    pub mode: String,
    pub initial_state_hash: String,
    pub policy_tree_hash: String,
    pub handler_profile_hash: String,
    pub effect_log_hash: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
    pub derivation_id: String,
}

impl AspenTraceDerivationBindingV1 {
    /// Construct and seal a linear Molten trace derivation binding.
    ///
    /// # Errors
    ///
    /// Returns [`AspenPolicyRebaseError::InvalidDigest`] if any input digest is malformed.
    pub fn new(
        initial_state_hash: impl Into<String>,
        policy_tree_hash: impl Into<String>,
        handler_profile_hash: impl Into<String>,
        effect_log_hash: impl Into<String>,
    ) -> Result<Self, AspenPolicyRebaseError> {
        let initial_state_hash = initial_state_hash.into();
        let policy_tree_hash = policy_tree_hash.into();
        let handler_profile_hash = handler_profile_hash.into();
        let effect_log_hash = effect_log_hash.into();

        validate_blake3_hex("initial_state_hash", &initial_state_hash)?;
        validate_blake3_hex("policy_tree_hash", &policy_tree_hash)?;
        validate_blake3_hex("handler_profile_hash", &handler_profile_hash)?;
        validate_blake3_hex("effect_log_hash", &effect_log_hash)?;

        let parent_tree_ids = vec![initial_state_hash.clone()];
        let recipe_digest = compute_trace_recipe_digest(
            &initial_state_hash,
            &policy_tree_hash,
            &handler_profile_hash,
            &effect_log_hash,
        );
        let tool_closure_digest = compute_tool_closure_digest(&handler_profile_hash);
        let derivation_id = compute_mantle_commit_derivation_id(
            COMMIT_DERIVATION_SCHEMA_V1,
            &parent_tree_ids,
            MOLTEN_TRACE_DERIVATION_MODE,
            &recipe_digest,
            &tool_closure_digest,
        );

        Ok(Self {
            schema_version: COMMIT_DERIVATION_SCHEMA_V1.to_owned(),
            parent_tree_ids,
            mode: MOLTEN_TRACE_DERIVATION_MODE.to_owned(),
            initial_state_hash,
            policy_tree_hash,
            handler_profile_hash,
            effect_log_hash,
            recipe_digest,
            tool_closure_digest,
            derivation_id,
        })
    }

    /// Rebase this derivation onto `new_policy_tree_hash`, keeping initial state, handler profile,
    /// and recorded effect log pinned.
    ///
    /// # Errors
    ///
    /// Returns [`AspenPolicyRebaseError`] if this derivation or `new_policy_tree_hash` is invalid.
    pub fn rebased_policy(
        &self,
        new_policy_tree_hash: impl Into<String>,
    ) -> Result<Self, AspenPolicyRebaseError> {
        self.validate()?;
        Self::new(
            self.initial_state_hash.clone(),
            new_policy_tree_hash,
            self.handler_profile_hash.clone(),
            self.effect_log_hash.clone(),
        )
    }

    /// Verify schema, parent ordering, digests, and canonical `derivation_id` fail-closed.
    ///
    /// # Errors
    ///
    /// Returns [`AspenPolicyRebaseError`] on any schema drift, malformed digest, or tampering.
    pub fn validate(&self) -> Result<(), AspenPolicyRebaseError> {
        if self.schema_version != COMMIT_DERIVATION_SCHEMA_V1
            || self.mode != MOLTEN_TRACE_DERIVATION_MODE
        {
            return Err(AspenPolicyRebaseError::UnsupportedDerivationSchema {
                schema_version: self.schema_version.clone(),
                mode: self.mode.clone(),
            });
        }
        validate_parent_tree_ids(&self.parent_tree_ids)?;
        validate_blake3_hex("initial_state_hash", &self.initial_state_hash)?;
        validate_blake3_hex("policy_tree_hash", &self.policy_tree_hash)?;
        validate_blake3_hex("handler_profile_hash", &self.handler_profile_hash)?;
        validate_blake3_hex("effect_log_hash", &self.effect_log_hash)?;
        validate_blake3_hex("recipe_digest", &self.recipe_digest)?;
        validate_blake3_hex("tool_closure_digest", &self.tool_closure_digest)?;
        validate_blake3_hex("derivation_id", &self.derivation_id)?;

        let expected_recipe = compute_trace_recipe_digest(
            &self.initial_state_hash,
            &self.policy_tree_hash,
            &self.handler_profile_hash,
            &self.effect_log_hash,
        );
        if self.recipe_digest != expected_recipe {
            return Err(AspenPolicyRebaseError::DerivationTampered {
                field: "recipe_digest".to_owned(),
            });
        }

        let expected_tool = compute_tool_closure_digest(&self.handler_profile_hash);
        if self.tool_closure_digest != expected_tool {
            return Err(AspenPolicyRebaseError::DerivationTampered {
                field: "tool_closure_digest".to_owned(),
            });
        }

        let expected_id = compute_mantle_commit_derivation_id(
            &self.schema_version,
            &self.parent_tree_ids,
            &self.mode,
            &self.recipe_digest,
            &self.tool_closure_digest,
        );
        if self.derivation_id != expected_id {
            return Err(AspenPolicyRebaseError::DerivationTampered {
                field: "derivation_id".to_owned(),
            });
        }

        Ok(())
    }
}

/// Wire-compatible authorization outcome mirroring `basalt::policy_rebase::AuthzOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BasaltAuthzOutcome {
    Allow,
    Deny,
}

impl BasaltAuthzOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

/// Wire-compatible denial category mirroring `basalt::policy_rebase::DenialCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BasaltDenialCategory {
    AmbientAuthorityMissingUcan,
    RevokedUcan,
    UnknownContract,
    UnrecognizedCapability,
    ResourceOutOfScope,
    AttenuationViolation,
    PolicyDenied,
}

impl BasaltDenialCategory {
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

/// Wire-compatible turn flip mirroring `aspen.policy-audit-diff.v1` `PolicyTurnFlip`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasaltPolicyTurnFlipBinding {
    pub turn_index: u64,
    pub actor_vat_id: String,
    pub capability_action: String,
    pub ucan_attenuation_chain: Vec<String>,
    pub outcome_v1: BasaltAuthzOutcome,
    pub outcome_v2: BasaltAuthzOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denial_reason_v1: Option<BasaltDenialCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denial_reason_v2: Option<BasaltDenialCategory>,
    pub state_hash_v1: String,
    pub state_hash_v2: String,
}

/// Wire-compatible Basalt `aspen.policy-audit-diff.v1` receipt verified by Kiln's Aspen adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasaltAuditReceiptBindingV1 {
    pub schema_version: String,
    pub policy_v1_tree_hash: String,
    pub policy_v2_tree_hash: String,
    pub effect_log_hash: String,
    pub total_turns: u64,
    pub allow_to_deny_count: u64,
    pub deny_to_allow_count: u64,
    pub ambient_authority_denied_count: u64,
    pub revoked_ucan_denied_count: u64,
    pub final_state_hash_v1: String,
    pub final_state_hash_v2: String,
    pub flips: Vec<BasaltPolicyTurnFlipBinding>,
    pub receipt_digest: String,
}

impl BasaltAuditReceiptBindingV1 {
    /// Compute the canonical `aspen.policy-audit-diff.v1` BLAKE3 digest for this receipt.
    #[must_use]
    pub fn compute_digest(&self) -> String {
        compute_audit_receipt_digest(self)
    }

    /// Seal `receipt_digest` in place.
    pub fn seal(&mut self) {
        self.receipt_digest = self.compute_digest();
    }

    /// Verify schema, digests, flip invariants, summary counts, and canonical `receipt_digest`.
    ///
    /// # Errors
    ///
    /// Returns [`AspenPolicyRebaseError`] on any schema drift, count mismatch, or tampering.
    pub fn verify(&self) -> Result<(), AspenPolicyRebaseError> {
        if self.schema_version != ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1 {
            return Err(AspenPolicyRebaseError::UnsupportedAuditSchema {
                version: self.schema_version.clone(),
            });
        }
        validate_blake3_hex("policy_v1_tree_hash", &self.policy_v1_tree_hash)?;
        validate_blake3_hex("policy_v2_tree_hash", &self.policy_v2_tree_hash)?;
        validate_blake3_hex("effect_log_hash", &self.effect_log_hash)?;
        validate_blake3_hex("final_state_hash_v1", &self.final_state_hash_v1)?;
        validate_blake3_hex("final_state_hash_v2", &self.final_state_hash_v2)?;
        validate_blake3_hex("receipt_digest", &self.receipt_digest)?;

        let mut allow_to_deny = 0_u64;
        let mut deny_to_allow = 0_u64;
        let mut previous_turn: Option<u64> = None;
        for flip in &self.flips {
            if previous_turn.is_some_and(|prev| flip.turn_index <= prev) {
                return Err(AspenPolicyRebaseError::AuditReceiptTampered {
                    reason: "non-monotonic flip turn_index".to_owned(),
                });
            }
            previous_turn = Some(flip.turn_index);
            if flip.outcome_v1 == flip.outcome_v2 {
                return Err(AspenPolicyRebaseError::AuditReceiptTampered {
                    reason: "flip has identical outcome_v1 and outcome_v2".to_owned(),
                });
            }
            validate_blake3_hex("flip.state_hash_v1", &flip.state_hash_v1)?;
            validate_blake3_hex("flip.state_hash_v2", &flip.state_hash_v2)?;
            match (flip.outcome_v1, flip.outcome_v2) {
                (BasaltAuthzOutcome::Allow, BasaltAuthzOutcome::Deny) => {
                    allow_to_deny = allow_to_deny.saturating_add(1);
                }
                (BasaltAuthzOutcome::Deny, BasaltAuthzOutcome::Allow) => {
                    deny_to_allow = deny_to_allow.saturating_add(1);
                }
                _ => {}
            }
        }

        if allow_to_deny != self.allow_to_deny_count {
            return Err(AspenPolicyRebaseError::AuditReceiptTampered {
                reason: "allow_to_deny_count disagrees with flips".to_owned(),
            });
        }
        if deny_to_allow != self.deny_to_allow_count {
            return Err(AspenPolicyRebaseError::AuditReceiptTampered {
                reason: "deny_to_allow_count disagrees with flips".to_owned(),
            });
        }
        let flip_count = u64::try_from(self.flips.len()).unwrap_or(u64::MAX);
        if flip_count > self.total_turns {
            return Err(AspenPolicyRebaseError::AuditReceiptTampered {
                reason: "flip count exceeds total_turns".to_owned(),
            });
        }

        let recomputed = self.compute_digest();
        if self.receipt_digest != recomputed {
            return Err(AspenPolicyRebaseError::AuditReceiptTampered {
                reason: "receipt_digest mismatch".to_owned(),
            });
        }

        Ok(())
    }
}

/// Per-vat capability-surface comparison input for early-cutoff verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspenVatCutoffEntry {
    pub vat_id: String,
    pub old_surface_digest: Option<String>,
    pub new_surface_digest: String,
    pub reused_final_state_hash: Option<String>,
}

/// Fail-closed gate policy for binding an Aspen policy-rebase run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AspenPolicyRebaseGatePolicy {
    /// When `false` (default), any `Allow -> Deny` revocation flip fails closed.
    pub allow_revocations: bool,
    /// When `false` (default), any ambient-authority denial fails closed.
    pub allow_ambient_authority_attempts: bool,
}

/// Sealed Kiln report binding Molten trace derivations, per-vat early cutoff, and Basalt audit diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspenPolicyRebaseRunReportV1 {
    pub schema_version: String,
    pub derivation_v1_id: String,
    pub derivation_v2_id: String,
    pub policy_v1_tree_hash: String,
    pub policy_v2_tree_hash: String,
    pub initial_state_hash: String,
    pub effect_log_hash: String,
    pub audit_receipt_digest: String,
    pub early_cutoff_vats: Vec<String>,
    pub replayed_vats: Vec<String>,
    pub allow_to_deny_count: u64,
    pub deny_to_allow_count: u64,
    pub report_digest: String,
}

/// Bind and verify a Molten policy-rebase derivation pair (`derivation_v1 -> derivation_v2`)
/// against per-vat capability-surface cutoffs and a Basalt `aspen.policy-audit-diff.v1` receipt.
///
/// # Errors
///
/// Fails closed on tampered derivations, mismatched pinned hashes, tampered or mismatched audit
/// receipts, contradictory early-cutoff claims, unexpected revocations, or ambient authority.
pub fn bind_and_verify_policy_rebase(
    derivation_v1: &AspenTraceDerivationBindingV1,
    derivation_v2: &AspenTraceDerivationBindingV1,
    vat_cutoffs: &[AspenVatCutoffEntry],
    audit_receipt: &BasaltAuditReceiptBindingV1,
    gate: AspenPolicyRebaseGatePolicy,
) -> Result<AspenPolicyRebaseRunReportV1, AspenPolicyRebaseError> {
    derivation_v1.validate()?;
    derivation_v2.validate()?;

    if derivation_v1.initial_state_hash != derivation_v2.initial_state_hash {
        return Err(AspenPolicyRebaseError::DerivationPinMismatch {
            field: "initial_state_hash".to_owned(),
        });
    }
    if derivation_v1.handler_profile_hash != derivation_v2.handler_profile_hash {
        return Err(AspenPolicyRebaseError::DerivationPinMismatch {
            field: "handler_profile_hash".to_owned(),
        });
    }
    if derivation_v1.effect_log_hash != derivation_v2.effect_log_hash {
        return Err(AspenPolicyRebaseError::DerivationPinMismatch {
            field: "effect_log_hash".to_owned(),
        });
    }

    audit_receipt.verify()?;

    if audit_receipt.policy_v1_tree_hash != derivation_v1.policy_tree_hash {
        return Err(AspenPolicyRebaseError::CrossBindingMismatch {
            field: "policy_v1_tree_hash".to_owned(),
        });
    }
    if audit_receipt.policy_v2_tree_hash != derivation_v2.policy_tree_hash {
        return Err(AspenPolicyRebaseError::CrossBindingMismatch {
            field: "policy_v2_tree_hash".to_owned(),
        });
    }
    if audit_receipt.effect_log_hash != derivation_v1.effect_log_hash {
        return Err(AspenPolicyRebaseError::CrossBindingMismatch {
            field: "effect_log_hash".to_owned(),
        });
    }

    if vat_cutoffs.len() > MAX_REBASE_VATS {
        return Err(AspenPolicyRebaseError::InvalidVatCutoff {
            vat_id: "<batch>".to_owned(),
            reason: format!("vat cutoff count exceeds maximum {MAX_REBASE_VATS}"),
        });
    }

    let mut seen_vats = BTreeSet::new();
    let mut early_cutoff_set = BTreeSet::new();
    let mut replayed_set = BTreeSet::new();

    for entry in vat_cutoffs {
        if entry.vat_id.is_empty()
            || !entry.vat_id.is_ascii()
            || entry.vat_id.trim() != entry.vat_id
            || entry.vat_id.bytes().any(|b| b.is_ascii_control())
        {
            return Err(AspenPolicyRebaseError::InvalidVatCutoff {
                vat_id: entry.vat_id.clone(),
                reason: "vat_id must be non-empty trimmed ASCII".to_owned(),
            });
        }
        if !seen_vats.insert(entry.vat_id.as_str()) {
            return Err(AspenPolicyRebaseError::InvalidVatCutoff {
                vat_id: entry.vat_id.clone(),
                reason: "duplicate vat_id".to_owned(),
            });
        }
        validate_blake3_hex("new_surface_digest", &entry.new_surface_digest)?;
        if let Some(old_digest) = &entry.old_surface_digest {
            validate_blake3_hex("old_surface_digest", old_digest)?;
        }

        let surface_unchanged = entry
            .old_surface_digest
            .as_deref()
            .is_some_and(|old| old == entry.new_surface_digest);

        if surface_unchanged {
            let Some(reused) = &entry.reused_final_state_hash else {
                return Err(AspenPolicyRebaseError::InvalidVatCutoff {
                    vat_id: entry.vat_id.clone(),
                    reason: "early cutoff vat must pin reused_final_state_hash".to_owned(),
                });
            };
            validate_blake3_hex("reused_final_state_hash", reused)?;
            if let Some(flip) = audit_receipt
                .flips
                .iter()
                .find(|flip| flip.actor_vat_id == entry.vat_id)
            {
                return Err(AspenPolicyRebaseError::EarlyCutoffContradictsAuditFlip {
                    vat_id: entry.vat_id.clone(),
                    turn_index: flip.turn_index,
                });
            }
            early_cutoff_set.insert(entry.vat_id.clone());
        } else {
            replayed_set.insert(entry.vat_id.clone());
        }
    }

    if !gate.allow_ambient_authority_attempts && audit_receipt.ambient_authority_denied_count > 0 {
        return Err(AspenPolicyRebaseError::AmbientAuthorityAttemptDetected {
            denied_count: audit_receipt.ambient_authority_denied_count,
        });
    }
    if !gate.allow_revocations && audit_receipt.allow_to_deny_count > 0 {
        return Err(AspenPolicyRebaseError::UnexpectedRevocationFlip {
            allow_to_deny_count: audit_receipt.allow_to_deny_count,
        });
    }

    let early_cutoff_vats: Vec<String> = early_cutoff_set.into_iter().collect();
    let replayed_vats: Vec<String> = replayed_set.into_iter().collect();

    let mut report = AspenPolicyRebaseRunReportV1 {
        schema_version: KILN_ASPEN_POLICY_REBASE_REPORT_SCHEMA_V1.to_owned(),
        derivation_v1_id: derivation_v1.derivation_id.clone(),
        derivation_v2_id: derivation_v2.derivation_id.clone(),
        policy_v1_tree_hash: derivation_v1.policy_tree_hash.clone(),
        policy_v2_tree_hash: derivation_v2.policy_tree_hash.clone(),
        initial_state_hash: derivation_v1.initial_state_hash.clone(),
        effect_log_hash: derivation_v1.effect_log_hash.clone(),
        audit_receipt_digest: audit_receipt.receipt_digest.clone(),
        early_cutoff_vats,
        replayed_vats,
        allow_to_deny_count: audit_receipt.allow_to_deny_count,
        deny_to_allow_count: audit_receipt.deny_to_allow_count,
        report_digest: String::new(),
    };
    report.report_digest = compute_run_report_digest(&report);
    Ok(report)
}

fn validate_blake3_hex(field: &str, value: &str) -> Result<(), AspenPolicyRebaseError> {
    let valid = value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if valid {
        Ok(())
    } else {
        Err(AspenPolicyRebaseError::InvalidDigest {
            field: field.to_owned(),
        })
    }
}

fn validate_parent_tree_ids(parent_tree_ids: &[String]) -> Result<(), AspenPolicyRebaseError> {
    if parent_tree_ids.len() > MAX_TRACE_PARENT_TREES {
        return Err(AspenPolicyRebaseError::InvalidParentTreeIds);
    }
    let mut previous: Option<&str> = None;
    for parent in parent_tree_ids {
        validate_blake3_hex("parent_tree_ids", parent)?;
        if previous.is_some_and(|prev| prev >= parent.as_str()) {
            return Err(AspenPolicyRebaseError::InvalidParentTreeIds);
        }
        previous = Some(parent.as_str());
    }
    Ok(())
}

fn compute_trace_recipe_digest(
    initial_state_hash: &str,
    policy_tree_hash: &str,
    handler_profile_hash: &str,
    effect_log_hash: &str,
) -> String {
    let mut frame = CanonicalFrame::new(MOLTEN_TRACE_RECIPE_DOMAIN_V1);
    frame.text("initial_state_hash", initial_state_hash);
    frame.text("policy_tree_hash", policy_tree_hash);
    frame.text("handler_profile_hash", handler_profile_hash);
    frame.text("effect_log_hash", effect_log_hash);
    frame.finish_hex()
}

fn compute_tool_closure_digest(handler_profile_hash: &str) -> String {
    let mut frame = CanonicalFrame::new(MOLTEN_TRACE_TOOL_CLOSURE_DOMAIN_V1);
    frame.text("handler_profile_hash", handler_profile_hash);
    frame.finish_hex()
}

fn compute_mantle_commit_derivation_id(
    schema_version: &str,
    parent_tree_ids: &[String],
    mode: &str,
    recipe_digest: &str,
    tool_closure_digest: &str,
) -> String {
    let mut frame = CanonicalFrame::new(COMMIT_DERIVATION_DOMAIN_V1);
    frame.text("schema_version", schema_version);
    frame.count("parent_tree_id_count", parent_tree_ids.len());
    for parent in parent_tree_ids {
        frame.text("parent_tree_id", parent);
    }
    frame.text("mode", mode);
    frame.text("recipe_digest", recipe_digest);
    frame.text("tool_closure_digest", tool_closure_digest);
    frame.bytes("has_fod_provenance", &[0]);
    frame.finish_hex()
}

fn compute_audit_receipt_digest(receipt: &BasaltAuditReceiptBindingV1) -> String {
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
            flip.denial_reason_v1
                .map_or("none", BasaltDenialCategory::as_str),
        );
        frame.text(
            "denial_reason_v2",
            flip.denial_reason_v2
                .map_or("none", BasaltDenialCategory::as_str),
        );
        frame.text("state_hash_v1", &flip.state_hash_v1);
        frame.text("state_hash_v2", &flip.state_hash_v2);
    }
    frame.finish_hex()
}

fn compute_run_report_digest(report: &AspenPolicyRebaseRunReportV1) -> String {
    let mut frame = CanonicalFrame::new(KILN_ASPEN_POLICY_REBASE_REPORT_DOMAIN_V1);
    frame.text("schema_version", &report.schema_version);
    frame.text("derivation_v1_id", &report.derivation_v1_id);
    frame.text("derivation_v2_id", &report.derivation_v2_id);
    frame.text("policy_v1_tree_hash", &report.policy_v1_tree_hash);
    frame.text("policy_v2_tree_hash", &report.policy_v2_tree_hash);
    frame.text("initial_state_hash", &report.initial_state_hash);
    frame.text("effect_log_hash", &report.effect_log_hash);
    frame.text("audit_receipt_digest", &report.audit_receipt_digest);
    frame.count("early_cutoff_vat_count", report.early_cutoff_vats.len());
    for vat in &report.early_cutoff_vats {
        frame.text("early_cutoff_vat", vat);
    }
    frame.count("replayed_vat_count", report.replayed_vats.len());
    for vat in &report.replayed_vats {
        frame.text("replayed_vat", vat);
    }
    frame.u64_le("allow_to_deny_count", report.allow_to_deny_count);
    frame.u64_le("deny_to_allow_count", report.deny_to_allow_count);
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

    fn sample_derivations()
    -> Result<(AspenTraceDerivationBindingV1, AspenTraceDerivationBindingV1), AspenPolicyRebaseError>
    {
        let drv_v1 = AspenTraceDerivationBindingV1::new(
            hash_of("initial-world-state"),
            hash_of("policy-v1"),
            hash_of("handler-profile"),
            hash_of("recorded-effect-log"),
        )?;
        let drv_v2 = drv_v1.rebased_policy(hash_of("policy-v2"))?;
        Ok((drv_v1, drv_v2))
    }

    fn sealed_receipt(
        drv_v1: &AspenTraceDerivationBindingV1,
        drv_v2: &AspenTraceDerivationBindingV1,
        flips: Vec<BasaltPolicyTurnFlipBinding>,
        ambient_denied: u64,
        revoked_denied: u64,
    ) -> BasaltAuditReceiptBindingV1 {
        let allow_to_deny_count = u64::try_from(
            flips
                .iter()
                .filter(|f| {
                    f.outcome_v1 == BasaltAuthzOutcome::Allow
                        && f.outcome_v2 == BasaltAuthzOutcome::Deny
                })
                .count(),
        )
        .unwrap_or(0);
        let deny_to_allow_count = u64::try_from(
            flips
                .iter()
                .filter(|f| {
                    f.outcome_v1 == BasaltAuthzOutcome::Deny
                        && f.outcome_v2 == BasaltAuthzOutcome::Allow
                })
                .count(),
        )
        .unwrap_or(0);
        let final_v1 = hash_of("final-v1");
        let final_v2 = if flips.is_empty() {
            final_v1.clone()
        } else {
            hash_of("final-v2-diverged")
        };

        let mut receipt = BasaltAuditReceiptBindingV1 {
            schema_version: ASPEN_POLICY_AUDIT_DIFF_SCHEMA_V1.to_owned(),
            policy_v1_tree_hash: drv_v1.policy_tree_hash.clone(),
            policy_v2_tree_hash: drv_v2.policy_tree_hash.clone(),
            effect_log_hash: drv_v1.effect_log_hash.clone(),
            total_turns: 4,
            allow_to_deny_count,
            deny_to_allow_count,
            ambient_authority_denied_count: ambient_denied,
            revoked_ucan_denied_count: revoked_denied,
            final_state_hash_v1: final_v1,
            final_state_hash_v2: final_v2,
            flips,
            receipt_digest: String::new(),
        };
        receipt.seal();
        receipt
    }

    // r[verify derive.aspen.early_cutoff]
    // r[verify derive.aspen.policy_rebase]
    #[test]
    fn clean_early_cutoff_policy_update_verifies_and_reports_selective_replay()
    -> Result<(), AspenPolicyRebaseError> {
        let (drv_v1, drv_v2) = sample_derivations()?;
        let receipt = sealed_receipt(&drv_v1, &drv_v2, Vec::new(), 0, 0);

        let cutoffs = vec![
            AspenVatCutoffEntry {
                vat_id: "vat-alpha".to_owned(),
                old_surface_digest: Some(hash_of("surface-alpha")),
                new_surface_digest: hash_of("surface-alpha"),
                reused_final_state_hash: Some(hash_of("alpha-final-v1")),
            },
            AspenVatCutoffEntry {
                vat_id: "vat-beta".to_owned(),
                old_surface_digest: Some(hash_of("surface-beta-v1")),
                new_surface_digest: hash_of("surface-beta-v2"),
                reused_final_state_hash: None,
            },
        ];

        let report = bind_and_verify_policy_rebase(
            &drv_v1,
            &drv_v2,
            &cutoffs,
            &receipt,
            AspenPolicyRebaseGatePolicy::default(),
        )?;
        assert_eq!(
            report.schema_version,
            KILN_ASPEN_POLICY_REBASE_REPORT_SCHEMA_V1
        );
        assert_eq!(report.early_cutoff_vats, vec!["vat-alpha"]);
        assert_eq!(report.replayed_vats, vec!["vat-beta"]);
        assert_eq!(report.allow_to_deny_count, 0);
        assert_eq!(report.deny_to_allow_count, 0);
        assert_ne!(report.derivation_v1_id, report.derivation_v2_id);
        Ok(())
    }

    // r[verify derive.aspen.policy_rebase]
    // r[verify derive.aspen.fail_closed]
    #[test]
    fn revoked_ucan_audit_diff_blocks_strict_gate_and_rejects_false_early_cutoff()
    -> Result<(), AspenPolicyRebaseError> {
        let (drv_v1, drv_v2) = sample_derivations()?;
        let flip = BasaltPolicyTurnFlipBinding {
            turn_index: 2,
            actor_vat_id: "vat-beta".to_owned(),
            capability_action: "document/write".to_owned(),
            ucan_attenuation_chain: vec!["cid-root-001".to_owned(), "cid-leaf-002".to_owned()],
            outcome_v1: BasaltAuthzOutcome::Allow,
            outcome_v2: BasaltAuthzOutcome::Deny,
            denial_reason_v1: None,
            denial_reason_v2: Some(BasaltDenialCategory::RevokedUcan),
            state_hash_v1: hash_of("turn-2-v1"),
            state_hash_v2: hash_of("turn-2-v2-denied"),
        };
        let receipt = sealed_receipt(&drv_v1, &drv_v2, vec![flip], 0, 1);

        let valid_cutoffs = vec![
            AspenVatCutoffEntry {
                vat_id: "vat-alpha".to_owned(),
                old_surface_digest: Some(hash_of("surface-alpha")),
                new_surface_digest: hash_of("surface-alpha"),
                reused_final_state_hash: Some(hash_of("alpha-final-v1")),
            },
            AspenVatCutoffEntry {
                vat_id: "vat-beta".to_owned(),
                old_surface_digest: Some(hash_of("surface-beta-v1")),
                new_surface_digest: hash_of("surface-beta-v2-revoked"),
                reused_final_state_hash: None,
            },
        ];

        // Default strict gate fails closed on unexpected Allow -> Deny revocation.
        let strict_err = bind_and_verify_policy_rebase(
            &drv_v1,
            &drv_v2,
            &valid_cutoffs,
            &receipt,
            AspenPolicyRebaseGatePolicy::default(),
        );
        assert_eq!(
            strict_err,
            Err(AspenPolicyRebaseError::UnexpectedRevocationFlip {
                allow_to_deny_count: 1,
            })
        );

        // Audit mode explicitly admitting revocations succeeds with full flip accounting.
        let audit_report = bind_and_verify_policy_rebase(
            &drv_v1,
            &drv_v2,
            &valid_cutoffs,
            &receipt,
            AspenPolicyRebaseGatePolicy {
                allow_revocations: true,
                allow_ambient_authority_attempts: false,
            },
        )?;
        assert_eq!(audit_report.allow_to_deny_count, 1);
        assert_eq!(audit_report.replayed_vats, vec!["vat-beta"]);

        // False early cutoff claim for vat-beta (which actually flipped) fails closed!
        let bogus_cutoffs = vec![AspenVatCutoffEntry {
            vat_id: "vat-beta".to_owned(),
            old_surface_digest: Some(hash_of("surface-beta-same")),
            new_surface_digest: hash_of("surface-beta-same"),
            reused_final_state_hash: Some(hash_of("beta-final-v1")),
        }];
        let contradiction = bind_and_verify_policy_rebase(
            &drv_v1,
            &drv_v2,
            &bogus_cutoffs,
            &receipt,
            AspenPolicyRebaseGatePolicy {
                allow_revocations: true,
                allow_ambient_authority_attempts: false,
            },
        );
        assert_eq!(
            contradiction,
            Err(AspenPolicyRebaseError::EarlyCutoffContradictsAuditFlip {
                vat_id: "vat-beta".to_owned(),
                turn_index: 2,
            })
        );
        Ok(())
    }

    // r[verify derive.aspen.fail_closed]
    #[test]
    fn ambient_authority_and_tampered_receipt_or_derivation_fail_closed()
    -> Result<(), AspenPolicyRebaseError> {
        let (drv_v1, drv_v2) = sample_derivations()?;

        // Ambient-authority attempt fails closed.
        let ambient_receipt = sealed_receipt(&drv_v1, &drv_v2, Vec::new(), 1, 0);
        assert_eq!(
            bind_and_verify_policy_rebase(
                &drv_v1,
                &drv_v2,
                &[],
                &ambient_receipt,
                AspenPolicyRebaseGatePolicy::default(),
            ),
            Err(AspenPolicyRebaseError::AmbientAuthorityAttemptDetected { denied_count: 1 })
        );

        // Tampered receipt digest fails closed.
        let mut tampered_receipt = sealed_receipt(&drv_v1, &drv_v2, Vec::new(), 0, 0);
        tampered_receipt.receipt_digest = hash_of("tampered-receipt");
        assert!(matches!(
            bind_and_verify_policy_rebase(
                &drv_v1,
                &drv_v2,
                &[],
                &tampered_receipt,
                AspenPolicyRebaseGatePolicy::default(),
            ),
            Err(AspenPolicyRebaseError::AuditReceiptTampered { .. })
        ));

        // Tampered derivation_id fails closed.
        let mut tampered_drv = drv_v2.clone();
        tampered_drv.derivation_id = hash_of("tampered-drv");
        let clean_receipt = sealed_receipt(&drv_v1, &drv_v2, Vec::new(), 0, 0);
        assert_eq!(
            bind_and_verify_policy_rebase(
                &drv_v1,
                &tampered_drv,
                &[],
                &clean_receipt,
                AspenPolicyRebaseGatePolicy::default(),
            ),
            Err(AspenPolicyRebaseError::DerivationTampered {
                field: "derivation_id".to_owned(),
            })
        );

        // Swapped effect_log_hash between drv_v1 and drv_v2 fails closed.
        let swapped_effect_drv = AspenTraceDerivationBindingV1::new(
            drv_v1.initial_state_hash.clone(),
            drv_v2.policy_tree_hash.clone(),
            drv_v1.handler_profile_hash.clone(),
            hash_of("different-effect-log"),
        )?;
        assert_eq!(
            bind_and_verify_policy_rebase(
                &drv_v1,
                &swapped_effect_drv,
                &[],
                &clean_receipt,
                AspenPolicyRebaseGatePolicy::default(),
            ),
            Err(AspenPolicyRebaseError::DerivationPinMismatch {
                field: "effect_log_hash".to_owned(),
            })
        );
        Ok(())
    }
}
