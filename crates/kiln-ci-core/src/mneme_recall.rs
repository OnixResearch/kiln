//! Pure Mneme institutional-memory recall core for autonomous failure triage.
//!
//! Given a deterministic [`RepairWorkSpec`] from [`crate::failure_triage`] and a
//! normalized stderr excerpt, [`build_recall_query`] derives a domain-separated
//! BLAKE3 failure signature. [`rank_repair_memories`] validates and scores
//! candidate [`MnemeRepairMemoryEntry`] precedents into a strictly bounded
//! ranking (capped at [`MAX_RECALL_RESULTS`]), and [`enrich_repair_dispatch`]
//! binds the triage spec, query, and recalled precedents into a deterministic
//! [`EnrichedRepairDispatch`] with a BLAKE3 `dispatch_digest`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;

use serde::{Deserialize, Serialize};

use crate::failure_triage::{FailureClass, MAX_STDERR_EXCERPT_BYTES, RepairWorkSpec};
use crate::monorepo::{blake3_framed_identity, finish, update_field, update_usize};
use crate::types::{ContentId, is_valid_blake3_hex};

/// Hard ceiling on recalled repair precedents returned for a single triage query.
pub const MAX_RECALL_RESULTS: usize = 8;
/// Maximum valid confidence score in basis points (100.00%).
pub const MAX_CONFIDENCE_BPS: u16 = 10_000;
/// Maximum normalized stderr size admitted for failure-signature hashing.
pub const MAX_NORMALIZED_STDERR_BYTES: usize = MAX_STDERR_EXCERPT_BYTES;

/// Domain separation tag for deterministic failure-signature BLAKE3 digests.
pub const FAILURE_SIGNATURE_DOMAIN: &str = "kiln.ci.mneme_recall.failure_signature.v1";
/// Domain separation tag for deterministic enriched repair-dispatch digests.
pub const RECALL_DISPATCH_DOMAIN: &str = "kiln.ci.mneme_recall.enriched_dispatch.v1";

/// Base score awarded when a memory matches the exact failure signature BLAKE3.
pub const SCORE_EXACT_SIGNATURE: u32 = 100_000;
/// Base score awarded when a memory matches both claim unit and failure class.
pub const SCORE_SAME_UNIT_AND_CLASS: u32 = 50_000;
/// Base score awarded when a memory matches the failure class on another unit.
pub const SCORE_SAME_CLASS_ONLY: u32 = 20_000;
/// Bonus awarded when the precedent fix was verified by ChaosControl.
pub const SCORE_CHAOS_VERIFIED_BONUS: u32 = 15_000;

/// Institutional memory record of a previously resolved CI gate failure.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MnemeRepairMemoryEntry {
    pub memory_id: String,
    pub failure_class: FailureClass,
    pub failure_signature_blake3: String,
    pub claim_unit: String,
    pub winning_commit_sha: String,
    pub fix_summary: String,
    pub confidence_bps: u16,
    pub verified_by_chaos: bool,
}

/// Deterministic recall query derived from a [`RepairWorkSpec`] and normalized stderr.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MnemeRecallQuery {
    pub triage_identity: ContentId,
    pub failure_class: FailureClass,
    pub claim_unit: String,
    pub matched_signal: String,
    pub failure_signature_blake3: String,
}

/// Exhaustive match tier explaining why a memory precedent was recalled.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecallMatchKind {
    ExactSignature,
    SameUnitAndClass,
    SameFailureClass,
}

impl RecallMatchKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExactSignature => "exact_signature",
            Self::SameUnitAndClass => "same_unit_and_class",
            Self::SameFailureClass => "same_failure_class",
        }
    }
}

/// A validated and scored repair precedent returned by [`rank_repair_memories`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RankedRepairMemory {
    pub entry: MnemeRepairMemoryEntry,
    pub match_kind: RecallMatchKind,
    pub score: u32,
}

/// Repair dispatch enriched with bounded Mneme precedents and a deterministic digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EnrichedRepairDispatch {
    pub work_spec: RepairWorkSpec,
    pub recall_query: MnemeRecallQuery,
    pub recalled_precedents: Vec<RankedRepairMemory>,
    pub dispatch_digest: ContentId,
}

/// Validation error for malformed recall queries or memory entries.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MnemeRecallError {
    EmptyClaimUnit,
    StderrTooLarge {
        len: usize,
        max: usize,
    },
    InvalidQuerySignature {
        digest: String,
    },
    InvalidMemoryId {
        index: usize,
        memory_id: String,
    },
    InvalidFailureSignature {
        index: usize,
        digest: String,
    },
    EmptyEntryClaimUnit {
        index: usize,
    },
    EmptyWinningCommitSha {
        index: usize,
    },
    EmptyFixSummary {
        index: usize,
    },
    ConfidenceOutOfBounds {
        index: usize,
        confidence_bps: u16,
        max: u16,
    },
}

impl fmt::Display for MnemeRecallError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyClaimUnit => formatter.write_str("claim_unit must not be empty"),
            Self::StderrTooLarge { len, max } => {
                write!(formatter, "normalized stderr length {len} exceeds bound {max}")
            }
            Self::InvalidQuerySignature { digest } => {
                write!(formatter, "query failure_signature_blake3 {digest:?} is not valid 64-hex")
            }
            Self::InvalidMemoryId { index, memory_id } => {
                write!(
                    formatter,
                    "memory entry {index} memory_id {memory_id:?} is not valid 64-hex"
                )
            }
            Self::InvalidFailureSignature { index, digest } => {
                write!(
                    formatter,
                    "memory entry {index} failure_signature_blake3 {digest:?} is not valid 64-hex"
                )
            }
            Self::EmptyEntryClaimUnit { index } => {
                write!(formatter, "memory entry {index} claim_unit must not be empty")
            }
            Self::EmptyWinningCommitSha { index } => {
                write!(
                    formatter,
                    "memory entry {index} winning_commit_sha must not be empty"
                )
            }
            Self::EmptyFixSummary { index } => {
                write!(formatter, "memory entry {index} fix_summary must not be empty")
            }
            Self::ConfidenceOutOfBounds {
                index,
                confidence_bps,
                max,
            } => {
                write!(
                    formatter,
                    "memory entry {index} confidence_bps {confidence_bps} exceeds max {max}"
                )
            }
        }
    }
}

/// Deterministically derive a [`MnemeRecallQuery`] from a [`RepairWorkSpec`] and
/// bounded normalized stderr text.
pub fn build_recall_query(
    spec: &RepairWorkSpec,
    normalized_stderr: &str,
) -> Result<MnemeRecallQuery, MnemeRecallError> {
    let claim_unit = spec.claim_unit.trim();
    if claim_unit.is_empty() {
        return Err(MnemeRecallError::EmptyClaimUnit);
    }
    if normalized_stderr.len() > MAX_NORMALIZED_STDERR_BYTES {
        return Err(MnemeRecallError::StderrTooLarge {
            len: normalized_stderr.len(),
            max: MAX_NORMALIZED_STDERR_BYTES,
        });
    }

    let canonical_stderr = canonicalize_stderr(normalized_stderr);
    let matched_signal = spec.matched_signal.trim();
    let signature_fields: [(&str, &[u8]); 4] = [
        ("failure_class", spec.failure_class.as_str().as_bytes()),
        ("claim_unit", claim_unit.as_bytes()),
        ("matched_signal", matched_signal.as_bytes()),
        ("normalized_stderr", canonical_stderr.as_bytes()),
    ];
    let signature = blake3_framed_identity(FAILURE_SIGNATURE_DOMAIN, &signature_fields);

    Ok(MnemeRecallQuery {
        triage_identity: spec.triage_identity.clone(),
        failure_class: spec.failure_class,
        claim_unit: claim_unit.to_string(),
        matched_signal: matched_signal.to_string(),
        failure_signature_blake3: signature.as_str().to_string(),
    })
}

/// Validate and rank candidate [`MnemeRepairMemoryEntry`] precedents for `query`.
///
/// Results are strictly capped at `max_results.min(MAX_RECALL_RESULTS)`, ordered
/// by descending score (`ExactSignature > SameUnitAndClass > SameFailureClass`,
/// plus ChaosControl verification bonus and `confidence_bps`), with deterministic
/// ascending `memory_id` tie-breaking.
pub fn rank_repair_memories(
    query: &MnemeRecallQuery,
    entries: &[MnemeRepairMemoryEntry],
    max_results: usize,
) -> Result<Vec<RankedRepairMemory>, MnemeRecallError> {
    let query_claim_unit = query.claim_unit.trim();
    if query_claim_unit.is_empty() {
        return Err(MnemeRecallError::EmptyClaimUnit);
    }
    if !is_valid_blake3_hex(&query.failure_signature_blake3) {
        return Err(MnemeRecallError::InvalidQuerySignature {
            digest: query.failure_signature_blake3.clone(),
        });
    }

    let cap = max_results.min(MAX_RECALL_RESULTS);
    let mut ranked: Vec<RankedRepairMemory> = Vec::with_capacity(cap.saturating_add(1));

    for (index, entry) in entries.iter().enumerate() {
        validate_memory_entry(index, entry)?;

        if cap == 0 {
            continue;
        }

        if let Some((match_kind, score)) = score_memory_entry(query, query_claim_unit, entry) {
            ranked.push(RankedRepairMemory {
                entry: entry.clone(),
                match_kind,
                score,
            });
            ranked.sort_by(compare_ranked_memories);
            if ranked.len() > cap {
                ranked.truncate(cap);
            }
        }
    }

    Ok(ranked)
}

/// Build a recall query, rank candidate memories, and bind the resulting
/// [`EnrichedRepairDispatch`] with a deterministic BLAKE3 `dispatch_digest`.
pub fn enrich_repair_dispatch(
    spec: &RepairWorkSpec,
    normalized_stderr: &str,
    entries: &[MnemeRepairMemoryEntry],
    max_results: usize,
) -> Result<EnrichedRepairDispatch, MnemeRecallError> {
    let recall_query = build_recall_query(spec, normalized_stderr)?;
    let recalled_precedents = rank_repair_memories(&recall_query, entries, max_results)?;
    let dispatch_digest = compute_dispatch_digest(spec, &recall_query, &recalled_precedents);

    Ok(EnrichedRepairDispatch {
        work_spec: spec.clone(),
        recall_query,
        recalled_precedents,
        dispatch_digest,
    })
}

fn validate_memory_entry(
    index: usize,
    entry: &MnemeRepairMemoryEntry,
) -> Result<(), MnemeRecallError> {
    if !is_valid_blake3_hex(&entry.memory_id) {
        return Err(MnemeRecallError::InvalidMemoryId {
            index,
            memory_id: entry.memory_id.clone(),
        });
    }
    if !is_valid_blake3_hex(&entry.failure_signature_blake3) {
        return Err(MnemeRecallError::InvalidFailureSignature {
            index,
            digest: entry.failure_signature_blake3.clone(),
        });
    }
    if entry.claim_unit.trim().is_empty() {
        return Err(MnemeRecallError::EmptyEntryClaimUnit { index });
    }
    if entry.winning_commit_sha.trim().is_empty() {
        return Err(MnemeRecallError::EmptyWinningCommitSha { index });
    }
    if entry.fix_summary.trim().is_empty() {
        return Err(MnemeRecallError::EmptyFixSummary { index });
    }
    if entry.confidence_bps > MAX_CONFIDENCE_BPS {
        return Err(MnemeRecallError::ConfidenceOutOfBounds {
            index,
            confidence_bps: entry.confidence_bps,
            max: MAX_CONFIDENCE_BPS,
        });
    }
    Ok(())
}

fn score_memory_entry(
    query: &MnemeRecallQuery,
    query_claim_unit: &str,
    entry: &MnemeRepairMemoryEntry,
) -> Option<(RecallMatchKind, u32)> {
    let (match_kind, base_score) =
        if entry.failure_signature_blake3 == query.failure_signature_blake3 {
            (RecallMatchKind::ExactSignature, SCORE_EXACT_SIGNATURE)
        } else if entry.claim_unit.trim() == query_claim_unit
            && entry.failure_class == query.failure_class
        {
            (RecallMatchKind::SameUnitAndClass, SCORE_SAME_UNIT_AND_CLASS)
        } else if entry.failure_class == query.failure_class {
            (RecallMatchKind::SameFailureClass, SCORE_SAME_CLASS_ONLY)
        } else {
            return None;
        };

    let chaos_bonus = if entry.verified_by_chaos {
        SCORE_CHAOS_VERIFIED_BONUS
    } else {
        0
    };
    let score = base_score
        .saturating_add(chaos_bonus)
        .saturating_add(u32::from(entry.confidence_bps));
    Some((match_kind, score))
}

fn compare_ranked_memories(left: &RankedRepairMemory, right: &RankedRepairMemory) -> Ordering {
    right
        .score
        .cmp(&left.score)
        .then_with(|| left.entry.memory_id.cmp(&right.entry.memory_id))
}

fn canonicalize_stderr(input: &str) -> String {
    let trimmed = input.trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_space = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_space = false;
        }
    }
    out
}

fn compute_dispatch_digest(
    spec: &RepairWorkSpec,
    query: &MnemeRecallQuery,
    precedents: &[RankedRepairMemory],
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    update_field(&mut hasher, "domain", RECALL_DISPATCH_DOMAIN.as_bytes());
    update_field(
        &mut hasher,
        "triage_identity",
        spec.triage_identity.as_str().as_bytes(),
    );
    update_field(
        &mut hasher,
        "failure_class",
        spec.failure_class.as_str().as_bytes(),
    );
    update_field(&mut hasher, "claim_unit", spec.claim_unit.trim().as_bytes());
    update_field(
        &mut hasher,
        "reproducer_command",
        spec.reproducer_command.trim().as_bytes(),
    );
    update_field(&mut hasher, "priority", spec.priority.as_str().as_bytes());
    update_field(
        &mut hasher,
        "matched_signal",
        spec.matched_signal.trim().as_bytes(),
    );
    update_field(
        &mut hasher,
        "failure_signature_blake3",
        query.failure_signature_blake3.as_bytes(),
    );
    update_usize(&mut hasher, "precedent_count", precedents.len());

    for precedent in precedents {
        update_field(&mut hasher, "memory_id", precedent.entry.memory_id.as_bytes());
        update_field(
            &mut hasher,
            "match_kind",
            precedent.match_kind.as_str().as_bytes(),
        );
        update_field(&mut hasher, "score", &precedent.score.to_le_bytes());
        update_field(
            &mut hasher,
            "winning_commit_sha",
            precedent.entry.winning_commit_sha.as_bytes(),
        );
        update_field(
            &mut hasher,
            "confidence_bps",
            &precedent.entry.confidence_bps.to_le_bytes(),
        );
        let verified_byte: [u8; 1] = [u8::from(precedent.entry.verified_by_chaos)];
        update_field(&mut hasher, "verified_by_chaos", &verified_byte);
    }

    finish(hasher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::failure_triage::{GateFailureReceipt, RetryHistory, classify_gate_failure};
    use crate::types::CandidateId;

    fn hex64(ch: char) -> String {
        let mut out = String::with_capacity(64);
        for _ in 0..64 {
            out.push(ch);
        }
        out
    }

    fn hex64_with_suffix(prefix_char: char, suffix: &str) -> String {
        let mut out = String::with_capacity(64);
        let prefix_len = 64usize.saturating_sub(suffix.len());
        for _ in 0..prefix_len {
            out.push(prefix_char);
        }
        out.push_str(suffix);
        out
    }

    fn sample_work_spec() -> Result<RepairWorkSpec, MnemeRecallError> {
        let candidate_id = match CandidateId::new("cand-p4-mneme") {
            Ok(id) => id,
            Err(_) => return Err(MnemeRecallError::EmptyClaimUnit),
        };
        let stack_identity = match ContentId::from_blake3_hex(hex64('a')) {
            Ok(id) => id,
            Err(_) => return Err(MnemeRecallError::EmptyClaimUnit),
        };
        let receipt = GateFailureReceipt {
            candidate_id,
            stack_identity,
            gate_id: "cargo-test".to_string(),
            target_unit: "crates/kiln-ci-core".to_string(),
            exit_code: Some(101),
            timed_out: false,
            oom_killed: false,
            base_moved: false,
            command: "cargo test -p kiln-ci-core".to_string(),
        };
        match classify_gate_failure(
            &receipt,
            "error[E0308]: mismatched types in mneme_recall",
            &RetryHistory::default(),
        ) {
            Ok(spec) => Ok(spec),
            Err(_) => Err(MnemeRecallError::EmptyClaimUnit),
        }
    }

    fn make_entry(
        memory_id: String,
        failure_class: FailureClass,
        failure_signature_blake3: String,
        claim_unit: &str,
        confidence_bps: u16,
        verified_by_chaos: bool,
    ) -> MnemeRepairMemoryEntry {
        MnemeRepairMemoryEntry {
            memory_id,
            failure_class,
            failure_signature_blake3,
            claim_unit: claim_unit.to_string(),
            winning_commit_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
            fix_summary: "Aligned type signature and added regression test".to_string(),
            confidence_bps,
            verified_by_chaos,
        }
    }

    #[test]
    fn exact_signature_recall_beats_same_unit_and_chaos_bonus() -> Result<(), MnemeRecallError> {
        let spec = sample_work_spec()?;
        let stderr = "  ERROR[E0308]:  mismatched types in mneme_recall \n";
        let query = build_recall_query(&spec, stderr)?;

        let exact_low_conf = make_entry(
            hex64('1'),
            FailureClass::DeterministicRegression,
            query.failure_signature_blake3.clone(),
            "crates/other-crate",
            100,
            false,
        );
        let same_unit_high_conf_chaos = make_entry(
            hex64('2'),
            FailureClass::DeterministicRegression,
            hex64('b'),
            "crates/kiln-ci-core",
            10_000,
            true,
        );
        let same_class_only_chaos = make_entry(
            hex64('3'),
            FailureClass::DeterministicRegression,
            hex64('c'),
            "crates/kiln-cli",
            10_000,
            true,
        );
        let unrelated_class = make_entry(
            hex64('4'),
            FailureClass::StaleBase,
            hex64('d'),
            "crates/kiln-ci-core",
            10_000,
            true,
        );

        let ranked = rank_repair_memories(
            &query,
            &[
                unrelated_class,
                same_class_only_chaos,
                same_unit_high_conf_chaos,
                exact_low_conf,
            ],
            8,
        )?;

        assert_eq!(ranked.len(), 3);
        let first = ranked.first().ok_or(MnemeRecallError::EmptyClaimUnit)?;
        let second = ranked.get(1).ok_or(MnemeRecallError::EmptyClaimUnit)?;
        let third = ranked.get(2).ok_or(MnemeRecallError::EmptyClaimUnit)?;

        assert_eq!(first.entry.memory_id, hex64('1'));
        assert_eq!(first.match_kind, RecallMatchKind::ExactSignature);
        assert_eq!(second.entry.memory_id, hex64('2'));
        assert_eq!(second.match_kind, RecallMatchKind::SameUnitAndClass);
        assert_eq!(third.entry.memory_id, hex64('3'));
        assert_eq!(third.match_kind, RecallMatchKind::SameFailureClass);
        assert!(first.score > second.score);
        assert!(second.score > third.score);
        Ok(())
    }

    #[test]
    fn same_unit_fallback_and_chaos_verification_bonus() -> Result<(), MnemeRecallError> {
        let spec = sample_work_spec()?;
        let query = build_recall_query(&spec, "assertion failed: expected 42")?;

        let same_unit_unverified = make_entry(
            hex64('1'),
            FailureClass::DeterministicRegression,
            hex64('b'),
            "crates/kiln-ci-core",
            4_000,
            false,
        );
        let same_class_chaos = make_entry(
            hex64('2'),
            FailureClass::DeterministicRegression,
            hex64('c'),
            "crates/kiln-fleet",
            2_000,
            true,
        );
        let same_class_unverified_high_conf = make_entry(
            hex64('3'),
            FailureClass::DeterministicRegression,
            hex64('d'),
            "crates/kiln-fleet",
            9_500,
            false,
        );

        let ranked = rank_repair_memories(
            &query,
            &[
                same_class_unverified_high_conf,
                same_class_chaos,
                same_unit_unverified,
            ],
            8,
        )?;

        assert_eq!(ranked.len(), 3);
        let first = ranked.first().ok_or(MnemeRecallError::EmptyClaimUnit)?;
        let second = ranked.get(1).ok_or(MnemeRecallError::EmptyClaimUnit)?;
        let third = ranked.get(2).ok_or(MnemeRecallError::EmptyClaimUnit)?;

        // Same-unit fallback beats same-class-only even with Chaos bonus.
        assert_eq!(first.entry.memory_id, hex64('1'));
        assert_eq!(first.match_kind, RecallMatchKind::SameUnitAndClass);
        // ChaosControl verification bonus beats higher unverified confidence in same tier.
        assert_eq!(second.entry.memory_id, hex64('2'));
        assert_eq!(second.match_kind, RecallMatchKind::SameFailureClass);
        assert_eq!(third.entry.memory_id, hex64('3'));
        assert_eq!(third.match_kind, RecallMatchKind::SameFailureClass);
        assert!(second.score > third.score);
        Ok(())
    }

    #[test]
    fn truncates_results_to_max_recall_bound() -> Result<(), MnemeRecallError> {
        let spec = sample_work_spec()?;
        let query = build_recall_query(&spec, "panic-free failure stderr")?;

        let mut entries = Vec::new();
        for idx in 0..12u16 {
            let suffix = alloc::format!("{idx:02x}");
            entries.push(make_entry(
                hex64_with_suffix('0', &suffix),
                FailureClass::DeterministicRegression,
                hex64('f'),
                "crates/kiln-ci-core",
                5_000u16.saturating_add(idx),
                false,
            ));
        }

        // Requesting more than MAX_RECALL_RESULTS is capped at MAX_RECALL_RESULTS (8).
        let capped = rank_repair_memories(&query, &entries, 100)?;
        assert_eq!(capped.len(), MAX_RECALL_RESULTS);

        // Highest confidence entry (idx = 11 -> 0b) is first.
        let top = capped.first().ok_or(MnemeRecallError::EmptyClaimUnit)?;
        assert_eq!(top.entry.memory_id, hex64_with_suffix('0', "0b"));

        // Requesting fewer than MAX_RECALL_RESULTS respects the caller limit.
        let small = rank_repair_memories(&query, &entries, 3)?;
        assert_eq!(small.len(), 3);

        // Zero limit returns empty while still validating entries.
        let empty = rank_repair_memories(&query, &entries, 0)?;
        assert!(empty.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_invalid_digests_and_confidence_out_of_bounds() -> Result<(), MnemeRecallError> {
        let spec = sample_work_spec()?;
        let query = build_recall_query(&spec, "stderr")?;

        let bad_memory_id = make_entry(
            "not-a-64-hex-digest".to_string(),
            FailureClass::DeterministicRegression,
            hex64('a'),
            "crates/kiln-ci-core",
            5_000,
            false,
        );
        assert_eq!(
            rank_repair_memories(&query, &[bad_memory_id], 8),
            Err(MnemeRecallError::InvalidMemoryId {
                index: 0,
                memory_id: "not-a-64-hex-digest".to_string(),
            })
        );

        let bad_sig = make_entry(
            hex64('1'),
            FailureClass::DeterministicRegression,
            "ABCDEF".to_string(),
            "crates/kiln-ci-core",
            5_000,
            false,
        );
        assert_eq!(
            rank_repair_memories(&query, &[bad_sig], 8),
            Err(MnemeRecallError::InvalidFailureSignature {
                index: 0,
                digest: "ABCDEF".to_string(),
            })
        );

        let over_conf = make_entry(
            hex64('1'),
            FailureClass::DeterministicRegression,
            hex64('a'),
            "crates/kiln-ci-core",
            MAX_CONFIDENCE_BPS.saturating_add(1),
            false,
        );
        assert_eq!(
            rank_repair_memories(&query, &[over_conf], 8),
            Err(MnemeRecallError::ConfidenceOutOfBounds {
                index: 0,
                confidence_bps: 10_001,
                max: MAX_CONFIDENCE_BPS,
            })
        );

        let mut bad_query = query.clone();
        bad_query.failure_signature_blake3 = "short".to_string();
        assert_eq!(
            rank_repair_memories(&bad_query, &[], 8),
            Err(MnemeRecallError::InvalidQuerySignature {
                digest: "short".to_string(),
            })
        );

        let oversized_stderr = "z".repeat(MAX_NORMALIZED_STDERR_BYTES + 1);
        assert_eq!(
            build_recall_query(&spec, &oversized_stderr),
            Err(MnemeRecallError::StderrTooLarge {
                len: MAX_NORMALIZED_STDERR_BYTES + 1,
                max: MAX_NORMALIZED_STDERR_BYTES,
            })
        );

        let mut empty_unit_spec = spec;
        empty_unit_spec.claim_unit = "   ".to_string();
        assert_eq!(
            build_recall_query(&empty_unit_spec, "stderr"),
            Err(MnemeRecallError::EmptyClaimUnit)
        );
        Ok(())
    }

    #[test]
    fn deterministic_ordering_and_dispatch_digest_across_shuffled_inputs()
    -> Result<(), MnemeRecallError> {
        let spec = sample_work_spec()?;
        let stderr_a = "Error:   test failed at line 42\n";
        let stderr_b = "  error: test failed at line 42 ";
        let query_a = build_recall_query(&spec, stderr_a)?;
        let query_b = build_recall_query(&spec, stderr_b)?;
        assert_eq!(
            query_a.failure_signature_blake3,
            query_b.failure_signature_blake3
        );

        // Three entries with identical scores to verify deterministic tie-breaking by memory_id.
        let tie_c = make_entry(
            hex64('c'),
            FailureClass::DeterministicRegression,
            hex64('9'),
            "crates/kiln-ci-core",
            7_500,
            true,
        );
        let tie_a = make_entry(
            hex64('a'),
            FailureClass::DeterministicRegression,
            hex64('9'),
            "crates/kiln-ci-core",
            7_500,
            true,
        );
        let tie_b = make_entry(
            hex64('b'),
            FailureClass::DeterministicRegression,
            hex64('9'),
            "crates/kiln-ci-core",
            7_500,
            true,
        );
        let exact = make_entry(
            hex64('f'),
            FailureClass::DeterministicRegression,
            query_a.failure_signature_blake3.clone(),
            "crates/kiln-ci-core",
            5_000,
            false,
        );

        let order_1 = [tie_c.clone(), exact.clone(), tie_a.clone(), tie_b.clone()];
        let order_2 = [tie_b, tie_a, tie_c, exact];

        let dispatch_1 = enrich_repair_dispatch(&spec, stderr_a, &order_1, MAX_RECALL_RESULTS)?;
        let dispatch_2 = enrich_repair_dispatch(&spec, stderr_b, &order_2, MAX_RECALL_RESULTS)?;

        assert_eq!(dispatch_1, dispatch_2);
        assert_eq!(dispatch_1.dispatch_digest, dispatch_2.dispatch_digest);
        assert_eq!(dispatch_1.dispatch_digest.as_str().len(), 64);

        let ids: Vec<&str> = dispatch_1
            .recalled_precedents
            .iter()
            .map(|item| item.entry.memory_id.as_str())
            .collect();
        assert_eq!(
            ids,
            alloc::vec![
                hex64('f').as_str(),
                hex64('a').as_str(),
                hex64('b').as_str(),
                hex64('c').as_str(),
            ]
        );
        Ok(())
    }
}
