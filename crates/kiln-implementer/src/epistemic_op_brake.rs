//! Derive-the-World Wave 13: Attach Mneme counterfactual blast-radius
//! (`EpistemicDiffReceiptV1`) and Animus dynamic Datalog op-brake
//! (`OP_BRAKE_GUARD=ENFORCED`) receipts onto Kiln autonomous agent attempts.
//!
//! All DTOs and canonical length-framed BLAKE3 digest computations mirror
//! `mneme-cli::epistemic_diff` and `kiln-adapter-animus::op_brake_guard`
//! field-for-field with `#[serde(deny_unknown_fields)]` so Kiln independently
//! verifies every receipt with zero extra crate dependencies.

use std::collections::BTreeSet;
use std::fmt;

use kiln_ci_core::replay_train::is_canonical_blake3_hex;
use kiln_impl_core::ImplementationAttempt;
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

/// Schema identifier for Mneme head-rev standing projections.
pub const HEAD_REV_STANDING_PROJECTION_SCHEMA: &str = "mneme.head-rev-standing-projection.v1";
/// Schema identifier for Mneme epistemic diff receipts.
pub const EPISTEMIC_DIFF_RECEIPT_SCHEMA: &str = "mneme.epistemic-diff-receipt.v1";
/// Schema identifier for deterministic Tile workspace replay receipts.
pub const TILE_WORKSPACE_REPLAY_RECEIPT_SCHEMA: &str = "tile.workspace-replay-receipt.v1";
/// Pinned Tile digest contract revision (`fe95c427`).
pub const TILE_DIGEST_CONTRACT_REV: &str = "fe95c427";
/// Schema identifier for Animus dynamic Datalog op-brake guard receipts.
pub const OP_BRAKE_RECEIPT_SCHEMA: &str = "animus.op-brake-guard-receipt.v1";
/// Schema identifier for the sealed Kiln attempt attachment binding both receipts.
pub const ATTEMPT_EPISTEMIC_OP_BRAKE_SCHEMA: &str = "kiln.attempt.epistemic-op-brake.v1";

/// Exact marker emitted when Animus dynamic Datalog op-brakes are enforced.
pub const OP_BRAKE_GUARD_ENFORCED_TOKEN: &str = "OP_BRAKE_GUARD=ENFORCED";
/// Exact marker emitted when Animus dynamic Datalog op-brakes are bypassed.
pub const OP_BRAKE_GUARD_BYPASSED_TOKEN: &str = "OP_BRAKE_GUARD=BYPASSED";

/// Domain tags matching `mneme-cli::epistemic_diff` and `kiln-adapter-animus::op_brake_guard`.
pub const HEAD_REV_PROJECTION_DOMAIN: &str = "mneme.wave13.head-rev-projection.v1";
pub const COUNTERFACTUAL_BLAST_RADIUS_DOMAIN: &str = "mneme.wave13.counterfactual-blast-radius.v1";
pub const EPISTEMIC_DIFF_DOMAIN: &str = "mneme.wave13.epistemic-diff.v1";
pub const TILE_REPLAY_DOMAIN: &str = "tile.wave13.workspace-replay.v1";
pub const OP_BRAKE_RECEIPT_DOMAIN: &str = "animus.wave13.op-brake-guard.v1";
/// Domain tag separating sealed Kiln attempt attachment BLAKE3 digests.
pub const ATTEMPT_EPISTEMIC_OP_BRAKE_DOMAIN: &str = "kiln.wave13.attempt-epistemic-op-brake.v1";

pub const MAX_STANDING_VIEW_RECORDS: usize = 4_096;
pub const MAX_RECALL_INDEX_RECORDS: usize = 4_096;
pub const MAX_PURGED_TOMBSTONES: usize = 4_096;
pub const MAX_BLAST_RADIUS_AFFECTED: usize = 2_048;
pub const MAX_WHY_NOT_WITNESSES: usize = 512;
pub const MAX_TIMELAPSE_STEPS: usize = 256;
pub const MAX_PLATONIC_SPARKS: usize = 512;
pub const MAX_TILE_RESIZE_EVENTS: usize = 4_096;
pub const MAX_EVALUATED_ACTIONS: usize = 256;
pub const MAX_SKILL_CACHE_CHECKS: usize = 256;
pub const MAX_LINEAGE_DEPTH: u32 = 64;
pub const MAX_RECEIPT_JSON_BYTES: usize = 524_288;

/// Enforcement verdict of Animus's dynamic Datalog op-brake guard.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OpBrakeGuardStatus {
    Enforced,
    Bypassed,
}

impl OpBrakeGuardStatus {
    #[must_use]
    pub const fn as_marker(self) -> &'static str {
        match self {
            Self::Enforced => OP_BRAKE_GUARD_ENFORCED_TOKEN,
            Self::Bypassed => OP_BRAKE_GUARD_BYPASSED_TOKEN,
        }
    }
}

/// Guarded skill-cache silent-shift probation outcome.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillCacheProbationDecision {
    Promoted,
    ProbatedSilentShift,
    Rejected,
}

impl SkillCacheProbationDecision {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Promoted => "promoted",
            Self::ProbatedSilentShift => "probated_silent_shift",
            Self::Rejected => "rejected",
        }
    }
}

/// Classification of a read-only Vein Platonic spark exported by Mneme.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatonicSparkKind {
    SeamCluster,
    TypeShapeCluster,
    ProofTransferGap,
    BugContagionSpark,
    TheoryCodeResonance,
}

impl PlatonicSparkKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SeamCluster => "seam_cluster",
            Self::TypeShapeCluster => "type_shape_cluster",
            Self::ProofTransferGap => "proof_transfer_gap",
            Self::BugContagionSpark => "bug_contagion_spark",
            Self::TheoryCodeResonance => "theory_code_resonance",
        }
    }
}

/// Wire mirror of `mneme_cli::epistemic_diff::HeadRevStandingProjectionV1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadRevStandingProjectionV1 {
    pub schema: String,
    pub vault_scope: String,
    pub head_rev: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_rev: Option<String>,
    pub writer_version: u32,
    pub reader_version: u32,
    pub datalog_view_rev: String,
    pub recall_index_rev: String,
    pub active_standing_view_ids: Vec<String>,
    pub active_recall_index_ids: Vec<String>,
    pub purged_tombstone_ids: Vec<String>,
    pub physical_purge_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub molten_ucan_fence_digest: Option<String>,
    pub projection_digest: String,
}

/// Wire mirror of `mneme_cli::epistemic_diff::WhyNotAbsenceWitness`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WhyNotAbsenceWitness {
    pub predicate: String,
    pub ground_terms: Vec<String>,
    pub missing_premises: Vec<String>,
    pub undefeated_defeaters: Vec<String>,
}

/// Wire mirror of `mneme_cli::epistemic_diff::EpistemicTimelapsePoint`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpistemicTimelapsePoint {
    pub sequence: u64,
    pub revision_blake3: String,
    pub accepted_count: u64,
    pub disputed_count: u64,
    pub retracted_count: u64,
    pub conflict_count: u64,
}

/// Wire mirror of `mneme_cli::epistemic_diff::CounterfactualBlastRadius`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterfactualBlastRadius {
    pub target_assertion_id: String,
    pub contracted_assertion_ids: Vec<String>,
    pub impacted_decision_ids: Vec<String>,
    pub why_not_witnesses: Vec<WhyNotAbsenceWitness>,
    pub timelapse: Vec<EpistemicTimelapsePoint>,
    pub blast_radius_digest: String,
}

/// Wire mirror of `mneme_cli::epistemic_diff::PlatonicSparkExport`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatonicSparkExport {
    pub spark_id: String,
    pub kind: PlatonicSparkKind,
    pub shape_blake3: String,
    pub affected_repos: Vec<String>,
    pub member_symbols: Vec<String>,
    pub roi_score_bps: u32,
    pub read_only_proposed: bool,
}

/// Wire mirror of `mneme_cli::epistemic_diff::TileResizeEvent`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileResizeEvent {
    pub step: u64,
    pub cols: u16,
    pub rows: u16,
    pub dec_2026_synchronized: bool,
    pub frame_digest_blake3: String,
}

/// Wire mirror of `mneme_cli::epistemic_diff::TileWorkspaceReplayReceiptV1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileWorkspaceReplayReceiptV1 {
    pub schema: String,
    pub digest_contract_rev: String,
    pub workspace_id: String,
    pub dec_2026_framing_enforced: bool,
    pub resize_events: Vec<TileResizeEvent>,
    pub first_run_state_digest: String,
    pub replay_run_state_digest: String,
    pub receipt_digest: String,
}

/// Wire mirror of `mneme_cli::epistemic_diff::EpistemicDiffReceiptV1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpistemicDiffReceiptV1 {
    pub schema: String,
    pub head_rev: String,
    pub standing_projection: HeadRevStandingProjectionV1,
    pub blast_radius: CounterfactualBlastRadius,
    pub platonic_sparks: Vec<PlatonicSparkExport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile_replay: Option<TileWorkspaceReplayReceiptV1>,
    pub receipt_digest: String,
}

/// Wire mirror of `kiln_adapter_animus::op_brake_guard::AttemptChildLineage`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptChildLineage {
    pub attempt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<String>,
    pub child_turn_id: String,
    pub agent_subject_digest: String,
    pub mneme_head_rev: String,
    pub lineage_depth: u32,
}

/// Wire mirror of `kiln_adapter_animus::op_brake_guard::DatalogOpBrakeEvaluation`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatalogOpBrakeEvaluation {
    pub action_id: String,
    pub datalog_rule_digest: String,
    pub basalt_brake_digest: String,
    pub permitted: bool,
    pub brake_triggered: bool,
}

/// Wire mirror of `kiln_adapter_animus::op_brake_guard::SkillCacheEntryCheck`.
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
    #[must_use]
    pub fn has_silent_shift(&self) -> bool {
        self.cached_env_digest != self.observed_env_digest
            || self.cached_vault_rev != self.observed_vault_rev
    }
}

/// Wire mirror of `kiln_adapter_animus::op_brake_guard::OpBrakeGuardReceiptV1`.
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

/// Sealed Kiln autonomous agent attempt attachment binding a verified Mneme
/// counterfactual blast-radius receipt (`EpistemicDiffReceiptV1`) and a verified
/// Animus `OP_BRAKE_GUARD=ENFORCED` receipt (`OpBrakeGuardReceiptV1`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptEpistemicOpBrakeAttachmentV1 {
    pub schema: String,
    pub attempt_identity: ContentId,
    pub work_identity: ContentId,
    pub attempt_fence: u64,
    pub attempt_ordinal: u8,
    pub mneme_head_rev: String,
    pub op_brake_guard_marker: String,
    pub epistemic_diff_receipt: EpistemicDiffReceiptV1,
    pub op_brake_receipt: OpBrakeGuardReceiptV1,
    pub attachment_digest: String,
}

/// Typed fail-closed error for attaching or verifying Wave 13 Mneme + Animus
/// receipts onto Kiln autonomous agent attempts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicOpBrakeError {
    DocumentTooLarge {
        document: &'static str,
        bytes: usize,
        max: usize,
    },
    MalformedJson {
        document: &'static str,
    },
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
    VersionGateMismatch {
        writer_version: u32,
        reader_version: u32,
    },
    PhysicalPurgeUnverified,
    PurgedTombstoneLeak {
        tombstone_id: String,
        leaked_in: &'static str,
    },
    HeadRevMismatch {
        expected: String,
        observed: String,
        component: &'static str,
    },
    TileContractMismatch {
        expected: &'static str,
        actual: String,
    },
    Dec2026FramingRequired,
    TileDeterminismMismatch {
        first_digest: String,
        replay_digest: String,
    },
    GuardStatusMarkerMismatch {
        status: OpBrakeGuardStatus,
        marker: String,
    },
    OpBrakeGuardBypassed {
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
    AttemptIdentityMismatch {
        expected_attempt_id: String,
        observed_attempt_id: String,
    },
    AttemptMetadataMismatch {
        field: &'static str,
    },
    ReceiptDigestMismatch {
        receipt_kind: &'static str,
        expected: String,
        actual: String,
    },
}

impl fmt::Display for EpistemicOpBrakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DocumentTooLarge {
                document,
                bytes,
                max,
            } => write!(f, "{document} size {bytes} exceeds bound {max}"),
            Self::MalformedJson { document } => write!(f, "malformed JSON for {document}"),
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
            Self::VersionGateMismatch {
                writer_version,
                reader_version,
            } => write!(
                f,
                "standing view version gate mismatch: writer={writer_version}, reader={reader_version}"
            ),
            Self::PhysicalPurgeUnverified => {
                write!(f, "mneme-retention physical purge verification is false")
            }
            Self::PurgedTombstoneLeak {
                tombstone_id,
                leaked_in,
            } => write!(
                f,
                "purged tombstone {tombstone_id:?} leaked into active {leaked_in}"
            ),
            Self::HeadRevMismatch {
                expected,
                observed,
                component,
            } => write!(
                f,
                "head_rev mismatch in {component}: observed {observed:?} != expected {expected:?}"
            ),
            Self::TileContractMismatch { expected, actual } => write!(
                f,
                "Tile digest contract revision {actual:?} != pinned {expected:?}"
            ),
            Self::Dec2026FramingRequired => {
                write!(f, "Tile workspace replay requires DEC 2026 synchronized framing")
            }
            Self::TileDeterminismMismatch {
                first_digest,
                replay_digest,
            } => write!(
                f,
                "Tile deterministic replay diverged: first={first_digest} != replay={replay_digest}"
            ),
            Self::GuardStatusMarkerMismatch { status, marker } => write!(
                f,
                "guard_marker {marker:?} does not match guard_status {status:?}"
            ),
            Self::OpBrakeGuardBypassed {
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
                "skill {skill_id:?} experienced an unprobated silent env/vault shift"
            ),
            Self::SkillCacheRejected { skill_id } => {
                write!(f, "skill {skill_id:?} rejected by guarded skill-cache probation")
            }
            Self::AttemptIdentityMismatch {
                expected_attempt_id,
                observed_attempt_id,
            } => write!(
                f,
                "op-brake lineage attempt_id {observed_attempt_id:?} != Kiln attempt identity {expected_attempt_id:?}"
            ),
            Self::AttemptMetadataMismatch { field } => {
                write!(f, "attached attempt metadata mismatch on field {field:?}")
            }
            Self::ReceiptDigestMismatch {
                receipt_kind,
                expected,
                actual,
            } => write!(
                f,
                "{receipt_kind} digest mismatch: expected {expected}, observed {actual}"
            ),
        }
    }
}

impl std::error::Error for EpistemicOpBrakeError {}

/// Attach verified Mneme counterfactual blast-radius (`EpistemicDiffReceiptV1`)
/// and Animus `OP_BRAKE_GUARD=ENFORCED` (`OpBrakeGuardReceiptV1`) receipts onto
/// a Kiln autonomous agent [`ImplementationAttempt`].
///
/// Fails closed on:
/// - `OP_BRAKE_GUARD=BYPASSED` or any denied/brake-triggered action,
/// - any purged-tombstone leak into Mneme standing views or `mneme-recall` indexes,
/// - any unprobated skill-cache silent shift or rejected skill-cache entry,
/// - any `head_rev` drift between Mneme standing projections, epistemic diff,
///   Animus lineage, or skill-cache checks,
/// - attempt identity mismatch (`op_brake.lineage.attempt_id != attempt.identity`),
/// - invalid Tile digest contract / missing DEC 2026 framing / replay divergence, or
/// - any tampered canonical lowercase 64-hex BLAKE3 receipt digest.
pub fn attach_epistemic_and_op_brake_receipts(
    attempt: &ImplementationAttempt,
    epistemic_diff: &EpistemicDiffReceiptV1,
    op_brake: &OpBrakeGuardReceiptV1,
) -> Result<AttemptEpistemicOpBrakeAttachmentV1, EpistemicOpBrakeError> {
    verify_epistemic_diff_receipt(epistemic_diff)?;
    verify_op_brake_guard_receipt(op_brake)?;

    if op_brake.lineage.attempt_id != attempt.identity.as_str() {
        return Err(EpistemicOpBrakeError::AttemptIdentityMismatch {
            expected_attempt_id: attempt.identity.as_str().to_owned(),
            observed_attempt_id: op_brake.lineage.attempt_id.clone(),
        });
    }
    if op_brake.lineage.mneme_head_rev != epistemic_diff.head_rev {
        return Err(EpistemicOpBrakeError::HeadRevMismatch {
            expected: epistemic_diff.head_rev.clone(),
            observed: op_brake.lineage.mneme_head_rev.clone(),
            component: "animus_lineage_vs_mneme_epistemic_diff",
        });
    }

    let mut attachment = AttemptEpistemicOpBrakeAttachmentV1 {
        schema: ATTEMPT_EPISTEMIC_OP_BRAKE_SCHEMA.to_owned(),
        attempt_identity: attempt.identity.clone(),
        work_identity: attempt.work_identity.clone(),
        attempt_fence: attempt.fence,
        attempt_ordinal: attempt.ordinal,
        mneme_head_rev: epistemic_diff.head_rev.clone(),
        op_brake_guard_marker: op_brake.guard_marker.clone(),
        epistemic_diff_receipt: epistemic_diff.clone(),
        op_brake_receipt: op_brake.clone(),
        attachment_digest: String::new(),
    };
    attachment.attachment_digest = compute_attachment_digest(&attachment);
    verify_attempt_epistemic_op_brake_attachment(attempt, &attachment)?;
    Ok(attachment)
}

/// Decode JSON documents emitted by `mneme-cli::epistemic_diff` and
/// `kiln-adapter-animus::op_brake_guard`, then fail-closed attach them onto
/// `attempt`.
pub fn attach_epistemic_and_op_brake_receipts_json(
    attempt: &ImplementationAttempt,
    epistemic_diff_json: &[u8],
    op_brake_json: &[u8],
) -> Result<AttemptEpistemicOpBrakeAttachmentV1, EpistemicOpBrakeError> {
    if epistemic_diff_json.len() > MAX_RECEIPT_JSON_BYTES {
        return Err(EpistemicOpBrakeError::DocumentTooLarge {
            document: "epistemic_diff_receipt",
            bytes: epistemic_diff_json.len(),
            max: MAX_RECEIPT_JSON_BYTES,
        });
    }
    if op_brake_json.len() > MAX_RECEIPT_JSON_BYTES {
        return Err(EpistemicOpBrakeError::DocumentTooLarge {
            document: "op_brake_receipt",
            bytes: op_brake_json.len(),
            max: MAX_RECEIPT_JSON_BYTES,
        });
    }
    let epistemic_diff: EpistemicDiffReceiptV1 = serde_json::from_slice(epistemic_diff_json)
        .map_err(|_| EpistemicOpBrakeError::MalformedJson {
            document: "epistemic_diff_receipt",
        })?;
    let op_brake: OpBrakeGuardReceiptV1 = serde_json::from_slice(op_brake_json).map_err(|_| {
        EpistemicOpBrakeError::MalformedJson {
            document: "op_brake_receipt",
        }
    })?;
    attach_epistemic_and_op_brake_receipts(attempt, &epistemic_diff, &op_brake)
}

/// Re-verify an existing [`AttemptEpistemicOpBrakeAttachmentV1`] against `attempt`.
pub fn verify_attempt_epistemic_op_brake_attachment(
    attempt: &ImplementationAttempt,
    attachment: &AttemptEpistemicOpBrakeAttachmentV1,
) -> Result<(), EpistemicOpBrakeError> {
    if attachment.schema != ATTEMPT_EPISTEMIC_OP_BRAKE_SCHEMA {
        return Err(EpistemicOpBrakeError::InvalidSchema {
            expected: ATTEMPT_EPISTEMIC_OP_BRAKE_SCHEMA,
            actual: attachment.schema.clone(),
        });
    }
    if attachment.attempt_identity != attempt.identity {
        return Err(EpistemicOpBrakeError::AttemptIdentityMismatch {
            expected_attempt_id: attempt.identity.as_str().to_owned(),
            observed_attempt_id: attachment.attempt_identity.as_str().to_owned(),
        });
    }
    if attachment.work_identity != attempt.work_identity {
        return Err(EpistemicOpBrakeError::AttemptMetadataMismatch {
            field: "work_identity",
        });
    }
    if attachment.attempt_fence != attempt.fence {
        return Err(EpistemicOpBrakeError::AttemptMetadataMismatch {
            field: "attempt_fence",
        });
    }
    if attachment.attempt_ordinal != attempt.ordinal {
        return Err(EpistemicOpBrakeError::AttemptMetadataMismatch {
            field: "attempt_ordinal",
        });
    }

    verify_epistemic_diff_receipt(&attachment.epistemic_diff_receipt)?;
    verify_op_brake_guard_receipt(&attachment.op_brake_receipt)?;

    if attachment.op_brake_receipt.lineage.attempt_id != attempt.identity.as_str() {
        return Err(EpistemicOpBrakeError::AttemptIdentityMismatch {
            expected_attempt_id: attempt.identity.as_str().to_owned(),
            observed_attempt_id: attachment.op_brake_receipt.lineage.attempt_id.clone(),
        });
    }
    if attachment.mneme_head_rev != attachment.epistemic_diff_receipt.head_rev {
        return Err(EpistemicOpBrakeError::HeadRevMismatch {
            expected: attachment.epistemic_diff_receipt.head_rev.clone(),
            observed: attachment.mneme_head_rev.clone(),
            component: "attachment_mneme_head_rev",
        });
    }
    if attachment.op_brake_receipt.lineage.mneme_head_rev != attachment.mneme_head_rev {
        return Err(EpistemicOpBrakeError::HeadRevMismatch {
            expected: attachment.mneme_head_rev.clone(),
            observed: attachment.op_brake_receipt.lineage.mneme_head_rev.clone(),
            component: "animus_lineage_vs_attachment",
        });
    }
    if attachment.op_brake_guard_marker != OP_BRAKE_GUARD_ENFORCED_TOKEN {
        return Err(EpistemicOpBrakeError::GuardStatusMarkerMismatch {
            status: OpBrakeGuardStatus::Enforced,
            marker: attachment.op_brake_guard_marker.clone(),
        });
    }

    validate_digest(&attachment.attachment_digest, "attachment_digest")?;
    let expected = compute_attachment_digest(attachment);
    if attachment.attachment_digest != expected {
        return Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
            receipt_kind: "attempt_epistemic_op_brake_attachment",
            expected,
            actual: attachment.attachment_digest.clone(),
        });
    }
    Ok(())
}

/// Fail-closed verification of a Mneme [`EpistemicDiffReceiptV1`].
pub fn verify_epistemic_diff_receipt(
    receipt: &EpistemicDiffReceiptV1,
) -> Result<(), EpistemicOpBrakeError> {
    if receipt.schema != EPISTEMIC_DIFF_RECEIPT_SCHEMA {
        return Err(EpistemicOpBrakeError::InvalidSchema {
            expected: EPISTEMIC_DIFF_RECEIPT_SCHEMA,
            actual: receipt.schema.clone(),
        });
    }
    validate_digest(&receipt.head_rev, "head_rev")?;
    verify_standing_projection(&receipt.standing_projection)?;
    if receipt.head_rev != receipt.standing_projection.head_rev {
        return Err(EpistemicOpBrakeError::HeadRevMismatch {
            expected: receipt.head_rev.clone(),
            observed: receipt.standing_projection.head_rev.clone(),
            component: "standing_projection",
        });
    }
    verify_blast_radius(&receipt.blast_radius)?;
    check_bound(
        "platonic_sparks",
        receipt.platonic_sparks.len(),
        MAX_PLATONIC_SPARKS,
    )?;
    for spark in &receipt.platonic_sparks {
        if spark.spark_id.trim().is_empty() {
            return Err(EpistemicOpBrakeError::InvalidField {
                field: "platonic_spark.spark_id",
                reason: "must not be empty",
            });
        }
        validate_digest(&spark.shape_blake3, "platonic_spark.shape_blake3")?;
        if !spark.read_only_proposed {
            return Err(EpistemicOpBrakeError::InvalidField {
                field: "platonic_spark.read_only_proposed",
                reason: "Platonic sparks must remain strictly read-only proposed",
            });
        }
    }
    if let Some(tile) = &receipt.tile_replay {
        verify_tile_replay(tile)?;
    }
    validate_digest(&receipt.receipt_digest, "epistemic_diff.receipt_digest")?;
    let expected = compute_epistemic_diff_digest(receipt);
    if receipt.receipt_digest != expected {
        return Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
            receipt_kind: "epistemic_diff_receipt",
            expected,
            actual: receipt.receipt_digest.clone(),
        });
    }
    Ok(())
}

/// Fail-closed verification of an Animus [`OpBrakeGuardReceiptV1`].
pub fn verify_op_brake_guard_receipt(
    receipt: &OpBrakeGuardReceiptV1,
) -> Result<(), EpistemicOpBrakeError> {
    if receipt.schema != OP_BRAKE_RECEIPT_SCHEMA {
        return Err(EpistemicOpBrakeError::InvalidSchema {
            expected: OP_BRAKE_RECEIPT_SCHEMA,
            actual: receipt.schema.clone(),
        });
    }
    if receipt.guard_marker != receipt.guard_status.as_marker() {
        return Err(EpistemicOpBrakeError::GuardStatusMarkerMismatch {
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
        return Err(EpistemicOpBrakeError::BoundExceeded {
            collection: "lineage.lineage_depth",
            count: usize::try_from(receipt.lineage.lineage_depth).unwrap_or(usize::MAX),
            max: usize::try_from(MAX_LINEAGE_DEPTH).unwrap_or(usize::MAX),
        });
    }
    if receipt.lineage.lineage_depth > 0 && receipt.lineage.parent_turn_id.is_none() {
        return Err(EpistemicOpBrakeError::InvalidField {
            field: "lineage.parent_turn_id",
            reason: "child turns with lineage_depth > 0 must bind parent_turn_id",
        });
    }
    check_bound(
        "evaluated_actions",
        receipt.evaluated_actions.len(),
        MAX_EVALUATED_ACTIONS,
    )?;
    check_bound(
        "skill_cache_checks",
        receipt.skill_cache_checks.len(),
        MAX_SKILL_CACHE_CHECKS,
    )?;
    for action in &receipt.evaluated_actions {
        if action.action_id.trim().is_empty() {
            return Err(EpistemicOpBrakeError::InvalidField {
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
            return Err(EpistemicOpBrakeError::InvalidField {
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

    validate_digest(&receipt.receipt_digest, "op_brake.receipt_digest")?;
    let expected = compute_op_brake_receipt_digest(receipt);
    if receipt.receipt_digest != expected {
        return Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
            receipt_kind: "op_brake_guard_receipt",
            expected,
            actual: receipt.receipt_digest.clone(),
        });
    }

    if receipt.guard_status != OpBrakeGuardStatus::Enforced {
        return Err(EpistemicOpBrakeError::OpBrakeGuardBypassed {
            attempt_id: receipt.lineage.attempt_id.clone(),
            child_turn_id: receipt.lineage.child_turn_id.clone(),
        });
    }
    if receipt.evaluated_actions.is_empty() {
        return Err(EpistemicOpBrakeError::InvalidField {
            field: "evaluated_actions",
            reason: "enforced op-brake receipt must evaluate at least one action",
        });
    }
    for action in &receipt.evaluated_actions {
        if !action.permitted || action.brake_triggered {
            return Err(EpistemicOpBrakeError::ActionDeniedByOpBrake {
                action_id: action.action_id.clone(),
            });
        }
    }
    for check in &receipt.skill_cache_checks {
        if check.observed_vault_rev != receipt.lineage.mneme_head_rev {
            return Err(EpistemicOpBrakeError::HeadRevMismatch {
                expected: receipt.lineage.mneme_head_rev.clone(),
                observed: check.observed_vault_rev.clone(),
                component: "skill_cache_observed_vault_rev",
            });
        }
        match check.decision {
            SkillCacheProbationDecision::Promoted => {
                if check.has_silent_shift() {
                    return Err(EpistemicOpBrakeError::UnprobatedSkillCacheSilentShift {
                        skill_id: check.skill_id.clone(),
                    });
                }
            }
            SkillCacheProbationDecision::ProbatedSilentShift => {
                if !check.has_silent_shift() {
                    return Err(EpistemicOpBrakeError::InvalidField {
                        field: "skill_cache_checks.decision",
                        reason: "probated_silent_shift requires an observed env or vault shift",
                    });
                }
            }
            SkillCacheProbationDecision::Rejected => {
                return Err(EpistemicOpBrakeError::SkillCacheRejected {
                    skill_id: check.skill_id.clone(),
                });
            }
        }
    }
    Ok(())
}

fn verify_standing_projection(
    receipt: &HeadRevStandingProjectionV1,
) -> Result<(), EpistemicOpBrakeError> {
    if receipt.schema != HEAD_REV_STANDING_PROJECTION_SCHEMA {
        return Err(EpistemicOpBrakeError::InvalidSchema {
            expected: HEAD_REV_STANDING_PROJECTION_SCHEMA,
            actual: receipt.schema.clone(),
        });
    }
    if receipt.vault_scope.trim().is_empty() {
        return Err(EpistemicOpBrakeError::InvalidField {
            field: "vault_scope",
            reason: "must not be empty",
        });
    }
    validate_digest(&receipt.head_rev, "standing_projection.head_rev")?;
    if let Some(prev) = receipt.previous_rev.as_deref() {
        validate_digest(prev, "standing_projection.previous_rev")?;
    }
    validate_digest(
        &receipt.datalog_view_rev,
        "standing_projection.datalog_view_rev",
    )?;
    validate_digest(
        &receipt.recall_index_rev,
        "standing_projection.recall_index_rev",
    )?;
    if let Some(fence) = receipt.molten_ucan_fence_digest.as_deref() {
        validate_digest(fence, "standing_projection.molten_ucan_fence_digest")?;
    }
    if receipt.writer_version == 0 || receipt.writer_version != receipt.reader_version {
        return Err(EpistemicOpBrakeError::VersionGateMismatch {
            writer_version: receipt.writer_version,
            reader_version: receipt.reader_version,
        });
    }
    if receipt.datalog_view_rev != receipt.head_rev {
        return Err(EpistemicOpBrakeError::HeadRevMismatch {
            expected: receipt.head_rev.clone(),
            observed: receipt.datalog_view_rev.clone(),
            component: "mneme_datalog_standing_view",
        });
    }
    if receipt.recall_index_rev != receipt.head_rev {
        return Err(EpistemicOpBrakeError::HeadRevMismatch {
            expected: receipt.head_rev.clone(),
            observed: receipt.recall_index_rev.clone(),
            component: "mneme_recall_hybrid_index",
        });
    }
    if !receipt.physical_purge_verified {
        return Err(EpistemicOpBrakeError::PhysicalPurgeUnverified);
    }

    check_bound(
        "active_standing_view_ids",
        receipt.active_standing_view_ids.len(),
        MAX_STANDING_VIEW_RECORDS,
    )?;
    check_bound(
        "active_recall_index_ids",
        receipt.active_recall_index_ids.len(),
        MAX_RECALL_INDEX_RECORDS,
    )?;
    check_bound(
        "purged_tombstone_ids",
        receipt.purged_tombstone_ids.len(),
        MAX_PURGED_TOMBSTONES,
    )?;

    let purged: BTreeSet<&str> = receipt
        .purged_tombstone_ids
        .iter()
        .map(String::as_str)
        .collect();
    for id in &receipt.active_standing_view_ids {
        if purged.contains(id.as_str()) {
            return Err(EpistemicOpBrakeError::PurgedTombstoneLeak {
                tombstone_id: id.clone(),
                leaked_in: "standing_datalog_view",
            });
        }
    }
    for id in &receipt.active_recall_index_ids {
        if purged.contains(id.as_str()) {
            return Err(EpistemicOpBrakeError::PurgedTombstoneLeak {
                tombstone_id: id.clone(),
                leaked_in: "recall_hybrid_index",
            });
        }
    }

    validate_digest(
        &receipt.projection_digest,
        "standing_projection.projection_digest",
    )?;
    let expected = compute_standing_projection_digest(receipt);
    if receipt.projection_digest != expected {
        return Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
            receipt_kind: "head_rev_standing_projection",
            expected,
            actual: receipt.projection_digest.clone(),
        });
    }
    Ok(())
}

fn verify_blast_radius(radius: &CounterfactualBlastRadius) -> Result<(), EpistemicOpBrakeError> {
    if radius.target_assertion_id.trim().is_empty() {
        return Err(EpistemicOpBrakeError::InvalidField {
            field: "blast_radius.target_assertion_id",
            reason: "must not be empty",
        });
    }
    check_bound(
        "contracted_assertion_ids",
        radius.contracted_assertion_ids.len(),
        MAX_BLAST_RADIUS_AFFECTED,
    )?;
    check_bound(
        "impacted_decision_ids",
        radius.impacted_decision_ids.len(),
        MAX_BLAST_RADIUS_AFFECTED,
    )?;
    check_bound(
        "why_not_witnesses",
        radius.why_not_witnesses.len(),
        MAX_WHY_NOT_WITNESSES,
    )?;
    check_bound("timelapse", radius.timelapse.len(), MAX_TIMELAPSE_STEPS)?;
    for witness in &radius.why_not_witnesses {
        if witness.predicate.trim().is_empty() {
            return Err(EpistemicOpBrakeError::InvalidField {
                field: "why_not_witness.predicate",
                reason: "must not be empty",
            });
        }
    }
    let mut prev_seq: Option<u64> = None;
    for point in &radius.timelapse {
        validate_digest(&point.revision_blake3, "timelapse.revision_blake3")?;
        if let Some(prev) = prev_seq
            && point.sequence <= prev
        {
            return Err(EpistemicOpBrakeError::InvalidField {
                field: "timelapse.sequence",
                reason: "must be strictly increasing",
            });
        }
        prev_seq = Some(point.sequence);
    }
    validate_digest(&radius.blast_radius_digest, "blast_radius_digest")?;
    let expected = compute_blast_radius_digest(radius);
    if radius.blast_radius_digest != expected {
        return Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
            receipt_kind: "counterfactual_blast_radius",
            expected,
            actual: radius.blast_radius_digest.clone(),
        });
    }
    Ok(())
}

fn verify_tile_replay(receipt: &TileWorkspaceReplayReceiptV1) -> Result<(), EpistemicOpBrakeError> {
    if receipt.schema != TILE_WORKSPACE_REPLAY_RECEIPT_SCHEMA {
        return Err(EpistemicOpBrakeError::InvalidSchema {
            expected: TILE_WORKSPACE_REPLAY_RECEIPT_SCHEMA,
            actual: receipt.schema.clone(),
        });
    }
    if receipt.digest_contract_rev != TILE_DIGEST_CONTRACT_REV {
        return Err(EpistemicOpBrakeError::TileContractMismatch {
            expected: TILE_DIGEST_CONTRACT_REV,
            actual: receipt.digest_contract_rev.clone(),
        });
    }
    if receipt.workspace_id.trim().is_empty() {
        return Err(EpistemicOpBrakeError::InvalidField {
            field: "tile_replay.workspace_id",
            reason: "must not be empty",
        });
    }
    if !receipt.dec_2026_framing_enforced {
        return Err(EpistemicOpBrakeError::Dec2026FramingRequired);
    }
    check_bound(
        "tile_replay.resize_events",
        receipt.resize_events.len(),
        MAX_TILE_RESIZE_EVENTS,
    )?;
    if receipt.resize_events.is_empty() {
        return Err(EpistemicOpBrakeError::InvalidField {
            field: "tile_replay.resize_events",
            reason: "must contain at least one resize/frame event",
        });
    }
    let mut prev_step: Option<u64> = None;
    for event in &receipt.resize_events {
        if event.cols == 0 || event.rows == 0 {
            return Err(EpistemicOpBrakeError::InvalidField {
                field: "tile_replay.resize_event.dimensions",
                reason: "cols and rows must be > 0",
            });
        }
        if !event.dec_2026_synchronized {
            return Err(EpistemicOpBrakeError::Dec2026FramingRequired);
        }
        validate_digest(
            &event.frame_digest_blake3,
            "tile_replay.resize_event.frame_digest_blake3",
        )?;
        if let Some(prev) = prev_step
            && event.step <= prev
        {
            return Err(EpistemicOpBrakeError::InvalidField {
                field: "tile_replay.resize_event.step",
                reason: "steps must be strictly increasing",
            });
        }
        prev_step = Some(event.step);
    }
    validate_digest(
        &receipt.first_run_state_digest,
        "tile_replay.first_run_state_digest",
    )?;
    validate_digest(
        &receipt.replay_run_state_digest,
        "tile_replay.replay_run_state_digest",
    )?;
    if receipt.first_run_state_digest != receipt.replay_run_state_digest {
        return Err(EpistemicOpBrakeError::TileDeterminismMismatch {
            first_digest: receipt.first_run_state_digest.clone(),
            replay_digest: receipt.replay_run_state_digest.clone(),
        });
    }
    validate_digest(&receipt.receipt_digest, "tile_replay.receipt_digest")?;
    let expected = compute_tile_replay_digest(receipt);
    if receipt.receipt_digest != expected {
        return Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
            receipt_kind: "tile_workspace_replay",
            expected,
            actual: receipt.receipt_digest.clone(),
        });
    }
    Ok(())
}

fn check_bound(
    collection: &'static str,
    count: usize,
    max: usize,
) -> Result<(), EpistemicOpBrakeError> {
    if count > max {
        return Err(EpistemicOpBrakeError::BoundExceeded {
            collection,
            count,
            max,
        });
    }
    Ok(())
}

fn validate_digest(value: &str, field: &str) -> Result<(), EpistemicOpBrakeError> {
    if !is_canonical_blake3_hex(value) {
        return Err(EpistemicOpBrakeError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn feed_framed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_be_bytes());
    hasher.update(bytes);
}

fn feed_field(hasher: &mut blake3::Hasher, label: &str, value: &[u8]) {
    feed_framed(hasher, label.as_bytes());
    feed_framed(hasher, value);
}

fn feed_str_slice(hasher: &mut blake3::Hasher, label: &str, values: &[String]) {
    let count = u64::try_from(values.len()).unwrap_or(u64::MAX);
    feed_field(hasher, label, &count.to_be_bytes());
    for item in values {
        feed_framed(hasher, item.as_bytes());
    }
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest for a
/// [`HeadRevStandingProjectionV1`].
#[must_use]
pub fn compute_standing_projection_digest(receipt: &HeadRevStandingProjectionV1) -> String {
    let mut hasher = blake3::Hasher::new();
    feed_framed(&mut hasher, HEAD_REV_PROJECTION_DOMAIN.as_bytes());
    feed_field(&mut hasher, "schema", receipt.schema.as_bytes());
    feed_field(&mut hasher, "vault_scope", receipt.vault_scope.as_bytes());
    feed_field(&mut hasher, "head_rev", receipt.head_rev.as_bytes());
    feed_field(
        &mut hasher,
        "previous_rev",
        receipt.previous_rev.as_deref().unwrap_or("").as_bytes(),
    );
    feed_field(
        &mut hasher,
        "writer_version",
        &receipt.writer_version.to_be_bytes(),
    );
    feed_field(
        &mut hasher,
        "reader_version",
        &receipt.reader_version.to_be_bytes(),
    );
    feed_field(
        &mut hasher,
        "datalog_view_rev",
        receipt.datalog_view_rev.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "recall_index_rev",
        receipt.recall_index_rev.as_bytes(),
    );
    feed_str_slice(
        &mut hasher,
        "active_standing_view_ids",
        &receipt.active_standing_view_ids,
    );
    feed_str_slice(
        &mut hasher,
        "active_recall_index_ids",
        &receipt.active_recall_index_ids,
    );
    feed_str_slice(
        &mut hasher,
        "purged_tombstone_ids",
        &receipt.purged_tombstone_ids,
    );
    feed_field(
        &mut hasher,
        "physical_purge_verified",
        &[u8::from(receipt.physical_purge_verified)],
    );
    feed_field(
        &mut hasher,
        "molten_ucan_fence_digest",
        receipt
            .molten_ucan_fence_digest
            .as_deref()
            .unwrap_or("")
            .as_bytes(),
    );
    hasher.finalize().to_hex().to_string()
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest for a
/// [`CounterfactualBlastRadius`].
#[must_use]
pub fn compute_blast_radius_digest(radius: &CounterfactualBlastRadius) -> String {
    let mut hasher = blake3::Hasher::new();
    feed_framed(&mut hasher, COUNTERFACTUAL_BLAST_RADIUS_DOMAIN.as_bytes());
    feed_field(
        &mut hasher,
        "target_assertion_id",
        radius.target_assertion_id.as_bytes(),
    );
    feed_str_slice(
        &mut hasher,
        "contracted_assertion_ids",
        &radius.contracted_assertion_ids,
    );
    feed_str_slice(
        &mut hasher,
        "impacted_decision_ids",
        &radius.impacted_decision_ids,
    );
    let wn_count = u64::try_from(radius.why_not_witnesses.len()).unwrap_or(u64::MAX);
    feed_field(&mut hasher, "why_not_witnesses", &wn_count.to_be_bytes());
    for w in &radius.why_not_witnesses {
        feed_field(&mut hasher, "predicate", w.predicate.as_bytes());
        feed_str_slice(&mut hasher, "ground_terms", &w.ground_terms);
        feed_str_slice(&mut hasher, "missing_premises", &w.missing_premises);
        feed_str_slice(&mut hasher, "undefeated_defeaters", &w.undefeated_defeaters);
    }
    let tl_count = u64::try_from(radius.timelapse.len()).unwrap_or(u64::MAX);
    feed_field(&mut hasher, "timelapse", &tl_count.to_be_bytes());
    for point in &radius.timelapse {
        feed_field(&mut hasher, "sequence", &point.sequence.to_be_bytes());
        feed_field(
            &mut hasher,
            "revision_blake3",
            point.revision_blake3.as_bytes(),
        );
        feed_field(
            &mut hasher,
            "accepted_count",
            &point.accepted_count.to_be_bytes(),
        );
        feed_field(
            &mut hasher,
            "disputed_count",
            &point.disputed_count.to_be_bytes(),
        );
        feed_field(
            &mut hasher,
            "retracted_count",
            &point.retracted_count.to_be_bytes(),
        );
        feed_field(
            &mut hasher,
            "conflict_count",
            &point.conflict_count.to_be_bytes(),
        );
    }
    hasher.finalize().to_hex().to_string()
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest for a
/// [`TileWorkspaceReplayReceiptV1`].
#[must_use]
pub fn compute_tile_replay_digest(receipt: &TileWorkspaceReplayReceiptV1) -> String {
    let mut hasher = blake3::Hasher::new();
    feed_framed(&mut hasher, TILE_REPLAY_DOMAIN.as_bytes());
    feed_field(&mut hasher, "schema", receipt.schema.as_bytes());
    feed_field(
        &mut hasher,
        "digest_contract_rev",
        receipt.digest_contract_rev.as_bytes(),
    );
    feed_field(&mut hasher, "workspace_id", receipt.workspace_id.as_bytes());
    feed_field(
        &mut hasher,
        "dec_2026_framing_enforced",
        &[u8::from(receipt.dec_2026_framing_enforced)],
    );
    let count = u64::try_from(receipt.resize_events.len()).unwrap_or(u64::MAX);
    feed_field(&mut hasher, "resize_events", &count.to_be_bytes());
    for event in &receipt.resize_events {
        feed_field(&mut hasher, "step", &event.step.to_be_bytes());
        feed_field(&mut hasher, "cols", &event.cols.to_be_bytes());
        feed_field(&mut hasher, "rows", &event.rows.to_be_bytes());
        feed_field(
            &mut hasher,
            "dec_2026_synchronized",
            &[u8::from(event.dec_2026_synchronized)],
        );
        feed_field(
            &mut hasher,
            "frame_digest_blake3",
            event.frame_digest_blake3.as_bytes(),
        );
    }
    feed_field(
        &mut hasher,
        "first_run_state_digest",
        receipt.first_run_state_digest.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "replay_run_state_digest",
        receipt.replay_run_state_digest.as_bytes(),
    );
    hasher.finalize().to_hex().to_string()
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest for an
/// [`EpistemicDiffReceiptV1`].
#[must_use]
pub fn compute_epistemic_diff_digest(receipt: &EpistemicDiffReceiptV1) -> String {
    let mut hasher = blake3::Hasher::new();
    feed_framed(&mut hasher, EPISTEMIC_DIFF_DOMAIN.as_bytes());
    feed_field(&mut hasher, "schema", receipt.schema.as_bytes());
    feed_field(&mut hasher, "head_rev", receipt.head_rev.as_bytes());
    feed_field(
        &mut hasher,
        "standing_projection_digest",
        receipt.standing_projection.projection_digest.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "blast_radius_digest",
        receipt.blast_radius.blast_radius_digest.as_bytes(),
    );
    let spark_count = u64::try_from(receipt.platonic_sparks.len()).unwrap_or(u64::MAX);
    feed_field(&mut hasher, "platonic_sparks", &spark_count.to_be_bytes());
    for spark in &receipt.platonic_sparks {
        feed_field(&mut hasher, "spark_id", spark.spark_id.as_bytes());
        feed_field(&mut hasher, "kind", spark.kind.as_str().as_bytes());
        feed_field(&mut hasher, "shape_blake3", spark.shape_blake3.as_bytes());
        feed_str_slice(&mut hasher, "affected_repos", &spark.affected_repos);
        feed_str_slice(&mut hasher, "member_symbols", &spark.member_symbols);
        feed_field(&mut hasher, "roi_score_bps", &spark.roi_score_bps.to_be_bytes());
        feed_field(
            &mut hasher,
            "read_only_proposed",
            &[u8::from(spark.read_only_proposed)],
        );
    }
    feed_field(
        &mut hasher,
        "tile_replay_digest",
        receipt
            .tile_replay
            .as_ref()
            .map_or("", |t| t.receipt_digest.as_str())
            .as_bytes(),
    );
    hasher.finalize().to_hex().to_string()
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest for an
/// [`OpBrakeGuardReceiptV1`].
#[must_use]
pub fn compute_op_brake_receipt_digest(receipt: &OpBrakeGuardReceiptV1) -> String {
    let mut hasher = blake3::Hasher::new();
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
    hasher.finalize().to_hex().to_string()
}

/// Compute the canonical lowercase 64-hex BLAKE3 digest for an
/// [`AttemptEpistemicOpBrakeAttachmentV1`].
#[must_use]
pub fn compute_attachment_digest(attachment: &AttemptEpistemicOpBrakeAttachmentV1) -> String {
    let mut hasher = blake3::Hasher::new();
    feed_framed(&mut hasher, ATTEMPT_EPISTEMIC_OP_BRAKE_DOMAIN.as_bytes());
    feed_field(&mut hasher, "schema", attachment.schema.as_bytes());
    feed_field(
        &mut hasher,
        "attempt_identity",
        attachment.attempt_identity.as_str().as_bytes(),
    );
    feed_field(
        &mut hasher,
        "work_identity",
        attachment.work_identity.as_str().as_bytes(),
    );
    feed_field(
        &mut hasher,
        "attempt_fence",
        &attachment.attempt_fence.to_be_bytes(),
    );
    feed_field(
        &mut hasher,
        "attempt_ordinal",
        &[attachment.attempt_ordinal],
    );
    feed_field(
        &mut hasher,
        "mneme_head_rev",
        attachment.mneme_head_rev.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "op_brake_guard_marker",
        attachment.op_brake_guard_marker.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "epistemic_diff_digest",
        attachment.epistemic_diff_receipt.receipt_digest.as_bytes(),
    );
    feed_field(
        &mut hasher,
        "op_brake_digest",
        attachment.op_brake_receipt.receipt_digest.as_bytes(),
    );
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_ci_core::replay_train::BLAKE3_HEX_LEN;

    fn hex(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LEN)
    }

    fn cid(ch: char) -> ContentId {
        ContentId::from_blake3_hex(hex(ch)).unwrap_or_else(|_| unreachable!())
    }

    fn sample_attempt() -> ImplementationAttempt {
        ImplementationAttempt {
            schema: kiln_impl_core::ATTEMPT_SCHEMA.to_owned(),
            identity: cid('a'),
            canonical_key: cid('b'),
            work_identity: cid('c'),
            work_revision: 1,
            base: None,
            ordinal: 1,
            fence: 7,
            lease_until_ms: 10_000,
            claimed_at_ms: 1_000,
            ended_at_ms: None,
            phase: kiln_impl_core::AttemptPhase::Executing,
            dispatch: None,
            dispatch_request_binding: None,
            workflow: None,
            candidate: None,
            handoff: None,
            verification: None,
            publication: None,
            metrics: None,
            worker_observation: None,
            verification_outcome: None,
            failure: None,
            cause: None,
            superseded_by: None,
            authority: None,
        }
    }

    fn sample_epistemic_diff(head_rev: &str) -> EpistemicDiffReceiptV1 {
        let mut standing = HeadRevStandingProjectionV1 {
            schema: HEAD_REV_STANDING_PROJECTION_SCHEMA.to_owned(),
            vault_scope: "workspace:onix".to_owned(),
            head_rev: head_rev.to_owned(),
            previous_rev: Some(hex('1')),
            writer_version: 2,
            reader_version: 2,
            datalog_view_rev: head_rev.to_owned(),
            recall_index_rev: head_rev.to_owned(),
            active_standing_view_ids: vec!["rec-a".to_owned(), "rec-b".to_owned()],
            active_recall_index_ids: vec!["rec-a".to_owned(), "rec-c".to_owned()],
            purged_tombstone_ids: vec!["tomb-1".to_owned()],
            physical_purge_verified: true,
            molten_ucan_fence_digest: Some(hex('9')),
            projection_digest: String::new(),
        };
        standing.projection_digest = compute_standing_projection_digest(&standing);

        let mut radius = CounterfactualBlastRadius {
            target_assertion_id: "assert-root".to_owned(),
            contracted_assertion_ids: vec!["assert-leaf".to_owned()],
            impacted_decision_ids: vec!["dec-1".to_owned()],
            why_not_witnesses: vec![WhyNotAbsenceWitness {
                predicate: "admissible_turn".to_owned(),
                ground_terms: vec!["turn-2".to_owned()],
                missing_premises: vec!["op_brake_verified(turn-2)".to_owned()],
                undefeated_defeaters: Vec::new(),
            }],
            timelapse: vec![EpistemicTimelapsePoint {
                sequence: 2,
                revision_blake3: head_rev.to_owned(),
                accepted_count: 14,
                disputed_count: 0,
                retracted_count: 1,
                conflict_count: 0,
            }],
            blast_radius_digest: String::new(),
        };
        radius.blast_radius_digest = compute_blast_radius_digest(&radius);

        let mut tile = TileWorkspaceReplayReceiptV1 {
            schema: TILE_WORKSPACE_REPLAY_RECEIPT_SCHEMA.to_owned(),
            digest_contract_rev: TILE_DIGEST_CONTRACT_REV.to_owned(),
            workspace_id: "tile-ws-01".to_owned(),
            dec_2026_framing_enforced: true,
            resize_events: vec![TileResizeEvent {
                step: 1,
                cols: 120,
                rows: 40,
                dec_2026_synchronized: true,
                frame_digest_blake3: hex('5'),
            }],
            first_run_state_digest: hex('6'),
            replay_run_state_digest: hex('6'),
            receipt_digest: String::new(),
        };
        tile.receipt_digest = compute_tile_replay_digest(&tile);

        let mut diff = EpistemicDiffReceiptV1 {
            schema: EPISTEMIC_DIFF_RECEIPT_SCHEMA.to_owned(),
            head_rev: head_rev.to_owned(),
            standing_projection: standing,
            blast_radius: radius,
            platonic_sparks: vec![PlatonicSparkExport {
                spark_id: "spark-1".to_owned(),
                kind: PlatonicSparkKind::SeamCluster,
                shape_blake3: hex('e'),
                affected_repos: vec!["kiln".to_owned(), "mneme".to_owned()],
                member_symbols: vec!["verify_receipt".to_owned()],
                roi_score_bps: 9_000,
                read_only_proposed: true,
            }],
            tile_replay: Some(tile),
            receipt_digest: String::new(),
        };
        diff.receipt_digest = compute_epistemic_diff_digest(&diff);
        diff
    }

    fn sample_op_brake(attempt_id: &str, head_rev: &str) -> OpBrakeGuardReceiptV1 {
        let mut receipt = OpBrakeGuardReceiptV1 {
            schema: OP_BRAKE_RECEIPT_SCHEMA.to_owned(),
            lineage: AttemptChildLineage {
                attempt_id: attempt_id.to_owned(),
                parent_turn_id: Some(hex('3')),
                child_turn_id: hex('4'),
                agent_subject_digest: hex('7'),
                mneme_head_rev: head_rev.to_owned(),
                lineage_depth: 1,
            },
            guard_status: OpBrakeGuardStatus::Enforced,
            guard_marker: OP_BRAKE_GUARD_ENFORCED_TOKEN.to_owned(),
            evaluated_actions: vec![DatalogOpBrakeEvaluation {
                action_id: "tool.apply_patch".to_owned(),
                datalog_rule_digest: hex('8'),
                basalt_brake_digest: hex('9'),
                permitted: true,
                brake_triggered: false,
            }],
            skill_cache_checks: vec![SkillCacheEntryCheck {
                skill_id: "skill.test_runner".to_owned(),
                cached_env_digest: hex('d'),
                observed_env_digest: hex('e'),
                cached_vault_rev: hex('1'),
                observed_vault_rev: head_rev.to_owned(),
                decision: SkillCacheProbationDecision::ProbatedSilentShift,
            }],
            receipt_digest: String::new(),
        };
        receipt.receipt_digest = compute_op_brake_receipt_digest(&receipt);
        receipt
    }

    #[test]
    fn attach_valid_epistemic_and_op_brake_receipts_succeeds()
    -> Result<(), EpistemicOpBrakeError> {
        let attempt = sample_attempt();
        let head_rev = hex('2');
        let diff = sample_epistemic_diff(&head_rev);
        let brake = sample_op_brake(attempt.identity.as_str(), &head_rev);

        let attached = attach_epistemic_and_op_brake_receipts(&attempt, &diff, &brake)?;
        assert_eq!(attached.attempt_identity, attempt.identity);
        assert_eq!(attached.op_brake_guard_marker, OP_BRAKE_GUARD_ENFORCED_TOKEN);
        assert!(is_canonical_blake3_hex(&attached.attachment_digest));
        verify_attempt_epistemic_op_brake_attachment(&attempt, &attached)?;

        let diff_json = serde_json::to_vec(&diff).map_err(|_| {
            EpistemicOpBrakeError::MalformedJson {
                document: "epistemic_diff_receipt",
            }
        })?;
        let brake_json = serde_json::to_vec(&brake).map_err(|_| {
            EpistemicOpBrakeError::MalformedJson {
                document: "op_brake_receipt",
            }
        })?;
        let via_json =
            attach_epistemic_and_op_brake_receipts_json(&attempt, &diff_json, &brake_json)?;
        assert_eq!(via_json, attached);
        Ok(())
    }

    #[test]
    fn bypassed_op_brake_fails_closed() {
        let attempt = sample_attempt();
        let head_rev = hex('2');
        let diff = sample_epistemic_diff(&head_rev);
        let mut brake = sample_op_brake(attempt.identity.as_str(), &head_rev);
        brake.guard_status = OpBrakeGuardStatus::Bypassed;
        brake.guard_marker = OP_BRAKE_GUARD_BYPASSED_TOKEN.to_owned();
        brake.receipt_digest = compute_op_brake_receipt_digest(&brake);

        assert!(matches!(
            attach_epistemic_and_op_brake_receipts(&attempt, &diff, &brake),
            Err(EpistemicOpBrakeError::OpBrakeGuardBypassed { .. })
        ));
    }

    #[test]
    fn purged_tombstone_leak_fails_closed() {
        let attempt = sample_attempt();
        let head_rev = hex('2');
        let mut diff = sample_epistemic_diff(&head_rev);
        diff.standing_projection
            .active_recall_index_ids
            .push("tomb-1".to_owned());
        diff.standing_projection.projection_digest =
            compute_standing_projection_digest(&diff.standing_projection);
        diff.receipt_digest = compute_epistemic_diff_digest(&diff);
        let brake = sample_op_brake(attempt.identity.as_str(), &head_rev);

        assert_eq!(
            attach_epistemic_and_op_brake_receipts(&attempt, &diff, &brake),
            Err(EpistemicOpBrakeError::PurgedTombstoneLeak {
                tombstone_id: "tomb-1".to_owned(),
                leaked_in: "recall_hybrid_index",
            })
        );
    }

    #[test]
    fn unprobated_skill_cache_silent_shift_fails_closed() {
        let attempt = sample_attempt();
        let head_rev = hex('2');
        let diff = sample_epistemic_diff(&head_rev);
        let mut brake = sample_op_brake(attempt.identity.as_str(), &head_rev);
        if let Some(check) = brake.skill_cache_checks.first_mut() {
            check.decision = SkillCacheProbationDecision::Promoted;
        }
        brake.receipt_digest = compute_op_brake_receipt_digest(&brake);

        assert_eq!(
            attach_epistemic_and_op_brake_receipts(&attempt, &diff, &brake),
            Err(EpistemicOpBrakeError::UnprobatedSkillCacheSilentShift {
                skill_id: "skill.test_runner".to_owned(),
            })
        );
    }

    #[test]
    fn tampered_receipt_digests_and_mismatched_attempt_or_head_rev_fail_closed() {
        let attempt = sample_attempt();
        let head_rev = hex('2');
        let diff = sample_epistemic_diff(&head_rev);
        let brake = sample_op_brake(attempt.identity.as_str(), &head_rev);

        // Tampered Mneme receipt digest
        let mut bad_diff = diff.clone();
        bad_diff.receipt_digest = hex('f');
        assert!(matches!(
            attach_epistemic_and_op_brake_receipts(&attempt, &bad_diff, &brake),
            Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
                receipt_kind: "epistemic_diff_receipt",
                ..
            })
        ));

        // Tampered Animus receipt digest
        let mut bad_brake = brake.clone();
        bad_brake.receipt_digest = hex('f');
        assert!(matches!(
            attach_epistemic_and_op_brake_receipts(&attempt, &diff, &bad_brake),
            Err(EpistemicOpBrakeError::ReceiptDigestMismatch {
                receipt_kind: "op_brake_guard_receipt",
                ..
            })
        ));

        // Attempt identity mismatch
        let wrong_attempt_brake = sample_op_brake(&hex('0'), &head_rev);
        assert!(matches!(
            attach_epistemic_and_op_brake_receipts(&attempt, &diff, &wrong_attempt_brake),
            Err(EpistemicOpBrakeError::AttemptIdentityMismatch { .. })
        ));

        // Cross-receipt head_rev mismatch
        let drifted_brake = sample_op_brake(attempt.identity.as_str(), &hex('3'));
        assert!(matches!(
            attach_epistemic_and_op_brake_receipts(&attempt, &diff, &drifted_brake),
            Err(EpistemicOpBrakeError::HeadRevMismatch {
                component: "animus_lineage_vs_mneme_epistemic_diff",
                ..
            })
        ));
    }
}
