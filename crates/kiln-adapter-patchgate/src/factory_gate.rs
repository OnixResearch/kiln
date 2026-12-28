//! Multi-forge zero-drift admission adapter unifying GitHub, Radicle COBs,
//! Tangled, and Patchgate behind one secret-screened zero-drift gate
//! (`vein` + `octet` + `kamacite` + `cairn`).
//!
//! Enforces:
//! 1. **Fail-closed secret screening**: rejects any candidate metadata, author,
//!    summary, ref, or changed path containing secret/credential patterns
//!    without echoing the secret value in diagnostics.
//! 2. **Zero-drift proof**: requires all four upstream gates (`vein_equiv_ok`,
//!    `octet_seams_ok`, `kamacite_valid`, `cairn_drift_clean`) plus a valid
//!    BLAKE3 `evidence_digest`.
//! 3. **Deterministic canonical receipt**: produces a domain-separated BLAKE3
//!    `receipt_identity` bound to the forge, repository, change, and zero-drift
//!    evidence.

use kiln_provider_api::PortResult;
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use crate::domain;
use crate::profile::{PatchgateProfile, validate_profile};

/// Versioned schema identifier for multi-forge zero-drift admission receipts.
pub const FACTORY_GATE_SCHEMA: &str = "kiln.patchgate.factory-gate.v1";

/// Maximum accepted UTF-8 bytes for short identifier tokens.
pub const MAX_GATE_TOKEN_BYTES: usize = 256;

/// Maximum accepted UTF-8 bytes for candidate summaries.
pub const MAX_GATE_SUMMARY_BYTES: usize = 2_048;

/// Maximum number of changed paths inspected per candidate.
pub const MAX_GATE_CHANGED_PATHS: usize = 1_024;

const RECEIPT_DOMAIN: &[u8] = b"kiln.patchgate.factory-gate-receipt.v1\0";

/// Supported source forges unified behind the zero-drift factory gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceForge {
    GitHub,
    RadicleCob,
    Tangled,
    Patchgate,
}

impl SourceForge {
    /// Canonical `snake_case` identifier for receipts and audit logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::RadicleCob => "radicle_cob",
            Self::Tangled => "tangled",
            Self::Patchgate => "patchgate",
        }
    }
}

/// Combined zero-drift gate evidence required across all four upstream verifiers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriftCheckEvidence {
    /// `compiler-lab vein-equiv` equivalence proof passed.
    pub vein_equiv_ok: bool,
    /// `cargo-octet seams --fail-on-weaker-drift` seam check passed.
    pub octet_seams_ok: bool,
    /// `kamacite-validate` contract check passed.
    pub kamacite_valid: bool,
    /// `cairn` drift check reported zero drift.
    pub cairn_drift_clean: bool,
    /// Canonical BLAKE3 digest of the combined verification bundle.
    pub evidence_digest: ContentId,
}

/// Incoming patch or commit candidate from any supported forge.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiForgeCandidate {
    pub forge: SourceForge,
    pub repository: String,
    pub change_ref: String,
    pub commit_sha: kiln_types::GitRevision,
    pub author: String,
    pub summary: String,
    pub changed_paths: Vec<String>,
    pub drift_evidence: DriftCheckEvidence,
}

/// Sealed zero-drift admission receipt emitted only when secret screening and
/// all four drift gates pass.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryGateReceipt {
    pub schema: String,
    pub forge: SourceForge,
    pub repository: String,
    pub change_ref: String,
    pub commit_sha: kiln_types::GitRevision,
    pub secret_screen_clean: bool,
    pub zero_drift_verified: bool,
    pub evidence_digest: ContentId,
    pub receipt_identity: ContentId,
}

/// Admit a [`MultiForgeCandidate`] through secret screening and the 4-way
/// zero-drift gate (`vein` + `octet` + `kamacite` + `cairn`).
///
/// # Errors
/// Returns [`kiln_provider_api::PortFailure::Domain`] if any field violates
/// bounds, contains a disallowed secret pattern, or lacks any zero-drift proof.
pub fn admit_multiforge_candidate(
    candidate: &MultiForgeCandidate,
) -> PortResult<FactoryGateReceipt> {
    validate_repository(&candidate.repository)?;
    validate_token(&candidate.change_ref, "patchgate_change_ref")?;
    validate_token(&candidate.commit_sha, "patchgate_commit_sha")?;
    validate_bounded_line(&candidate.author, MAX_GATE_TOKEN_BYTES, "patchgate_author")?;
    validate_bounded_text(
        &candidate.summary,
        MAX_GATE_SUMMARY_BYTES,
        "patchgate_summary",
    )?;

    if candidate.changed_paths.is_empty() || candidate.changed_paths.len() > MAX_GATE_CHANGED_PATHS
    {
        return Err(domain(
            "patchgate_changed_paths_bound",
            "Multi-forge candidate changed_paths must be non-empty and within bound",
        ));
    }

    // 1. Fail-closed secret screening across all candidate text surfaces.
    screen_secret_field(&candidate.change_ref, "change_ref")?;
    screen_secret_field(&candidate.author, "author")?;
    screen_secret_field(&candidate.summary, "summary")?;
    for path in &candidate.changed_paths {
        validate_token(path, "patchgate_changed_path")?;
        screen_secret_field(path, "changed_paths")?;
    }

    // 2. Fail-closed zero-drift verification across vein + octet + kamacite + cairn.
    candidate
        .drift_evidence
        .evidence_digest
        .validate()
        .map_err(kiln_provider_api::PortFailure::Domain)?;
    if !candidate.drift_evidence.vein_equiv_ok {
        return Err(domain(
            "patchgate_vein_drift",
            "Candidate failed compiler-lab vein-equiv zero-drift gate",
        ));
    }
    if !candidate.drift_evidence.octet_seams_ok {
        return Err(domain(
            "patchgate_octet_seam_drift",
            "Candidate failed cargo-octet seams --fail-on-weaker-drift gate",
        ));
    }
    if !candidate.drift_evidence.kamacite_valid {
        return Err(domain(
            "patchgate_kamacite_invalid",
            "Candidate failed kamacite-validate gate",
        ));
    }
    if !candidate.drift_evidence.cairn_drift_clean {
        return Err(domain(
            "patchgate_cairn_drift",
            "Candidate failed Cairn zero-drift verification gate",
        ));
    }

    // 3. Seal canonical deterministic BLAKE3 receipt identity.
    let receipt_identity = compute_receipt_identity(candidate)?;

    Ok(FactoryGateReceipt {
        schema: FACTORY_GATE_SCHEMA.to_string(),
        forge: candidate.forge,
        repository: candidate.repository.clone(),
        change_ref: candidate.change_ref.clone(),
        commit_sha: candidate.commit_sha.clone(),
        secret_screen_clean: true,
        zero_drift_verified: true,
        evidence_digest: candidate.drift_evidence.evidence_digest.clone(),
        receipt_identity,
    })
}

/// Validate both the pinned [`PatchgateProfile`] and a [`MultiForgeCandidate`].
///
/// # Errors
/// Returns [`kiln_provider_api::PortFailure`] if profile or candidate admission fails.
pub fn admit_multiforge_with_profile(
    profile: &PatchgateProfile,
    candidate: &MultiForgeCandidate,
) -> PortResult<FactoryGateReceipt> {
    validate_profile(profile)?;
    admit_multiforge_candidate(candidate)
}

/// Minimum distinct builders required for `VerifiedBitForBit` quorum admission.
pub const MIN_QUORUM_BUILDERS: u8 = 2;

/// `VerifiedBitForBit` multi-builder quorum proof required by the unified
/// Wave 8 multi-forge merge-train gate (`r[derive.w8.multiforge_gate]`).
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuorumBitForBitEvidence {
    pub verified_bit_for_bit: bool,
    pub distinct_builders: u8,
    pub quorum_receipt_digest: ContentId,
}

/// Complete multi-forge merge-train admission request combining candidate
/// metadata, 4-way zero-drift checks, and `VerifiedBitForBit` quorum proof.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedMergeTrainRequest {
    pub candidate: MultiForgeCandidate,
    pub quorum: QuorumBitForBitEvidence,
}

/// Structured CDEvents emission hint emitted on BOTH admission and fail-closed
/// rejection (never containing raw secret text).
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event_kind", rename_all = "snake_case")]
pub enum MultiForgeCdEventHint {
    MergeTrainAdmitted {
        forge: SourceForge,
        subject_detail: String,
    },
    MergeTrainRejected {
        forge: SourceForge,
        failure_code: String,
        subject_detail: String,
    },
}

/// Result of evaluating the unified Wave 8 multi-forge merge-train gate across
/// GitHub, Radicle COBs, Tangled, and Patchgate.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedMergeTrainDecision {
    pub admitted: bool,
    pub trunk_mutated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<FactoryGateReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quorum_receipt_digest: Option<ContentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
    pub cdevents_hint: MultiForgeCdEventHint,
}

/// Evaluate the unified multi-forge merge-train gate fail-closed:
/// 1. `secret-screen` across candidate fields (never echoing secrets).
/// 2. 4-way zero-drift (`vein` + `octet` + `kamacite` + `cairn`).
/// 3. `VerifiedBitForBit` quorum (`distinct_builders >= 2` + canonical digest).
/// 4. Always returns a structured [`MultiForgeCdEventHint`] so failures emit a
///    failure CDEvent without mutating trunk.
// r[impl derive.w8.multiforge_gate]
#[must_use]
pub fn evaluate_unified_multiforge_merge_train_gate(
    request: &UnifiedMergeTrainRequest,
) -> UnifiedMergeTrainDecision {
    let forge = request.candidate.forge;
    let receipt = match admit_multiforge_candidate(&request.candidate) {
        Ok(receipt) => receipt,
        Err(err) => {
            let code = match err {
                kiln_provider_api::PortFailure::Domain(diag) => diag.code,
                kiln_provider_api::PortFailure::Infrastructure(inf)
                | kiln_provider_api::PortFailure::Retryable(inf)
                | kiln_provider_api::PortFailure::TimedOut(inf)
                | kiln_provider_api::PortFailure::Cancelled(inf)
                | kiln_provider_api::PortFailure::Unknown(inf) => inf.code,
            };
            let subject_detail = format!("{}-{}", forge.as_str(), code);
            return UnifiedMergeTrainDecision {
                admitted: false,
                trunk_mutated: false,
                receipt: None,
                quorum_receipt_digest: None,
                failure_code: Some(code.clone()),
                cdevents_hint: MultiForgeCdEventHint::MergeTrainRejected {
                    forge,
                    failure_code: code,
                    subject_detail,
                },
            };
        }
    };

    let quorum_failure: Option<&'static str> = if !request.quorum.verified_bit_for_bit {
        Some("patchgate_quorum_not_verified_bit_for_bit")
    } else if request.quorum.distinct_builders < MIN_QUORUM_BUILDERS {
        Some("patchgate_quorum_insufficient_builders")
    } else if request.quorum.quorum_receipt_digest.validate().is_err() {
        Some("patchgate_quorum_invalid_digest")
    } else {
        None
    };

    if let Some(code) = quorum_failure {
        let code_owned = code.to_owned();
        let subject_detail = format!("{}-{code}", forge.as_str());
        return UnifiedMergeTrainDecision {
            admitted: false,
            trunk_mutated: false,
            receipt: None,
            quorum_receipt_digest: None,
            failure_code: Some(code_owned.clone()),
            cdevents_hint: MultiForgeCdEventHint::MergeTrainRejected {
                forge,
                failure_code: code_owned,
                subject_detail,
            },
        };
    }

    let subject_detail = format!("{}-verified", forge.as_str());
    UnifiedMergeTrainDecision {
        admitted: true,
        trunk_mutated: false,
        receipt: Some(receipt),
        quorum_receipt_digest: Some(request.quorum.quorum_receipt_digest.clone()),
        failure_code: None,
        cdevents_hint: MultiForgeCdEventHint::MergeTrainAdmitted {
            forge,
            subject_detail,
        },
    }
}

/// Return `true` if `text` matches a disallowed secret or credential pattern.
#[must_use]
pub fn contains_secret_pattern(text: &str) -> bool {
    kiln_types::contains_secret_pattern(text)
}

fn screen_secret_field(value: &str, field_name: &str) -> PortResult<()> {
    if contains_secret_pattern(value) {
        return Err(domain(
            "patchgate_secret_leak",
            &format!(
                "Disallowed secret pattern detected in multi-forge field `{field_name}`; refused fail-closed"
            ),
        ));
    }
    Ok(())
}

fn compute_receipt_identity(candidate: &MultiForgeCandidate) -> PortResult<ContentId> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(RECEIPT_DOMAIN);
    hash_len_prefixed(&mut hasher, FACTORY_GATE_SCHEMA.as_bytes())?;
    hash_len_prefixed(&mut hasher, candidate.forge.as_str().as_bytes())?;
    hash_len_prefixed(&mut hasher, candidate.repository.as_bytes())?;
    hash_len_prefixed(&mut hasher, candidate.change_ref.as_bytes())?;
    hash_len_prefixed(&mut hasher, candidate.commit_sha.as_bytes())?;
    hash_len_prefixed(&mut hasher, candidate.author.as_bytes())?;
    hash_len_prefixed(
        &mut hasher,
        candidate.drift_evidence.evidence_digest.as_str().as_bytes(),
    )?;

    let mut sorted_paths: Vec<&str> = candidate.changed_paths.iter().map(String::as_str).collect();
    sorted_paths.sort_unstable();
    let path_count = u64::try_from(sorted_paths.len())
        .map_err(|_| domain("patchgate_count_overflow", "Changed path count overflow"))?;
    hasher.update(&path_count.to_be_bytes());
    for path in sorted_paths {
        hash_len_prefixed(&mut hasher, path.as_bytes())?;
    }

    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
        .map_err(kiln_provider_api::PortFailure::Domain)
}

fn hash_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) -> PortResult<()> {
    let len = u64::try_from(bytes.len())
        .map_err(|_| domain("patchgate_len_overflow", "Encoded field length overflow"))?;
    hasher.update(&len.to_be_bytes());
    hasher.update(bytes);
    Ok(())
}

fn validate_repository(repo: &str) -> PortResult<()> {
    validate_token(repo, "patchgate_repository")?;
    let Some((owner, name)) = repo.split_once('/') else {
        return Err(domain(
            "patchgate_repository",
            "Repository must be in '<owner>/<repo>' format",
        ));
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return Err(domain(
            "patchgate_repository",
            "Repository must be in '<owner>/<repo>' format",
        ));
    }
    Ok(())
}

fn validate_token(value: &str, code: &str) -> PortResult<()> {
    if value.is_empty()
        || value.len() > MAX_GATE_TOKEN_BYTES
        || value
            .bytes()
            .any(|b| b == 0 || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(domain(
            code,
            "Token field must be bounded non-empty text without whitespace or control chars",
        ));
    }
    Ok(())
}

fn validate_bounded_line(value: &str, max_bytes: usize, code: &str) -> PortResult<()> {
    if value.trim().is_empty() || value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err(domain(
            code,
            "Line field must be bounded non-empty text without control characters",
        ));
    }
    Ok(())
}

fn validate_bounded_text(value: &str, max_bytes: usize, code: &str) -> PortResult<()> {
    if value.trim().is_empty()
        || value.len() > max_bytes
        || value.chars().any(|c| c.is_control() && c != '\n')
    {
        return Err(domain(
            code,
            "Text field must be bounded non-empty text without disallowed control characters",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_digest() -> ContentId {
        ContentId::from_blake3_hex("c".repeat(64)).unwrap_or_else(|_| unreachable!())
    }

    fn clean_candidate(forge: SourceForge) -> MultiForgeCandidate {
        MultiForgeCandidate {
            forge,
            repository: "OnixResearch/kiln".to_string(),
            change_ref: match forge {
                SourceForge::GitHub => "pr/420".to_string(),
                SourceForge::RadicleCob => "rad:z3gqcJUoA1n9HaHKufZs5FCSGgv5/patch/12".to_string(),
                SourceForge::Tangled => "knot/aspen/pr-77".to_string(),
                SourceForge::Patchgate => "patchgate/change-55".to_string(),
            },
            commit_sha: kiln_types::GitRevision::new("deadbeef0123456789abcdef0123456789abcdef")
                .unwrap_or_else(|_| unreachable!()),
            author: "brittonr".to_string(),
            summary: "Wave 8 autonomous factory zero-drift verification".to_string(),
            changed_paths: vec![
                "crates/kiln-adapter-patchgate/src/factory_gate.rs".to_string(),
                "crates/kiln-adapter-patchgate/src/lib.rs".to_string(),
            ],
            drift_evidence: DriftCheckEvidence {
                vein_equiv_ok: true,
                octet_seams_ok: true,
                kamacite_valid: true,
                cairn_drift_clean: true,
                evidence_digest: sample_digest(),
            },
        }
    }

    #[test]
    fn all_four_forges_admit_deterministically_when_clean_and_zero_drift() {
        for forge in [
            SourceForge::GitHub,
            SourceForge::RadicleCob,
            SourceForge::Tangled,
            SourceForge::Patchgate,
        ] {
            let candidate = clean_candidate(forge);
            let receipt_a =
                admit_multiforge_candidate(&candidate).unwrap_or_else(|e| unreachable!("{e:?}"));
            let mut permuted = candidate;
            permuted.changed_paths.reverse();
            let receipt_b =
                admit_multiforge_candidate(&permuted).unwrap_or_else(|e| unreachable!("{e:?}"));

            assert_eq!(receipt_a, receipt_b);
            assert_eq!(receipt_a.schema, FACTORY_GATE_SCHEMA);
            assert_eq!(receipt_a.forge, forge);
            assert!(receipt_a.secret_screen_clean);
            assert!(receipt_a.zero_drift_verified);
        }
    }

    #[test]
    fn secret_leak_and_any_failed_drift_gate_refuse_fail_closed() {
        let mut leaked = clean_candidate(SourceForge::GitHub);
        leaked.summary = "fix auth using ghp_1234567890abcdefghijklmnop".to_string();
        let err = admit_multiforge_candidate(&leaked)
            .err()
            .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            err,
            kiln_provider_api::PortFailure::Domain(ref diag)
                if diag.code == "patchgate_secret_leak" && !diag.message.contains("ghp_")
        ));

        for (mutator, expected_code) in [
            (
                (|c: &mut MultiForgeCandidate| c.drift_evidence.vein_equiv_ok = false)
                    as fn(&mut MultiForgeCandidate),
                "patchgate_vein_drift",
            ),
            (
                |c: &mut MultiForgeCandidate| c.drift_evidence.octet_seams_ok = false,
                "patchgate_octet_seam_drift",
            ),
            (
                |c: &mut MultiForgeCandidate| c.drift_evidence.kamacite_valid = false,
                "patchgate_kamacite_invalid",
            ),
            (
                |c: &mut MultiForgeCandidate| c.drift_evidence.cairn_drift_clean = false,
                "patchgate_cairn_drift",
            ),
        ] {
            let mut candidate = clean_candidate(SourceForge::Patchgate);
            mutator(&mut candidate);
            let err = admit_multiforge_candidate(&candidate)
                .err()
                .unwrap_or_else(|| unreachable!());
            assert!(matches!(
                err,
                kiln_provider_api::PortFailure::Domain(ref diag) if diag.code == expected_code
            ));
        }
    }

    // r[verify derive.w8.multiforge_gate]
    #[test]
    fn unified_multiforge_merge_train_gate_requires_quorum_and_emits_cdevents_hints() {
        let valid_quorum = QuorumBitForBitEvidence {
            verified_bit_for_bit: true,
            distinct_builders: 2,
            quorum_receipt_digest: ContentId::from_blake3_hex("d".repeat(64))
                .unwrap_or_else(|_| unreachable!()),
        };

        for forge in [
            SourceForge::GitHub,
            SourceForge::RadicleCob,
            SourceForge::Tangled,
            SourceForge::Patchgate,
        ] {
            let decision =
                evaluate_unified_multiforge_merge_train_gate(&UnifiedMergeTrainRequest {
                    candidate: clean_candidate(forge),
                    quorum: valid_quorum.clone(),
                });
            assert!(decision.admitted);
            assert!(decision.receipt.is_some());
            assert_eq!(
                decision.cdevents_hint,
                MultiForgeCdEventHint::MergeTrainAdmitted {
                    forge,
                    subject_detail: format!("{}-verified", forge.as_str()),
                }
            );
        }

        // Unverified bit-for-bit quorum fails closed with structured rejection CDEvent hint.
        let mut unverified_quorum = valid_quorum.clone();
        unverified_quorum.verified_bit_for_bit = false;
        let rejected = evaluate_unified_multiforge_merge_train_gate(&UnifiedMergeTrainRequest {
            candidate: clean_candidate(SourceForge::RadicleCob),
            quorum: unverified_quorum,
        });
        assert!(!rejected.admitted);
        assert!(!rejected.trunk_mutated);
        assert!(rejected.receipt.is_none());
        assert!(matches!(
            rejected.cdevents_hint,
            MultiForgeCdEventHint::MergeTrainRejected {
                forge: SourceForge::RadicleCob,
                ref failure_code,
                ..
            } if failure_code == "patchgate_quorum_not_verified_bit_for_bit"
        ));

        // Single-builder quorum fails closed.
        let mut single_builder = valid_quorum.clone();
        single_builder.distinct_builders = 1;
        let single_rej = evaluate_unified_multiforge_merge_train_gate(&UnifiedMergeTrainRequest {
            candidate: clean_candidate(SourceForge::Tangled),
            quorum: single_builder,
        });
        assert!(!single_rej.admitted);
        assert_eq!(
            single_rej.failure_code.as_deref(),
            Some("patchgate_quorum_insufficient_builders")
        );

        // Secret leak in changed_paths fails closed with structured failure CDEvent hint and no echo.
        let mut leaked_path = clean_candidate(SourceForge::GitHub);
        leaked_path
            .changed_paths
            .push("secrets/sk-ant-api03-supersecret".to_owned());
        let leak_rej = evaluate_unified_multiforge_merge_train_gate(&UnifiedMergeTrainRequest {
            candidate: leaked_path,
            quorum: valid_quorum,
        });
        assert!(!leak_rej.admitted);
        assert!(!leak_rej.trunk_mutated);
        match leak_rej.cdevents_hint {
            MultiForgeCdEventHint::MergeTrainRejected {
                failure_code,
                subject_detail,
                ..
            } => {
                assert_eq!(failure_code, "patchgate_secret_leak");
                assert!(!subject_detail.contains("sk-ant-"));
            }
            MultiForgeCdEventHint::MergeTrainAdmitted { .. } => unreachable!(),
        }
    }
}
