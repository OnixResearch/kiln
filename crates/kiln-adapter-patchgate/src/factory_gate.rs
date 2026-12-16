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
    pub commit_sha: String,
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
    pub commit_sha: String,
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

/// Return `true` if `text` matches a disallowed secret or credential pattern.
#[must_use]
pub fn contains_secret_pattern(text: &str) -> bool {
    const LITERAL_MARKERS: [&str; 17] = [
        "-----BEGIN ",
        "PRIVATE KEY-----",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AKIA",
        "ASIA",
        "sk-ant-",
        "sk-proj-",
        "xoxb-",
        "xoxp-",
        "AIza",
        "glpat-",
        "Bearer ",
    ];
    if LITERAL_MARKERS.iter().any(|marker| text.contains(marker)) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    for key in [
        "password=",
        "passwd=",
        "secret=",
        "api_key=",
        "apikey=",
        "access_token=",
        "auth_token=",
        "private_key=",
        "authorization: basic ",
        "authorization: bearer ",
    ] {
        if lower.contains(key) {
            return true;
        }
    }
    false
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
            commit_sha: "deadbeef0123456789abcdef0123456789abcdef".to_string(),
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
}
