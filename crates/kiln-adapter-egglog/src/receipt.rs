//! Deterministic BLAKE3 proof receipts and `kiln-core` observation bindings.

use kiln_review_core::semantic_merge::{
    ArtifactKind, AttemptBinding, BoundArtifact, CheckerIdentity, CheckerObservation,
    CheckerVerdict, EvidenceKind, ExhaustionBound, RequestBinding, artifact_binding,
};
use kiln_types::{Alias, ContentId};
use serde::{Deserialize, Serialize};

use crate::egraph::SaturationStats;

/// Schema version for Kiln Egglog equality-saturation proof receipts.
pub const EGGLOG_PROOF_RECEIPT_SCHEMA: &str = "kiln.egglog-proof-receipt.v1";
/// Explicit non-claim boundary carried on every Egglog receipt.
pub const EGGLOG_PROOF_NON_CLAIM: &str = "Equality saturation proves algebraic/structural equivalence only under the admitted rewrite rules and bounds; it never grants merge authority or replaces execution tests.";

/// Canonical BLAKE3-bound receipt emitted by an Egglog checker run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgglogProofReceipt {
    pub schema: String,
    pub mode: String,
    pub verdict: CheckerVerdict,
    pub rounds: usize,
    pub eclasses: usize,
    pub enodes: usize,
    pub rules_fired: usize,
    pub exhausted: Option<ExhaustionBound>,
    pub counterexamples: Vec<String>,
    pub non_claim: String,
    pub proof_digest: ContentId,
}

impl EgglogProofReceipt {
    /// Construct and hash a deterministic receipt from saturation results.
    #[must_use]
    pub fn build(
        mode: &str,
        verdict: CheckerVerdict,
        stats: &SaturationStats,
        counterexamples: Vec<String>,
    ) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(EGGLOG_PROOF_RECEIPT_SCHEMA.as_bytes());
        hasher.update(b"\0");
        hasher.update(mode.as_bytes());
        hasher.update(b"\0");
        let verdict_json = serde_json::to_string(&verdict).unwrap_or_default();
        hasher.update(verdict_json.as_bytes());
        hasher.update(b"\0");
        hasher.update(&stats.rounds.to_le_bytes());
        hasher.update(&stats.eclasses.to_le_bytes());
        hasher.update(&stats.enodes.to_le_bytes());
        hasher.update(&stats.rules_fired.to_le_bytes());
        for cex in &counterexamples {
            hasher.update(b"\x1f");
            hasher.update(cex.as_bytes());
        }
        let hex = hasher.finalize().to_hex().to_string();
        let proof_digest = ContentId::from_blake3_hex(&hex).unwrap_or_else(|_| unreachable!());
        Self {
            schema: EGGLOG_PROOF_RECEIPT_SCHEMA.to_owned(),
            mode: mode.to_owned(),
            verdict,
            rounds: stats.rounds,
            eclasses: stats.eclasses,
            enodes: stats.enodes,
            rules_fired: stats.rules_fired,
            exhausted: stats.exhausted,
            counterexamples,
            non_claim: EGGLOG_PROOF_NON_CLAIM.to_owned(),
            proof_digest,
        }
    }

    /// Bind this receipt into a `kiln_review_core::semantic_merge::CheckerObservation`
    /// ready for `kiln_review_core::semantic_merge::evolve`.
    ///
    /// # Errors
    /// Returns a diagnostic when the artifact alias cannot be constructed.
    pub fn to_checker_observation(
        &self,
        attempt: &AttemptBinding,
        binding: RequestBinding,
        checker: CheckerIdentity,
        coverage: Vec<Alias>,
    ) -> Result<CheckerObservation, String> {
        let kind = ArtifactKind::Product;
        let name = Alias::new("egglog-proof-receipt")
            .map_err(|diag| format!("invalid artifact alias: {}", diag.message))?;
        let binding_id = artifact_binding(
            &attempt.request,
            &attempt.identity,
            kind,
            name.as_str(),
            &self.proof_digest,
        )
        .map_err(|diag| format!("failed to compute artifact binding: {}", diag.message))?;
        let artifact = BoundArtifact {
            kind,
            name,
            content: self.proof_digest.clone(),
            binding: binding_id,
        };
        Ok(CheckerObservation {
            attempt: attempt.identity.clone(),
            binding,
            checker,
            evidence_kind: EvidenceKind::SemanticCheckerReceipt,
            verdict: self.verdict,
            coverage,
            output_complete: self.exhausted.is_none(),
            receipt: Some(self.proof_digest.clone()),
            artifacts: vec![artifact],
        })
    }
}
