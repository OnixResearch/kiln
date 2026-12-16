//! Wave 9 Silicon-to-World Canary Rollout promotion gate in `kiln-aspen-extension`.
//!
//! Gates advancement into `canary_rollout` (e.g., upgrading `aspen2`) on the full Wave 9
//! hardware-rooted UKI + GF(256) threshold attestation, witnessed `FreshAdmission` world commit,
//! Prolly/Cell early-cutoff + rollback proofs, shadow `executable-extent`/`spacewasm` upgrade
//! verification, and whole-cluster 5-node pre-canary replay.

use kiln_adapter_aspen::profile::AdmittedAspenRuntimeProfile;
use kiln_adapter_aspen::silicon_to_world::{
    SiliconToWorldGateDecision, SiliconToWorldGateError, SiliconToWorldPromotionRequest,
    evaluate_silicon_to_world_promotion, verify_silicon_to_world_decision,
};
use serde::{Deserialize, Serialize};

const CANARY_PROMOTION_TOKEN_DOMAIN_V1: &str = "kiln.aspen-extension.canary-promotion-token.v1";

/// Progressive rollout stage admitted after Wave 9 Silicon-to-World verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanaryRolloutStage {
    ShadowVerification,
    CanaryHostUpgrade,
    FleetWidePromotion,
}

impl CanaryRolloutStage {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ShadowVerification => "shadow_verification",
            Self::CanaryHostUpgrade => "canary_host_upgrade",
            Self::FleetWidePromotion => "fleet_wide_promotion",
        }
    }
}

/// Sealed extension-level outcome binding an admitted Aspen runtime profile to a verified Wave 9
/// [`SiliconToWorldGateDecision`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanaryRolloutGateOutcome {
    pub profile_identity: String,
    pub admitted_stage: CanaryRolloutStage,
    pub gate_decision: SiliconToWorldGateDecision,
    pub promotion_token_digest: String,
}

/// Extension-boundary gate enforcing Wave 9 Silicon-to-World invariants before `canary_rollout`.
#[derive(Debug, Clone)]
pub struct SiliconToWorldCanaryGate {
    profile_identity: String,
}

impl SiliconToWorldCanaryGate {
    /// Construct a Wave 9 canary rollout gate pinned to an [`AdmittedAspenRuntimeProfile`].
    #[must_use]
    pub fn from_admitted_profile(profile: &AdmittedAspenRuntimeProfile) -> Self {
        Self {
            profile_identity: profile.profile_identity().as_str().to_owned(),
        }
    }

    /// Construct a Wave 9 canary rollout gate pinned to an explicit profile identity digest.
    #[must_use]
    pub fn with_profile_identity(profile_identity: impl Into<String>) -> Self {
        Self {
            profile_identity: profile_identity.into(),
        }
    }

    /// Borrow the pinned Aspen runtime profile identity string.
    #[must_use]
    pub fn profile_identity(&self) -> &str {
        &self.profile_identity
    }

    /// Evaluate a Wave 9 [`SiliconToWorldPromotionRequest`] and admit `CanaryHostUpgrade` only
    /// when every hardware, witness, Prolly/Cell, shadow-upgrade, and 5-node cluster replay check
    /// passes fail-closed.
    ///
    /// # Errors
    /// Returns [`SiliconToWorldGateError`] if any Wave 9 precondition fails.
    // r[impl derive.w9.cluster_replay_gate]
    pub fn admit_canary_rollout(
        &self,
        request: &SiliconToWorldPromotionRequest,
    ) -> Result<CanaryRolloutGateOutcome, SiliconToWorldGateError> {
        if self.profile_identity.is_empty() {
            return Err(SiliconToWorldGateError::InvalidField {
                field: "profile_identity".to_owned(),
                reason: "must not be empty".to_owned(),
            });
        }
        let gate_decision = evaluate_silicon_to_world_promotion(request)?;
        verify_silicon_to_world_decision(&gate_decision)?;
        let admitted_stage = CanaryRolloutStage::CanaryHostUpgrade;
        let promotion_token_digest = compute_promotion_token_digest(
            &self.profile_identity,
            admitted_stage,
            &gate_decision,
        );
        Ok(CanaryRolloutGateOutcome {
            profile_identity: self.profile_identity.clone(),
            admitted_stage,
            gate_decision,
            promotion_token_digest,
        })
    }

    /// Fail-closed verification of a previously issued [`CanaryRolloutGateOutcome`].
    ///
    /// # Errors
    /// Fails closed on profile mismatch, invalid gate decision, or tampered `promotion_token_digest`.
    pub fn verify_canary_rollout_outcome(
        &self,
        outcome: &CanaryRolloutGateOutcome,
    ) -> Result<(), SiliconToWorldGateError> {
        if outcome.profile_identity != self.profile_identity {
            return Err(SiliconToWorldGateError::InvalidField {
                field: "profile_identity".to_owned(),
                reason: "outcome profile_identity does not match active Aspen gate".to_owned(),
            });
        }
        verify_silicon_to_world_decision(&outcome.gate_decision)?;
        let expected_token = compute_promotion_token_digest(
            &outcome.profile_identity,
            outcome.admitted_stage,
            &outcome.gate_decision,
        );
        if outcome.promotion_token_digest != expected_token {
            return Err(SiliconToWorldGateError::DecisionDigestMismatch);
        }
        Ok(())
    }
}

fn compute_promotion_token_digest(
    profile_identity: &str,
    stage: CanaryRolloutStage,
    decision: &SiliconToWorldGateDecision,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CANARY_PROMOTION_TOKEN_DOMAIN_V1.as_bytes());
    update_text(&mut hasher, "profile_identity", profile_identity);
    update_text(&mut hasher, "admitted_stage", stage.as_str());
    update_text(&mut hasher, "target_canary_host", &decision.target_canary_host);
    update_text(&mut hasher, "decision_digest", &decision.decision_digest);
    hasher.finalize().to_hex().to_string()
}

fn update_text(hasher: &mut blake3::Hasher, label: &str, value: &str) {
    hasher.update(&(u64::try_from(label.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(label.as_bytes());
    hasher.update(&(u64::try_from(value.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(value.as_bytes());
}

#[cfg(test)]
mod tests {
    use kiln_adapter_aspen::silicon_to_world::{
        ClusterPreCanaryReplayEvidence, FloatingCellMigrationEvidence, ProllyEarlyCutoffEvidence,
        ShadowLiveUpgradeEvidence, UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED,
        UkiThresholdAttestationEvidence, UkiThresholdGateStatus, WitnessedWorldCommitEvidence,
    };

    use super::*;

    fn hash(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn valid_request() -> SiliconToWorldPromotionRequest {
        SiliconToWorldPromotionRequest {
            target_canary_host: "aspen2".to_owned(),
            candidate_generation: 9,
            uki_threshold: UkiThresholdAttestationEvidence {
                status: UkiThresholdGateStatus::UnsealedAttested,
                status_line: UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED.to_owned(),
                machine_id: "aspen3".to_owned(),
                uki_generation_id: 9,
                measured_uki_blake3: hash("onixos-aspen3-uki-9"),
                threshold_k: 2,
                shares_presented: 3,
                kek_commitment_blake3: hash("kek-commitment-9"),
                mantle_ed25519_bound: true,
                noble_lms_hss_bound: true,
                lattice_ucan_bound: true,
                receipt_digest: hash("uki-receipt-9"),
            },
            world_commit: WitnessedWorldCommitEvidence {
                world_commit_digest: hash("world-commit-9"),
                derivation_id: hash("mantle-derivation-9"),
                branch_id: "prod/aspen-world-main".to_owned(),
                witness_policy_digest: hash("witness-policy-9"),
                authority_digest: hash("authority-9"),
                rechecked_independently: true,
                promotion_digest: hash("promotion-9"),
            },
            prolly_cutoff: ProllyEarlyCutoffEvidence {
                prior_root_digest: hash("prolly-root-8"),
                next_root_digest: hash("prolly-root-9"),
                total_next_blocks: 64,
                shared_unchanged_blocks: 60,
                changed_blocks_to_sync: 4,
                subtrees_skipped: 12,
                history_independent_verified: true,
                cutoff_receipt_digest: hash("prolly-cutoff-9"),
            },
            cell_migration: Some(FloatingCellMigrationEvidence {
                forward_recipe_digest: hash("cell-fwd-9"),
                rollback_recipe_digest: hash("cell-rev-9"),
                original_value_digest: hash("cell-val-8"),
                restored_value_digest: hash("cell-val-8"),
                rollback_verified: true,
                proof_digest: hash("cell-proof-9"),
            }),
            shadow_upgrade: ShadowLiveUpgradeEvidence {
                executable_extent_digest: hash("exec-extent-9"),
                spacewasm_module_digest: hash("spacewasm-9"),
                wasm_policy_digest: hash("wasm-policy-9"),
                catalog_upgrade_digest: hash("catalog-upgrade-9"),
                shadow_verification_passed: true,
            },
            cluster_replay: ClusterPreCanaryReplayEvidence {
                cluster_nodes_replayed: 5,
                total_events_replayed: 5_000,
                worst_p99_latency_us: 11_000,
                max_p99_latency_us: 25_000,
                worst_error_rate_ppm: 100,
                max_error_rate_ppm: 1_000,
                min_observed_availability_ppm: 999_900,
                min_required_availability_ppm: 999_000,
                linearizability_violations: 0,
                all_nodes_matched: true,
                replay_report_digest: hash("cluster-replay-9"),
            },
        }
    }

    // r[verify derive.w9.cluster_replay_gate]
    #[test]
    fn canary_rollout_gate_admits_verified_wave9_promotion_and_verifies_token()
    -> Result<(), SiliconToWorldGateError> {
        let gate = SiliconToWorldCanaryGate::with_profile_identity(format!(
            "blake3:{}",
            hash("admitted-aspen-profile-v9")
        ));
        let outcome = gate.admit_canary_rollout(&valid_request())?;

        assert_eq!(outcome.admitted_stage, CanaryRolloutStage::CanaryHostUpgrade);
        assert!(outcome.gate_decision.canary_rollout_allowed);
        gate.verify_canary_rollout_outcome(&outcome)?;

        // Outcome bound to a different profile fails closed.
        let other_gate = SiliconToWorldCanaryGate::with_profile_identity(format!(
            "blake3:{}",
            hash("other-aspen-profile")
        ));
        assert!(other_gate.verify_canary_rollout_outcome(&outcome).is_err());
        Ok(())
    }

    // r[verify derive.w9.uki_threshold]
    // r[verify derive.w9.cluster_replay_gate]
    #[test]
    fn canary_rollout_gate_blocks_unapproved_uki_short_threshold_and_failed_cluster_replay() {
        let gate = SiliconToWorldCanaryGate::with_profile_identity(format!(
            "blake3:{}",
            hash("admitted-aspen-profile-v9")
        ));

        let mut unapproved_uki = valid_request();
        unapproved_uki.uki_threshold.status = UkiThresholdGateStatus::UnapprovedUkiRejected;
        unapproved_uki.uki_threshold.status_line =
            UkiThresholdGateStatus::UnapprovedUkiRejected.status_line().to_owned();
        assert!(matches!(
            gate.admit_canary_rollout(&unapproved_uki),
            Err(SiliconToWorldGateError::UnapprovedUkiRejected { .. })
        ));

        let mut short_shares = valid_request();
        short_shares.uki_threshold.shares_presented = 1; // threshold_k = 2
        assert!(matches!(
            gate.admit_canary_rollout(&short_shares),
            Err(SiliconToWorldGateError::InsufficientThresholdShares {
                required_k: 2,
                presented: 1
            })
        ));

        let mut failed_replay = valid_request();
        failed_replay.cluster_replay.all_nodes_matched = false;
        assert!(matches!(
            gate.admit_canary_rollout(&failed_replay),
            Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed { .. })
        ));
    }
}
