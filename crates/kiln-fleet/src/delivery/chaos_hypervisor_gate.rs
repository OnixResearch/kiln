//! Derive-the-World Wave 10: ChaosControl Deterministic Hypervisor Continuum
//! merge-train promotion gate and fleet release receipt attestation propagation
//! for `kiln-fleet`.
//!
//! Consumes `kiln.failure-trace.v1` and `CampaignSummaryV1` outputs from
//! ChaosControl 3-node OnixOS cohort rebases in Kiln merge-train promotion gates:
//! - Fails closed on any regression `kiln.failure-trace.v1` trace.
//! - Fails closed on any missing, duplicate, or failing canonical SDK assertion
//!   (all 6 canonical OnixOS fleet cohort assertions required).
//! - Fails closed on `REPEATABILITY_GATE=FAIL`, non-zero `probe_drift_count`,
//!   or zero compared rounds.
//! - Fails closed on any SMP non-claim violation (`vcpu_count != REQUIRED_VCPUS = 1`).
//! - Propagates tamper-evident `REPEATABILITY_GATE=PASS` and `REQUIRED_VCPUS = 1`
//!   attestations into [`KilnFleetReleaseHypervisorReceipt`] fleet release receipts.

use std::collections::BTreeSet;
use std::fmt;

use kiln_fleet_core::GitRevision;
use serde::{Deserialize, Serialize};

use super::is_valid_bounded_text;
use crate::merge_train::FAILURE_TRACE_SCHEMA_V1;

/// Strict single-vCPU boundary required by ChaosControl deterministic hypervisor
/// derivations (zero silent fallback to non-deterministic SMP).
pub const REQUIRED_VCPUS: u32 = 1;

/// Schema identifier for Kiln merge-train ChaosControl hypervisor gate decisions.
pub const CHAOS_HYPERVISOR_GATE_SCHEMA_V1: &str = "kiln.fleet.chaos-hypervisor-gate.v1";

/// Schema identifier for Kiln fleet release receipts carrying hypervisor attestations.
pub const FLEET_RELEASE_HYPERVISOR_RECEIPT_SCHEMA_V1: &str =
    "kiln.fleet.release-hypervisor-receipt.v1";

/// Expected ChaosControl `CampaignSummaryV1` schema identifier.
pub const CAMPAIGN_SUMMARY_SCHEMA_V1: &str = "chaoscontrol.campaign-summary.v1";

/// Exact Lattice condition token certifying runtime repeatability passed.
pub const REPEATABILITY_GATE_PASS_TOKEN: &str = "REPEATABILITY_GATE=PASS";

/// Exact Lattice condition token certifying runtime repeatability failed.
pub const REPEATABILITY_GATE_FAIL_TOKEN: &str = "REPEATABILITY_GATE=FAIL";

/// All 6 canonical OnixOS fleet cohort SDK assertion IDs required before promotion.
pub const CANONICAL_COHORT_SDK_ASSERTIONS: [&str; 6] = [
    "kiln-raft-fencing",
    "aspen-molten-raft-consensus-snapshot",
    "grub-trial-rollback",
    "zero-downtime-drain",
    "mantle-cas-blake3-corruption-rejection",
    "iroh-only-liveness",
];

const MAX_FAILURE_TRACES_PER_GATE: usize = 64;
const ATTESTATION_DIGEST_DOMAIN_V1: &[u8] = b"kiln.fleet.hypervisor-attestation.v1\0";
const RELEASE_RECEIPT_DIGEST_DOMAIN_V1: &[u8] = b"kiln.fleet.release-hypervisor-receipt.v1\0";

/// Closed-world runtime repeatability status emitted by ChaosControl.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChaosRepeatabilityVerdict {
    Pass,
    Fail,
}

impl ChaosRepeatabilityVerdict {
    /// Exact Lattice token (`REPEATABILITY_GATE=PASS` or `REPEATABILITY_GATE=FAIL`).
    #[must_use]
    pub const fn as_lattice_token(self) -> &'static str {
        match self {
            Self::Pass => REPEATABILITY_GATE_PASS_TOKEN,
            Self::Fail => REPEATABILITY_GATE_FAIL_TOKEN,
        }
    }

    /// Parse an exact Lattice repeatability gate token.
    #[must_use]
    pub fn from_lattice_token(token: &str) -> Option<Self> {
        match token.trim() {
            REPEATABILITY_GATE_PASS_TOKEN => Some(Self::Pass),
            REPEATABILITY_GATE_FAIL_TOKEN => Some(Self::Fail),
            _ => None,
        }
    }
}

/// Runtime determinism & probe-drift attestation from ChaosControl's repeatability gate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChaosRepeatabilityAttestation {
    pub status: ChaosRepeatabilityVerdict,
    pub lattice_token: String,
    pub vcpu_count: u32,
    pub seed: u64,
    pub snapshot_descriptor_blake3: String,
    pub probe_drift_count: u64,
    pub rounds_compared: u64,
    pub receipt_digest_blake3: String,
}

/// Terminal outcome mirroring ChaosControl's `CampaignSummaryV1`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChaosCampaignOutcome {
    Clean,
    BugsFound,
    AssertionFloorFailed,
}

/// Wire projection of ChaosControl's `CampaignSummaryV1` consumed by Kiln's merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChaosCampaignSummaryInput {
    pub schema: String,
    pub campaign_id: String,
    pub vcpu_count: u32,
    pub outcome: ChaosCampaignOutcome,
    pub bugs_found: u64,
    pub assertions_passed: u64,
    pub assertions_failed: u64,
    pub assertion_floor_failures: u64,
    pub kernel_blake3: String,
    pub summary_digest_blake3: String,
}

/// Observed status of one canonical OnixOS fleet cohort SDK assertion.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChaosSdkAssertionStatus {
    pub assertion_id: String,
    pub passed: bool,
}

/// Wire projection of a `kiln.failure-trace.v1` regression artifact emitted by a
/// ChaosControl cohort rebase.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChaosCohortFailureTraceInput {
    pub schema: String,
    pub trace_id: String,
    pub repository: String,
    pub vcpu_count: u32,
    pub failing_assertion_ids: Vec<String>,
    pub trace_digest_blake3: String,
}

/// Complete merge-train promotion gate input for a candidate verified under
/// ChaosControl's deterministic hypervisor continuum.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainHypervisorGateInput {
    pub candidate_id: String,
    pub repository: String,
    pub commit_sha: GitRevision,
    pub target_branch: String,
    pub campaign_summary: ChaosCampaignSummaryInput,
    pub repeatability: ChaosRepeatabilityAttestation,
    pub sdk_assertions: Vec<ChaosSdkAssertionStatus>,
    pub failure_traces: Vec<ChaosCohortFailureTraceInput>,
}

/// Fail-closed rejection reason preventing merge-train promotion or release propagation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum HypervisorGateRejectionReason {
    /// Strict SMP non-claim violated (`vcpu_count != REQUIRED_VCPUS = 1`).
    InvalidSmpNonClaim {
        source: String,
        observed_vcpu_count: u32,
        required_vcpus: u32,
    },
    /// Repeatability gate failed, reported probe drift, or compared zero rounds.
    RepeatabilityGateFailed {
        token: String,
        probe_drift_count: u64,
        rounds_compared: u64,
    },
    /// One or more `kiln.failure-trace.v1` cohort regression traces were attached.
    RegressionFailureTracePresent {
        trace_ids: Vec<String>,
        failing_assertions: Vec<String>,
    },
    /// `CampaignSummaryV1` did not finish cleanly with zero bugs/failures.
    CampaignNotClean {
        outcome: ChaosCampaignOutcome,
        bugs_found: u64,
        assertions_failed: u64,
        assertion_floor_failures: u64,
    },
    /// One of the 6 canonical SDK assertions was missing from the gate input.
    MissingCanonicalSdkAssertion { assertion_id: String },
    /// Duplicate or unknown SDK assertion was reported.
    InvalidSdkAssertionSet { detail: String },
    /// One of the 6 canonical SDK assertions failed.
    FailedSdkAssertion { assertion_id: String },
    /// Malformed identifier, schema string, or hex64 digest.
    InvalidInput { field: String, detail: String },
    /// Tamper check failed on attestation or release receipt digest.
    DigestMismatch {
        field: String,
        expected: String,
        found: String,
    },
}

impl fmt::Display for HypervisorGateRejectionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSmpNonClaim {
                source,
                observed_vcpu_count,
                required_vcpus,
            } => write!(
                f,
                "{source} violated single-vCPU boundary: expected vcpu_count == {required_vcpus}, got {observed_vcpu_count}"
            ),
            Self::RepeatabilityGateFailed {
                token,
                probe_drift_count,
                rounds_compared,
            } => write!(
                f,
                "repeatability gate failed ({token}, probe_drift_count={probe_drift_count}, rounds_compared={rounds_compared})"
            ),
            Self::RegressionFailureTracePresent {
                trace_ids,
                failing_assertions,
            } => write!(
                f,
                "regression failure trace(s) present: traces={trace_ids:?} assertions={failing_assertions:?}"
            ),
            Self::CampaignNotClean {
                outcome,
                bugs_found,
                assertions_failed,
                assertion_floor_failures,
            } => write!(
                f,
                "campaign not clean: outcome={outcome:?} bugs={bugs_found} failed_assertions={assertions_failed} floor_failures={assertion_floor_failures}"
            ),
            Self::MissingCanonicalSdkAssertion { assertion_id } => {
                write!(
                    f,
                    "missing mandatory canonical SDK assertion {assertion_id:?}"
                )
            }
            Self::InvalidSdkAssertionSet { detail } => {
                write!(f, "invalid SDK assertion set: {detail}")
            }
            Self::FailedSdkAssertion { assertion_id } => {
                write!(f, "canonical SDK assertion {assertion_id:?} failed")
            }
            Self::InvalidInput { field, detail } => {
                write!(f, "invalid input {field}: {detail}")
            }
            Self::DigestMismatch {
                field,
                expected,
                found,
            } => write!(
                f,
                "{field} mismatch (possible tamper): expected {expected}, found {found}"
            ),
        }
    }
}

impl std::error::Error for HypervisorGateRejectionReason {}

/// Tamper-evident hypervisor continuum attestation propagated from merge-train
/// promotion into Kiln fleet release receipts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypervisorReleaseAttestation {
    /// Strictly `"REPEATABILITY_GATE=PASS"`.
    pub repeatability_gate: String,
    /// Strictly `1` (`REQUIRED_VCPUS`).
    pub required_vcpus: u32,
    /// Verified single-vCPU execution count (strictly `1`).
    pub verified_vcpu_count: u32,
    pub campaign_id: String,
    pub campaign_summary_digest_blake3: String,
    pub repeatability_receipt_digest_blake3: String,
    pub kernel_blake3: String,
    pub verified_sdk_assertions: Vec<String>,
    pub attestation_digest_blake3: String,
}

impl HypervisorReleaseAttestation {
    /// Recompute the domain-separated BLAKE3 digest over all attestation fields.
    #[must_use]
    pub fn compute_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(ATTESTATION_DIGEST_DOMAIN_V1);
        hasher.update(self.repeatability_gate.as_bytes());
        hasher.update(&[0]);
        hasher.update(&self.required_vcpus.to_le_bytes());
        hasher.update(&self.verified_vcpu_count.to_le_bytes());
        hasher.update(self.campaign_id.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.campaign_summary_digest_blake3.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.repeatability_receipt_digest_blake3.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.kernel_blake3.as_bytes());
        hasher.update(&[0]);
        let count = u64::try_from(self.verified_sdk_assertions.len()).unwrap_or(u64::MAX);
        hasher.update(&count.to_le_bytes());
        for assertion in &self.verified_sdk_assertions {
            hasher.update(assertion.as_bytes());
            hasher.update(&[0]);
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Fail-closed validation enforcing `REPEATABILITY_GATE=PASS`, `REQUIRED_VCPUS = 1`,
    /// all 6 canonical SDK assertions, and `attestation_digest_blake3`.
    ///
    /// # Errors
    /// Returns [`HypervisorGateRejectionReason`] if any attestation invariant fails.
    pub fn validate(&self) -> Result<(), HypervisorGateRejectionReason> {
        if self.repeatability_gate != REPEATABILITY_GATE_PASS_TOKEN {
            return Err(HypervisorGateRejectionReason::RepeatabilityGateFailed {
                token: self.repeatability_gate.clone(),
                probe_drift_count: 0,
                rounds_compared: 0,
            });
        }
        if self.required_vcpus != REQUIRED_VCPUS {
            return Err(HypervisorGateRejectionReason::InvalidSmpNonClaim {
                source: "hypervisor_attestation.required_vcpus".to_string(),
                observed_vcpu_count: self.required_vcpus,
                required_vcpus: REQUIRED_VCPUS,
            });
        }
        if self.verified_vcpu_count != REQUIRED_VCPUS {
            return Err(HypervisorGateRejectionReason::InvalidSmpNonClaim {
                source: "hypervisor_attestation.verified_vcpu_count".to_string(),
                observed_vcpu_count: self.verified_vcpu_count,
                required_vcpus: REQUIRED_VCPUS,
            });
        }
        if !is_valid_bounded_text(&self.campaign_id) {
            return Err(HypervisorGateRejectionReason::InvalidInput {
                field: "campaign_id".to_string(),
                detail: "empty or invalid text".to_string(),
            });
        }
        for (field, value) in [
            (
                "campaign_summary_digest_blake3",
                self.campaign_summary_digest_blake3.as_str(),
            ),
            (
                "repeatability_receipt_digest_blake3",
                self.repeatability_receipt_digest_blake3.as_str(),
            ),
            ("kernel_blake3", self.kernel_blake3.as_str()),
            (
                "attestation_digest_blake3",
                self.attestation_digest_blake3.as_str(),
            ),
        ] {
            if !kiln_types::is_hex64(value) {
                return Err(HypervisorGateRejectionReason::InvalidInput {
                    field: field.to_string(),
                    detail: "expected canonical 64-char lowercase hex BLAKE3 digest".to_string(),
                });
            }
        }
        let present: BTreeSet<&str> = self
            .verified_sdk_assertions
            .iter()
            .map(String::as_str)
            .collect();
        if present.len() != CANONICAL_COHORT_SDK_ASSERTIONS.len()
            || self.verified_sdk_assertions.len() != CANONICAL_COHORT_SDK_ASSERTIONS.len()
        {
            return Err(HypervisorGateRejectionReason::InvalidSdkAssertionSet {
                detail: "attestation must carry the exact 6 canonical SDK assertions".to_string(),
            });
        }
        for &required in &CANONICAL_COHORT_SDK_ASSERTIONS {
            if !present.contains(required) {
                return Err(
                    HypervisorGateRejectionReason::MissingCanonicalSdkAssertion {
                        assertion_id: required.to_string(),
                    },
                );
            }
        }
        let expected = self.compute_digest();
        if self.attestation_digest_blake3 != expected {
            return Err(HypervisorGateRejectionReason::DigestMismatch {
                field: "attestation_digest_blake3".to_string(),
                expected,
                found: self.attestation_digest_blake3.clone(),
            });
        }
        Ok(())
    }
}

/// Fail-closed Kiln merge-train promotion decision over ChaosControl Wave 10 evidence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum MergeTrainHypervisorGateDecision {
    /// Candidate cleared all ChaosControl gates and may advance through the merge train
    /// with a sealed [`HypervisorReleaseAttestation`].
    Promoted {
        schema: String,
        attestation: HypervisorReleaseAttestation,
    },
    /// Candidate was blocked fail-closed; every detected violation is reported.
    BlockedFailClosed {
        schema: String,
        reasons: Vec<HypervisorGateRejectionReason>,
    },
}

impl MergeTrainHypervisorGateDecision {
    /// Returns `true` iff promotion was granted.
    #[must_use]
    pub const fn is_promoted(&self) -> bool {
        matches!(self, Self::Promoted { .. })
    }
}

/// Sealed Kiln fleet release receipt carrying propagated `REPEATABILITY_GATE=PASS`
/// and `REQUIRED_VCPUS = 1` attestations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KilnFleetReleaseHypervisorReceipt {
    pub schema: String,
    pub release_id: String,
    pub candidate_id: String,
    pub repository: String,
    pub commit_sha: GitRevision,
    pub target_branch: String,
    pub hypervisor_attestation: HypervisorReleaseAttestation,
    pub receipt_digest_blake3: String,
}

impl KilnFleetReleaseHypervisorReceipt {
    /// Recompute the canonical domain-separated BLAKE3 digest sealing the release receipt.
    #[must_use]
    pub fn compute_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(RELEASE_RECEIPT_DIGEST_DOMAIN_V1);
        hasher.update(self.schema.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.release_id.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.candidate_id.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.repository.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.commit_sha.as_bytes());
        hasher.update(&[0]);
        hasher.update(self.target_branch.as_bytes());
        hasher.update(&[0]);
        hasher.update(
            self.hypervisor_attestation
                .attestation_digest_blake3
                .as_bytes(),
        );
        hasher.finalize().to_hex().to_string()
    }
}

/// Evaluate ChaosControl cohort rebase evidence (`kiln.failure-trace.v1`,
/// `CampaignSummaryV1`, `REPEATABILITY_GATE=PASS|FAIL`, and all 6 canonical SDK
/// assertions) in Kiln's merge-train promotion gate.
///
/// Always fails closed on any regression trace, failing/missing SDK assertion,
/// `REPEATABILITY_GATE=FAIL`, probe drift, non-clean campaign, or `vcpu_count != 1`.
#[must_use]
pub fn evaluate_merge_train_hypervisor_gate(
    input: &MergeTrainHypervisorGateInput,
) -> MergeTrainHypervisorGateDecision {
    let mut reasons = Vec::new();

    for (field, value) in [
        ("candidate_id", input.candidate_id.as_str()),
        ("repository", input.repository.as_str()),
        ("commit_sha", input.commit_sha.as_str()),
        ("target_branch", input.target_branch.as_str()),
        (
            "campaign_summary.campaign_id",
            input.campaign_summary.campaign_id.as_str(),
        ),
    ] {
        if !is_valid_bounded_text(value) {
            reasons.push(HypervisorGateRejectionReason::InvalidInput {
                field: field.to_string(),
                detail: "must be non-empty bounded printable text".to_string(),
            });
        }
    }

    if input.campaign_summary.schema != CAMPAIGN_SUMMARY_SCHEMA_V1 {
        reasons.push(HypervisorGateRejectionReason::InvalidInput {
            field: "campaign_summary.schema".to_string(),
            detail: format!(
                "expected {CAMPAIGN_SUMMARY_SCHEMA_V1:?}, got {:?}",
                input.campaign_summary.schema
            ),
        });
    }

    for (field, digest) in [
        (
            "campaign_summary.kernel_blake3",
            input.campaign_summary.kernel_blake3.as_str(),
        ),
        (
            "campaign_summary.summary_digest_blake3",
            input.campaign_summary.summary_digest_blake3.as_str(),
        ),
        (
            "repeatability.snapshot_descriptor_blake3",
            input.repeatability.snapshot_descriptor_blake3.as_str(),
        ),
        (
            "repeatability.receipt_digest_blake3",
            input.repeatability.receipt_digest_blake3.as_str(),
        ),
    ] {
        if !kiln_types::is_hex64(digest) {
            reasons.push(HypervisorGateRejectionReason::InvalidInput {
                field: field.to_string(),
                detail: "expected canonical 64-char lowercase hex BLAKE3 digest".to_string(),
            });
        }
    }

    // 1. Strict single-vCPU enforcement across every input surface.
    if input.campaign_summary.vcpu_count != REQUIRED_VCPUS {
        reasons.push(HypervisorGateRejectionReason::InvalidSmpNonClaim {
            source: "campaign_summary".to_string(),
            observed_vcpu_count: input.campaign_summary.vcpu_count,
            required_vcpus: REQUIRED_VCPUS,
        });
    }
    if input.repeatability.vcpu_count != REQUIRED_VCPUS {
        reasons.push(HypervisorGateRejectionReason::InvalidSmpNonClaim {
            source: "repeatability".to_string(),
            observed_vcpu_count: input.repeatability.vcpu_count,
            required_vcpus: REQUIRED_VCPUS,
        });
    }

    // 2. Consume `kiln.failure-trace.v1` regression artifacts (any presence blocks promotion).
    if input.failure_traces.len() > MAX_FAILURE_TRACES_PER_GATE {
        reasons.push(HypervisorGateRejectionReason::InvalidInput {
            field: "failure_traces".to_string(),
            detail: format!(
                "trace count {} exceeds MAX_FAILURE_TRACES_PER_GATE ({MAX_FAILURE_TRACES_PER_GATE})",
                input.failure_traces.len()
            ),
        });
    }
    if !input.failure_traces.is_empty() {
        let mut trace_ids = Vec::with_capacity(input.failure_traces.len());
        let mut failing_assertions = BTreeSet::new();
        for trace in &input.failure_traces {
            if trace.schema != FAILURE_TRACE_SCHEMA_V1 {
                reasons.push(HypervisorGateRejectionReason::InvalidInput {
                    field: "failure_traces.schema".to_string(),
                    detail: format!(
                        "expected {FAILURE_TRACE_SCHEMA_V1:?}, got {:?}",
                        trace.schema
                    ),
                });
            }
            if trace.vcpu_count != REQUIRED_VCPUS {
                reasons.push(HypervisorGateRejectionReason::InvalidSmpNonClaim {
                    source: format!("failure_trace:{}", trace.trace_id),
                    observed_vcpu_count: trace.vcpu_count,
                    required_vcpus: REQUIRED_VCPUS,
                });
            }
            if !kiln_types::is_hex64(&trace.trace_digest_blake3) {
                reasons.push(HypervisorGateRejectionReason::InvalidInput {
                    field: "failure_traces.trace_digest_blake3".to_string(),
                    detail: format!(
                        "trace {:?} has malformed trace_digest_blake3",
                        trace.trace_id
                    ),
                });
            }
            trace_ids.push(trace.trace_id.clone());
            for assertion_id in &trace.failing_assertion_ids {
                failing_assertions.insert(assertion_id.clone());
            }
        }
        reasons.push(
            HypervisorGateRejectionReason::RegressionFailureTracePresent {
                trace_ids,
                failing_assertions: failing_assertions.into_iter().collect(),
            },
        );
    }

    // 3. Enforce `REPEATABILITY_GATE=PASS` with zero probe drift and >0 compared rounds.
    let token_matches_pass = input.repeatability.status == ChaosRepeatabilityVerdict::Pass
        && input.repeatability.lattice_token == REPEATABILITY_GATE_PASS_TOKEN
        && input.repeatability.probe_drift_count == 0
        && input.repeatability.rounds_compared > 0;
    if !token_matches_pass {
        let reported_token = if input.repeatability.lattice_token.trim().is_empty() {
            REPEATABILITY_GATE_FAIL_TOKEN.to_string()
        } else {
            input.repeatability.lattice_token.clone()
        };
        reasons.push(HypervisorGateRejectionReason::RepeatabilityGateFailed {
            token: reported_token,
            probe_drift_count: input.repeatability.probe_drift_count,
            rounds_compared: input.repeatability.rounds_compared,
        });
    }

    // 4. Enforce clean `CampaignSummaryV1`.
    let campaign_clean = input.campaign_summary.outcome == ChaosCampaignOutcome::Clean
        && input.campaign_summary.bugs_found == 0
        && input.campaign_summary.assertions_failed == 0
        && input.campaign_summary.assertion_floor_failures == 0;
    if !campaign_clean {
        reasons.push(HypervisorGateRejectionReason::CampaignNotClean {
            outcome: input.campaign_summary.outcome,
            bugs_found: input.campaign_summary.bugs_found,
            assertions_failed: input.campaign_summary.assertions_failed,
            assertion_floor_failures: input.campaign_summary.assertion_floor_failures,
        });
    }

    // 5. Enforce all 6 canonical OnixOS fleet cohort SDK assertions.
    let canonical_set: BTreeSet<&str> = CANONICAL_COHORT_SDK_ASSERTIONS.iter().copied().collect();
    let mut seen_assertions: BTreeSet<&str> = BTreeSet::new();
    for item in &input.sdk_assertions {
        if !canonical_set.contains(item.assertion_id.as_str()) {
            reasons.push(HypervisorGateRejectionReason::InvalidSdkAssertionSet {
                detail: format!(
                    "unknown non-canonical SDK assertion {:?}",
                    item.assertion_id
                ),
            });
            continue;
        }
        if !seen_assertions.insert(item.assertion_id.as_str()) {
            reasons.push(HypervisorGateRejectionReason::InvalidSdkAssertionSet {
                detail: format!("duplicate canonical SDK assertion {:?}", item.assertion_id),
            });
            continue;
        }
        if !item.passed {
            reasons.push(HypervisorGateRejectionReason::FailedSdkAssertion {
                assertion_id: item.assertion_id.clone(),
            });
        }
    }
    for &required in &CANONICAL_COHORT_SDK_ASSERTIONS {
        if !seen_assertions.contains(required) {
            reasons.push(
                HypervisorGateRejectionReason::MissingCanonicalSdkAssertion {
                    assertion_id: required.to_string(),
                },
            );
        }
    }

    if !reasons.is_empty() {
        return MergeTrainHypervisorGateDecision::BlockedFailClosed {
            schema: CHAOS_HYPERVISOR_GATE_SCHEMA_V1.to_string(),
            reasons,
        };
    }

    let verified_sdk_assertions: Vec<String> = CANONICAL_COHORT_SDK_ASSERTIONS
        .iter()
        .map(|&id| id.to_string())
        .collect();
    let mut attestation = HypervisorReleaseAttestation {
        repeatability_gate: REPEATABILITY_GATE_PASS_TOKEN.to_string(),
        required_vcpus: REQUIRED_VCPUS,
        verified_vcpu_count: REQUIRED_VCPUS,
        campaign_id: input.campaign_summary.campaign_id.clone(),
        campaign_summary_digest_blake3: input.campaign_summary.summary_digest_blake3.clone(),
        repeatability_receipt_digest_blake3: input.repeatability.receipt_digest_blake3.clone(),
        kernel_blake3: input.campaign_summary.kernel_blake3.clone(),
        verified_sdk_assertions,
        attestation_digest_blake3: String::new(),
    };
    attestation.attestation_digest_blake3 = attestation.compute_digest();

    MergeTrainHypervisorGateDecision::Promoted {
        schema: CHAOS_HYPERVISOR_GATE_SCHEMA_V1.to_string(),
        attestation,
    }
}

/// Propagate verified `REPEATABILITY_GATE=PASS` and `REQUIRED_VCPUS = 1` attestations
/// from a promoted merge-train gate decision into a sealed Kiln fleet release receipt.
///
/// # Errors
/// Fails closed if `decision` was blocked, `release_id` is invalid, or the embedded
/// attestation fails integrity verification.
pub fn propagate_to_fleet_release_receipt(
    release_id: &str,
    input: &MergeTrainHypervisorGateInput,
    decision: &MergeTrainHypervisorGateDecision,
) -> Result<KilnFleetReleaseHypervisorReceipt, Vec<HypervisorGateRejectionReason>> {
    if !is_valid_bounded_text(release_id) {
        return Err(vec![HypervisorGateRejectionReason::InvalidInput {
            field: "release_id".to_string(),
            detail: "must be non-empty bounded printable text".to_string(),
        }]);
    }
    match decision {
        MergeTrainHypervisorGateDecision::BlockedFailClosed { reasons, .. } => Err(reasons.clone()),
        MergeTrainHypervisorGateDecision::Promoted { attestation, .. } => {
            if let Err(err) = attestation.validate() {
                return Err(vec![err]);
            }
            let mut receipt = KilnFleetReleaseHypervisorReceipt {
                schema: FLEET_RELEASE_HYPERVISOR_RECEIPT_SCHEMA_V1.to_string(),
                release_id: release_id.to_string(),
                candidate_id: input.candidate_id.clone(),
                repository: input.repository.clone(),
                commit_sha: input.commit_sha.clone(),
                target_branch: input.target_branch.clone(),
                hypervisor_attestation: attestation.clone(),
                receipt_digest_blake3: String::new(),
            };
            receipt.receipt_digest_blake3 = receipt.compute_digest();
            Ok(receipt)
        }
    }
}

/// Verify a sealed [`KilnFleetReleaseHypervisorReceipt`], enforcing schema,
/// `REPEATABILITY_GATE=PASS`, `REQUIRED_VCPUS = 1`, all 6 canonical SDK assertions,
/// and both attestation and receipt BLAKE3 digests.
///
/// # Errors
/// Returns [`HypervisorGateRejectionReason`] if any check fails.
pub fn verify_fleet_release_hypervisor_receipt(
    receipt: &KilnFleetReleaseHypervisorReceipt,
) -> Result<(), HypervisorGateRejectionReason> {
    if receipt.schema != FLEET_RELEASE_HYPERVISOR_RECEIPT_SCHEMA_V1 {
        return Err(HypervisorGateRejectionReason::InvalidInput {
            field: "schema".to_string(),
            detail: format!(
                "expected {FLEET_RELEASE_HYPERVISOR_RECEIPT_SCHEMA_V1:?}, got {:?}",
                receipt.schema
            ),
        });
    }
    for (field, value) in [
        ("release_id", receipt.release_id.as_str()),
        ("candidate_id", receipt.candidate_id.as_str()),
        ("repository", receipt.repository.as_str()),
        ("commit_sha", receipt.commit_sha.as_str()),
        ("target_branch", receipt.target_branch.as_str()),
    ] {
        if !is_valid_bounded_text(value) {
            return Err(HypervisorGateRejectionReason::InvalidInput {
                field: field.to_string(),
                detail: "must be non-empty bounded printable text".to_string(),
            });
        }
    }
    receipt.hypervisor_attestation.validate()?;
    if !kiln_types::is_hex64(&receipt.receipt_digest_blake3) {
        return Err(HypervisorGateRejectionReason::InvalidInput {
            field: "receipt_digest_blake3".to_string(),
            detail: "expected canonical 64-char lowercase hex BLAKE3 digest".to_string(),
        });
    }
    let expected = receipt.compute_digest();
    if receipt.receipt_digest_blake3 != expected {
        return Err(HypervisorGateRejectionReason::DigestMismatch {
            field: "receipt_digest_blake3".to_string(),
            expected,
            found: receipt.receipt_digest_blake3.clone(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn all_six_passing_assertions() -> Vec<ChaosSdkAssertionStatus> {
        CANONICAL_COHORT_SDK_ASSERTIONS
            .iter()
            .map(|&id| ChaosSdkAssertionStatus {
                assertion_id: id.to_string(),
                passed: true,
            })
            .collect()
    }

    fn clean_gate_input() -> MergeTrainHypervisorGateInput {
        MergeTrainHypervisorGateInput {
            candidate_id: "cand-wave10-001".to_string(),
            repository: "brittonr/chaoscontrol".to_string(),
            commit_sha: GitRevision::parse("abc1234567890def")
                .unwrap_or_else(|err| unreachable!("{err}")),
            target_branch: "main".to_string(),
            campaign_summary: ChaosCampaignSummaryInput {
                schema: CAMPAIGN_SUMMARY_SCHEMA_V1.to_string(),
                campaign_id: "camp-onixos-3node-01".to_string(),
                vcpu_count: REQUIRED_VCPUS,
                outcome: ChaosCampaignOutcome::Clean,
                bugs_found: 0,
                assertions_passed: 60,
                assertions_failed: 0,
                assertion_floor_failures: 0,
                kernel_blake3: hex64('a'),
                summary_digest_blake3: hex64('b'),
            },
            repeatability: ChaosRepeatabilityAttestation {
                status: ChaosRepeatabilityVerdict::Pass,
                lattice_token: REPEATABILITY_GATE_PASS_TOKEN.to_string(),
                vcpu_count: REQUIRED_VCPUS,
                seed: 2026,
                snapshot_descriptor_blake3: hex64('c'),
                probe_drift_count: 0,
                rounds_compared: 16,
                receipt_digest_blake3: hex64('d'),
            },
            sdk_assertions: all_six_passing_assertions(),
            failure_traces: Vec::new(),
        }
    }

    #[test]
    fn clean_evidence_promotes_and_propagates_repeatability_and_single_vcpu_to_release_receipt()
    -> Result<(), String> {
        let input = clean_gate_input();
        let decision = evaluate_merge_train_hypervisor_gate(&input);
        assert!(decision.is_promoted());

        let receipt = propagate_to_fleet_release_receipt("rel-wave10-001", &input, &decision)
            .map_err(|errs| format!("unexpected block: {errs:?}"))?;
        assert_eq!(receipt.schema, FLEET_RELEASE_HYPERVISOR_RECEIPT_SCHEMA_V1);
        assert_eq!(
            receipt.hypervisor_attestation.repeatability_gate,
            REPEATABILITY_GATE_PASS_TOKEN
        );
        assert_eq!(
            receipt.hypervisor_attestation.required_vcpus,
            REQUIRED_VCPUS
        );
        assert_eq!(
            receipt.hypervisor_attestation.verified_vcpu_count,
            REQUIRED_VCPUS
        );
        assert_eq!(
            receipt.hypervisor_attestation.verified_sdk_assertions.len(),
            6
        );

        verify_fleet_release_hypervisor_receipt(&receipt).map_err(|e| e.to_string())?;

        // Tampering with release receipt attestation fails verification.
        let mut tampered = receipt;
        tampered.hypervisor_attestation.verified_vcpu_count = 2;
        assert!(verify_fleet_release_hypervisor_receipt(&tampered).is_err());
        Ok(())
    }

    #[test]
    fn failure_trace_v1_blocks_merge_train_promotion_fail_closed() -> Result<(), String> {
        let mut input = clean_gate_input();
        input.failure_traces.push(ChaosCohortFailureTraceInput {
            schema: FAILURE_TRACE_SCHEMA_V1.to_string(),
            trace_id: "ft-deadbeef01234567".to_string(),
            repository: "brittonr/chaoscontrol".to_string(),
            vcpu_count: REQUIRED_VCPUS,
            failing_assertion_ids: vec!["kiln-raft-fencing".to_string()],
            trace_digest_blake3: hex64('e'),
        });

        let decision = evaluate_merge_train_hypervisor_gate(&input);
        assert!(!decision.is_promoted());
        match &decision {
            MergeTrainHypervisorGateDecision::BlockedFailClosed { reasons, .. } => {
                assert!(reasons.iter().any(|r| matches!(
                    r,
                    HypervisorGateRejectionReason::RegressionFailureTracePresent { .. }
                )));
            }
            MergeTrainHypervisorGateDecision::Promoted { .. } => {
                return Err("failure trace must block promotion".to_string());
            }
        }
        assert!(propagate_to_fleet_release_receipt("rel-blocked", &input, &decision).is_err());
        Ok(())
    }

    #[test]
    fn repeatability_fail_and_smp_and_failing_sdk_assertion_all_block_fail_closed() {
        // Case 1: REPEATABILITY_GATE=FAIL
        let mut rep_fail = clean_gate_input();
        rep_fail.repeatability.status = ChaosRepeatabilityVerdict::Fail;
        rep_fail.repeatability.lattice_token = REPEATABILITY_GATE_FAIL_TOKEN.to_string();
        rep_fail.repeatability.probe_drift_count = 2;
        let rep_decision = evaluate_merge_train_hypervisor_gate(&rep_fail);
        assert!(!rep_decision.is_promoted());

        // Case 2: vcpu_count != 1 (SMP violation)
        let mut smp = clean_gate_input();
        smp.campaign_summary.vcpu_count = 4;
        let smp_decision = evaluate_merge_train_hypervisor_gate(&smp);
        assert!(!smp_decision.is_promoted());
        if let MergeTrainHypervisorGateDecision::BlockedFailClosed { reasons, .. } = smp_decision {
            assert!(reasons.iter().any(|r| matches!(
                r,
                HypervisorGateRejectionReason::InvalidSmpNonClaim {
                    observed_vcpu_count: 4,
                    required_vcpus: 1,
                    ..
                }
            )));
        }

        // Case 3: Failing canonical SDK assertion
        let mut sdk_fail = clean_gate_input();
        if let Some(first) = sdk_fail.sdk_assertions.first_mut() {
            first.passed = false;
        }
        let sdk_decision = evaluate_merge_train_hypervisor_gate(&sdk_fail);
        assert!(!sdk_decision.is_promoted());
        if let MergeTrainHypervisorGateDecision::BlockedFailClosed { reasons, .. } = sdk_decision {
            assert!(
                reasons
                    .iter()
                    .any(|r| matches!(r, HypervisorGateRejectionReason::FailedSdkAssertion { .. }))
            );
        }

        // Case 4: Missing canonical SDK assertion
        let mut sdk_missing = clean_gate_input();
        sdk_missing.sdk_assertions.pop();
        let missing_decision = evaluate_merge_train_hypervisor_gate(&sdk_missing);
        assert!(!missing_decision.is_promoted());
        if let MergeTrainHypervisorGateDecision::BlockedFailClosed { reasons, .. } =
            missing_decision
        {
            assert!(reasons.iter().any(|r| matches!(
                r,
                HypervisorGateRejectionReason::MissingCanonicalSdkAssertion { .. }
            )));
        }
    }
}
