//! Unified pure validating admission pipeline for Fleet mutations (`no_std + alloc`).
//!
//! Every mutating Fleet operation passes [`admit_mutation`] synchronously before
//! state transitions or shell effects are permitted. Rejections are structured,
//! deterministic, and emit zero side effects.

use alloc::string::ToString;

mod ledger;
mod resume;
#[cfg(test)]
mod suite;
mod views;

pub use self::ledger::{
    MutationReplayDecision, MutationReplayInput, MutationReplayScopeInput,
    derive_mutation_outcome_digest, derive_mutation_replay_scope, evaluate_mutation_replay,
};
pub use self::resume::{MutationRecoveryOutcome, plan_mutation_replay_recovery};
pub use self::views::{
    OperatorRevocationInput, RevocationSnapshotInput, RevocationWatermarkDecision,
    admit_revocation_snapshot, derive_revocation_entry, derive_revocation_source,
    evaluate_operator_revocation, plan_revocation_watermark_update,
};
pub use crate::guard::fence_attestation::{
    ActiveFenceSnapshot, BoundFenceSnapshot, FENCE_HEX_DIGEST_LEN, FenceAttestation,
    FenceDenialReason, FenceVerdict, FencedActionKind, MAX_FENCE_HOLDER_BYTES,
    MAX_FENCE_TARGET_BYTES, SignedFenceAttestation, compute_fence_auth_tag,
    derive_attestation_digest, sign_fence_attestation, verify_fence_for_action,
    verify_signed_fence_for_action,
};
pub use crate::guard::policy_plugin::{
    CredentialBrokerGrant, MAX_POLICY_FUEL, MAX_POLICY_MEMORY_BYTES, POLICY_HEX_DIGEST_LEN,
    PolicyAdmissionVerdict, PolicyCapability, RAW_SECRET_PATTERNS, WasmPolicyPluginSpec,
    contains_raw_secret, derive_policy_digest, detect_raw_secret_pattern,
    evaluate_policy_admission, is_valid_lowercase_hex_digest,
};

/// Maximum UTF-8 bytes allowed for an admission actor label.
pub const MAX_ADMISSION_ACTOR_BYTES: usize = 128;

pub(super) const MAX_REPLAY_FIELD_BYTES: usize = 256;

/// Category of mutating Fleet command entering validating admission.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionMutationKind {
    ClaimAcquire,
    ClaimRenew,
    ClaimRelease,
    MachineSpecUpdate,
    MachineStatusReport,
    MachinePause,
    MachineResume,
    MachineTaintUpdate,
    DisruptionBudgetUpdate,
    FinalizerConfirm,
    FinalizerForceClear,
    AttemptCancel,
    DecisionAnswer,
}

impl AdmissionMutationKind {
    pub(super) const fn as_profile_tag(self) -> &'static str {
        match self {
            Self::ClaimAcquire => "claim_acquire",
            Self::ClaimRenew => "claim_renew",
            Self::ClaimRelease => "claim_release",
            Self::MachineSpecUpdate => "machine_spec_update",
            Self::MachineStatusReport => "machine_status_report",
            Self::MachinePause => "machine_pause",
            Self::MachineResume => "machine_resume",
            Self::MachineTaintUpdate => "machine_taint_update",
            Self::DisruptionBudgetUpdate => "disruption_budget_update",
            Self::FinalizerConfirm => "finalizer_confirm",
            Self::FinalizerForceClear => "finalizer_force_clear",
            Self::AttemptCancel => "attempt_cancel",
            Self::DecisionAnswer => "decision_answer",
        }
    }
}

/// Pure admission request evaluated before mutating fleet state.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRequest {
    pub kind: AdmissionMutationKind,
    pub actor: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub expected_resource_version: Option<u64>,
    #[serde(default = "crate::support::false_flag")]
    pub require_operator: bool,
    #[serde(default = "crate::support::false_flag")]
    pub actor_is_operator: bool,
    /// Host that would become unavailable if this mutation commits (e.g., pause
    /// or whole-machine `system` claim).
    #[serde(default = "crate::support::none")]
    pub disruption_candidate: Option<alloc::string::String>,
    /// Whether the target machine is currently classified `Degraded`.
    #[serde(default = "crate::support::false_flag")]
    pub target_machine_degraded: bool,
}

/// Read-only state snapshot supplied to [`admit_mutation`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AdmissionContext {
    pub head_rv: u64,
    pub budgets: alloc::vec::Vec<crate::scheduling::FleetDisruptionBudget>,
    pub unavailable_hosts: alloc::collections::BTreeSet<alloc::string::String>,
}

/// Pure verdict returned when a mutation passes all validating admission checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdmissionVerdict {
    pub admitted_at_rv: u64,
    pub next_rv: u64,
}

/// Structured, zero-effect rejection returned by [`admit_mutation`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRejection {
    pub code: alloc::string::String,
    pub http_status: u16,
    pub message: alloc::string::String,
    pub current_resource_version: u64,
}

impl core::fmt::Display for AdmissionRejection {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "{} (HTTP {}): {}",
            self.code, self.http_status, self.message
        )
    }
}

impl core::error::Error for AdmissionRejection {}

fn check_mutation_guards(
    request: &AdmissionRequest,
    context: &AdmissionContext,
) -> Result<(), AdmissionRejection> {
    if !crate::support::bounded_line(&request.actor, MAX_ADMISSION_ACTOR_BYTES) {
        return Err(AdmissionRejection {
            code: "fleet_admission_actor".to_string(),
            http_status: 400,
            message: alloc::format!(
                "actor must be non-empty single-line text of at most {MAX_ADMISSION_ACTOR_BYTES} bytes"
            ),
            current_resource_version: context.head_rv,
        });
    }
    if request.require_operator && !request.actor_is_operator {
        return Err(AdmissionRejection {
            code: "fleet_operator_required".to_string(),
            http_status: 403,
            message: alloc::format!("actor {} is not an operator machine", request.actor),
            current_resource_version: context.head_rv,
        });
    }
    if let Some(expected_rv) = request.expected_resource_version
        && expected_rv != context.head_rv
    {
        return Err(AdmissionRejection {
            code: "fleet_resource_version_conflict".to_string(),
            http_status: 409,
            message: alloc::format!(
                "expected resourceVersion {expected_rv} does not match current head rv {}",
                context.head_rv
            ),
            current_resource_version: context.head_rv,
        });
    }
    Ok(())
}

// r[impl kiln.fleet.admission.pipeline]
// r[impl kiln.fleet.admission.deny]
/// Synchronously validate one Fleet mutation before mutating state or emitting
/// any shell effects.
///
/// # Errors
/// Returns [`AdmissionRejection`] without mutating any state or requesting effects.
pub fn admit_mutation(
    request: &AdmissionRequest,
    context: &AdmissionContext,
) -> Result<AdmissionVerdict, AdmissionRejection> {
    check_mutation_guards(request, context)?;

    if let Some(candidate_host) = request.disruption_candidate.as_deref()
        && let Err(violation) = crate::scheduling::admit_disruption(
            &context.budgets,
            &context.unavailable_hosts,
            candidate_host,
        )
    {
        return Err(AdmissionRejection {
            code: "fleet_disruption_budget_exceeded".to_string(),
            http_status: 409,
            message: alloc::format!(
                "disrupting {} would breach budget {} (max_unavailable={}, already unavailable: {:?})",
                violation.candidate_host,
                violation.budget,
                violation.max_unavailable,
                violation.unavailable_hosts
            ),
            current_resource_version: context.head_rv,
        });
    }

    if request.kind == AdmissionMutationKind::MachineResume
        && let Err(reason) = crate::scheduling::can_resume(request.target_machine_degraded)
    {
        return Err(AdmissionRejection {
            code: "fleet_machine_degraded".to_string(),
            http_status: 409,
            message: alloc::format!("cannot resume machine: {reason}"),
            current_resource_version: context.head_rv,
        });
    }

    let next_rv = context
        .head_rv
        .checked_add(1)
        .ok_or_else(|| AdmissionRejection {
            code: "fleet_resource_version_overflow".to_string(),
            http_status: 409,
            message: "fleet resourceVersion exhausted".to_string(),
            current_resource_version: context.head_rv,
        })?;

    Ok(AdmissionVerdict {
        admitted_at_rv: context.head_rv,
        next_rv,
    })
}

/// Combined input for unified synchronous protected Fleet mutation admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtectedAdmissionInput {
    pub request: AdmissionRequest,
    pub revocation: Option<OperatorRevocationInput>,
    pub replay: MutationReplayInput,
}

/// Combined pure verdict returned by [`admit_protected_mutation`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProtectedAdmissionVerdict {
    pub verdict: AdmissionVerdict,
    pub replay: MutationReplayDecision,
}

// r[impl kiln.eco.core.admission_lifecycle.admit]
/// Synchronously enforce validating admission, optional operator revocation
/// currentness, and consume-once replay evaluation in one deterministic pass
/// with zero side effects on rejection.
///
/// # Errors
/// Returns [`AdmissionRejection`] on the first failed guardrail before any
/// lock acquisition or external effect is permitted.
pub fn admit_protected_mutation(
    input: &ProtectedAdmissionInput,
    context: &AdmissionContext,
) -> Result<ProtectedAdmissionVerdict, AdmissionRejection> {
    let verdict = admit_mutation(&input.request, context)?;
    if let Some(revocation) = input.revocation.as_ref() {
        evaluate_operator_revocation(revocation, context.head_rv)?;
    }
    let replay = evaluate_mutation_replay(&input.replay, context.head_rv)?;
    Ok(ProtectedAdmissionVerdict { verdict, replay })
}

pub(super) fn framed_blake3_digest(
    domain: &[u8],
    parts: &[&[u8]],
    current_rv: u64,
) -> Result<[u8; 32], AdmissionRejection> {
    let mut hasher = blake3::Hasher::new();
    let domain_len = u64::try_from(domain.len()).map_err(|_| AdmissionRejection {
        code: "fleet_admission_encoding".to_string(),
        http_status: 400,
        message: "domain framing length overflow".to_string(),
        current_resource_version: current_rv,
    })?;
    hasher.update(&domain_len.to_le_bytes());
    hasher.update(domain);
    for part in parts {
        let part_len = u64::try_from(part.len()).map_err(|_| AdmissionRejection {
            code: "fleet_admission_encoding".to_string(),
            http_status: 400,
            message: "payload framing length overflow".to_string(),
            current_resource_version: current_rv,
        })?;
        hasher.update(&part_len.to_le_bytes());
        hasher.update(part);
    }
    Ok(*hasher.finalize().as_bytes())
}

pub(super) fn reject_bad_input(field: &str, current_rv: u64) -> AdmissionRejection {
    AdmissionRejection {
        code: "fleet_admission_input".to_string(),
        http_status: 400,
        message: alloc::format!(
            "{field} must be non-empty single-line text of at most {MAX_REPLAY_FIELD_BYTES} bytes"
        ),
        current_resource_version: current_rv,
    }
}
