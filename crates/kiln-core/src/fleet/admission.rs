//! Unified pure validating admission pipeline for Fleet mutations (`no_std + alloc`).
//!
//! Every mutating Fleet operation passes [`admit_mutation`] synchronously before
//! state transitions or shell effects are permitted. Rejections are structured,
//! deterministic, and emit zero side effects.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};

use super::bounded_line;
use super::scheduling::{FleetDisruptionBudget, admit_disruption, can_uncordon};

/// Maximum UTF-8 bytes allowed for an admission actor label.
pub const MAX_ADMISSION_ACTOR_BYTES: usize = 128;

/// Category of mutating Fleet command entering validating admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionMutationKind {
    ClaimAcquire,
    ClaimRenew,
    ClaimRelease,
    MachineSpecUpdate,
    MachineStatusReport,
    MachineCordon,
    MachineUncordon,
    MachineTaintUpdate,
    DisruptionBudgetUpdate,
    FinalizerConfirm,
    FinalizerForceClear,
    AttemptCancel,
    DecisionAnswer,
}

/// Pure admission request evaluated before mutating fleet state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRequest {
    pub kind: AdmissionMutationKind,
    pub actor: String,
    #[serde(default)]
    pub expected_resource_version: Option<u64>,
    #[serde(default)]
    pub require_operator: bool,
    #[serde(default)]
    pub actor_is_operator: bool,
    /// Host that would become unavailable if this mutation commits (e.g., cordon
    /// or whole-machine `system` claim).
    #[serde(default)]
    pub disruption_candidate: Option<String>,
    /// Whether the target machine is currently classified `Degraded`.
    #[serde(default)]
    pub target_machine_degraded: bool,
}

/// Read-only state snapshot supplied to [`admit_mutation`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AdmissionContext {
    pub head_rv: u64,
    pub budgets: Vec<FleetDisruptionBudget>,
    pub unavailable_hosts: BTreeSet<String>,
}

/// Pure verdict returned when a mutation passes all validating admission checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AdmissionVerdict {
    pub admitted_at_rv: u64,
    pub next_rv: u64,
}

/// Structured, zero-effect rejection returned by [`admit_mutation`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRejection {
    pub code: String,
    pub http_status: u16,
    pub message: String,
    pub current_resource_version: u64,
}

impl fmt::Display for AdmissionRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (HTTP {}): {}", self.code, self.http_status, self.message)
    }
}

impl core::error::Error for AdmissionRejection {}

// r[impl kiln.fleet.admission.pipeline]
// r[impl kiln.fleet.admission.deny]
/// Synchronously validate one Fleet mutation before mutating state or emitting
/// any shell effects.
///
/// Enforces:
/// 1. Actor identity bounds (`400`)
/// 2. Operator authorization boundary (`403`)
/// 3. Optimistic `expected_resource_version` CAS (`409`)
/// 4. Fleet Disruption Budget quorum guardrails (`409`)
/// 5. Degraded-machine uncordon guard (`409`)
///
/// # Errors
/// Returns [`AdmissionRejection`] without mutating any state or requesting effects.
pub fn admit_mutation(
    request: &AdmissionRequest,
    context: &AdmissionContext,
) -> Result<AdmissionVerdict, AdmissionRejection> {
    if !bounded_line(&request.actor, MAX_ADMISSION_ACTOR_BYTES) {
        return Err(AdmissionRejection {
            code: "fleet_admission_actor".to_string(),
            http_status: 400,
            message: format!(
                "actor must be non-empty single-line text of at most {MAX_ADMISSION_ACTOR_BYTES} bytes"
            ),
            current_resource_version: context.head_rv,
        });
    }

    if request.require_operator && !request.actor_is_operator {
        return Err(AdmissionRejection {
            code: "fleet_operator_required".to_string(),
            http_status: 403,
            message: format!("actor {} is not an operator machine", request.actor),
            current_resource_version: context.head_rv,
        });
    }

    if let Some(expected_rv) = request.expected_resource_version
        && expected_rv != context.head_rv
    {
        return Err(AdmissionRejection {
            code: "fleet_resource_version_conflict".to_string(),
            http_status: 409,
            message: format!(
                "expected resourceVersion {expected_rv} does not match current head rv {}",
                context.head_rv
            ),
            current_resource_version: context.head_rv,
        });
    }

    if let Some(candidate_host) = request.disruption_candidate.as_deref()
        && let Err(violation) = admit_disruption(
            &context.budgets,
            &context.unavailable_hosts,
            candidate_host,
        )
    {
        return Err(AdmissionRejection {
            code: "fleet_disruption_budget_exceeded".to_string(),
            http_status: 409,
            message: format!(
                "disrupting {} would breach budget {} (max_unavailable={}, already unavailable: {:?})",
                violation.candidate_host,
                violation.budget,
                violation.max_unavailable,
                violation.unavailable_hosts
            ),
            current_resource_version: context.head_rv,
        });
    }

    if request.kind == AdmissionMutationKind::MachineUncordon
        && let Err(reason) = can_uncordon(request.target_machine_degraded)
    {
        return Err(AdmissionRejection {
            code: "fleet_machine_degraded".to_string(),
            http_status: 409,
            message: format!("cannot uncordon machine: {reason}"),
            current_resource_version: context.head_rv,
        });
    }

    let next_rv = context.head_rv.checked_add(1).ok_or_else(|| AdmissionRejection {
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

#[cfg(test)]
#[path = "admission_tests.rs"]
mod admission_tests;
