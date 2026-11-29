//! Pure machine spec, observed status, and drift classification (`no_std + alloc`).
//!
//! Models Kubernetes-style `spec` / `status` / `observed_generation` semantics
//! for fleet hosts without performing any I/O, clock reads, or storage calls.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};

/// Default maximum age (in milliseconds) before observed machine status is classified `Unknown`.
pub const DEFAULT_STATUS_STALE_AFTER_MS: u64 = 120_000;
/// Maximum UTF-8 byte length of a machine hostname.
pub const MAX_MACHINE_NAME_BYTES: usize = 128;
/// Maximum UTF-8 byte length of a revision string.
pub const MAX_REV_BYTES: usize = 128;
/// Maximum UTF-8 byte length of a Nix flake reference.
pub const MAX_FLAKE_REF_BYTES: usize = 256;
/// Maximum UTF-8 byte length of an active `/nix/store/...` system path.
pub const MAX_SYSTEM_PATH_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a condition reason string.
pub const MAX_CONDITION_REASON_BYTES: usize = 512;
/// Maximum number of conditions stored on a single machine status record.
pub const MAX_CONDITIONS_PER_MACHINE: usize = 16;

/// Desired configuration state for one managed fleet machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineSpec {
    pub machine: String,
    pub target_rev: String,
    pub target_flake_ref: String,
    pub spec_generation: u64,
    pub updated_ms: u64,
}

/// Typed Kubernetes-style condition axes reported for a managed machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineConditionKind {
    Synced,
    Ready,
    SmokePassed,
    Degraded,
}

/// Three-valued condition state matching Kubernetes condition conventions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConditionStatus {
    True,
    False,
    Unknown,
}

/// One typed health or reconciliation condition observed on a machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineCondition {
    pub kind: MachineConditionKind,
    pub status: ConditionStatus,
    pub observed_generation: u64,
    pub reason: String,
    pub updated_ms: u64,
}

/// Latest observed runtime state reported by or probed from a managed machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineObservedStatus {
    pub machine: String,
    pub observed_rev: Option<String>,
    pub observed_generation: u64,
    pub system_path: Option<String>,
    pub conditions: Vec<MachineCondition>,
    pub reported_ms: u64,
}

/// Deterministic drift classification derived from desired spec and observed status.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MachineDriftState {
    InSync {
        rev: String,
        generation: u64,
    },
    Drifted {
        expected_rev: String,
        observed_rev: Option<String>,
        expected_generation: u64,
        observed_generation: u64,
    },
    Degraded {
        reason: String,
    },
    Unknown {
        reason: String,
    },
}

/// Optimistically concurrency-controlled update request for a machine's desired spec.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecUpdateRequest {
    pub machine: String,
    pub target_rev: String,
    pub target_flake_ref: String,
    pub expected_generation: Option<u64>,
}

/// Pure validation or compare-and-swap error for spec/condition updates.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum SpecUpdateError {
    InvalidInput { field: String, message: String },
    GenerationConflict { expected: u64, actual: u64 },
}

impl fmt::Display for SpecUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput { field, message } => {
                write!(f, "invalid {field}: {message}")
            }
            Self::GenerationConflict { expected, actual } => {
                write!(
                    f,
                    "spec generation conflict: expected {expected}, actual {actual}"
                )
            }
        }
    }
}

impl core::error::Error for SpecUpdateError {}

fn invalid_input(field: &str, message: &str) -> SpecUpdateError {
    SpecUpdateError::InvalidInput {
        field: field.to_string(),
        message: message.to_string(),
    }
}

fn validate_bounded_text(
    field: &str,
    value: &str,
    max_bytes: usize,
    allow_whitespace: bool,
) -> Result<(), SpecUpdateError> {
    if value.is_empty() {
        return Err(invalid_input(field, "must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(invalid_input(
            field,
            &format!("exceeds maximum length of {max_bytes} bytes"),
        ));
    }
    if value.trim() != value {
        return Err(invalid_input(
            field,
            "must not have leading or trailing whitespace",
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(invalid_input(field, "must not contain control characters"));
    }
    if !allow_whitespace && value.chars().any(char::is_whitespace) {
        return Err(invalid_input(field, "must not contain whitespace"));
    }
    Ok(())
}

fn validate_condition_reason(reason: &str) -> Result<(), SpecUpdateError> {
    if reason.len() > MAX_CONDITION_REASON_BYTES {
        return Err(invalid_input(
            "reason",
            &format!("exceeds maximum length of {MAX_CONDITION_REASON_BYTES} bytes"),
        ));
    }
    if reason.chars().any(char::is_control) {
        return Err(invalid_input(
            "reason",
            "must not contain control characters",
        ));
    }
    Ok(())
}

fn find_degraded_reason(conditions: &[MachineCondition]) -> Option<String> {
    if let Some(cond) = conditions
        .iter()
        .find(|c| c.kind == MachineConditionKind::Degraded && c.status == ConditionStatus::True)
    {
        return Some(if cond.reason.is_empty() {
            "machine marked degraded".to_string()
        } else {
            cond.reason.clone()
        });
    }
    if let Some(cond) = conditions
        .iter()
        .find(|c| c.kind == MachineConditionKind::SmokePassed && c.status == ConditionStatus::False)
    {
        return Some(if cond.reason.is_empty() {
            "smoke check failed".to_string()
        } else {
            cond.reason.clone()
        });
    }
    None
}

// r[impl kiln.fleet.machine_drift.cas] r[impl kiln.fleet.machine_drift.cas.conflict]
/// Validate and apply a desired spec update, enforcing monotonic `spec_generation` CAS.
///
/// # Errors
/// Returns [`SpecUpdateError::InvalidInput`] for malformed fields or generation overflow,
/// and [`SpecUpdateError::GenerationConflict`] when `expected_generation` does not match
/// `current.map_or(0, |s| s.spec_generation)`.
pub fn apply_spec_update(
    current: Option<&MachineSpec>,
    req: &SpecUpdateRequest,
    now_ms: u64,
) -> Result<MachineSpec, SpecUpdateError> {
    validate_bounded_text("machine", &req.machine, MAX_MACHINE_NAME_BYTES, false)?;
    validate_bounded_text("target_rev", &req.target_rev, MAX_REV_BYTES, false)?;
    validate_bounded_text(
        "target_flake_ref",
        &req.target_flake_ref,
        MAX_FLAKE_REF_BYTES,
        true,
    )?;

    if let Some(existing) = current
        && existing.machine != req.machine
    {
        return Err(invalid_input(
            "machine",
            "request machine does not match existing spec machine",
        ));
    }

    let actual = current.map_or(0, |spec| spec.spec_generation);
    if let Some(expected) = req.expected_generation
        && expected != actual
    {
        return Err(SpecUpdateError::GenerationConflict { expected, actual });
    }

    let next_generation = actual
        .checked_add(1)
        .ok_or_else(|| invalid_input("spec_generation", "spec_generation overflow"))?;

    Ok(MachineSpec {
        machine: req.machine.clone(),
        target_rev: req.target_rev.clone(),
        target_flake_ref: req.target_flake_ref.clone(),
        spec_generation: next_generation,
        updated_ms: now_ms,
    })
}

// r[impl kiln.fleet.machine_drift.classify] r[impl kiln.fleet.machine_drift.drifted] r[impl kiln.fleet.machine_drift.degraded]
/// Purely classify machine drift from desired spec, observed status, staleness bound, and clock.
#[must_use]
pub fn classify_machine_drift(
    spec: Option<&MachineSpec>,
    status: Option<&MachineObservedStatus>,
    stale_after_ms: u64,
    now_ms: u64,
) -> MachineDriftState {
    let Some(spec) = spec else {
        return MachineDriftState::Unknown {
            reason: "missing machine spec".to_string(),
        };
    };
    let Some(status) = status else {
        return MachineDriftState::Unknown {
            reason: "missing observed status".to_string(),
        };
    };
    if status.machine != spec.machine {
        return MachineDriftState::Unknown {
            reason: "observed status machine mismatch".to_string(),
        };
    }

    let age_ms = now_ms.saturating_sub(status.reported_ms);
    if age_ms > stale_after_ms {
        return MachineDriftState::Unknown {
            reason: format!("observed status stale ({age_ms}ms > {stale_after_ms}ms)"),
        };
    }

    if let Some(reason) = find_degraded_reason(&status.conditions) {
        return MachineDriftState::Degraded { reason };
    }

    let rev_matches = status.observed_rev.as_deref() == Some(spec.target_rev.as_str());
    let generation_synced = status.observed_generation >= spec.spec_generation;
    let is_ready = status
        .conditions
        .iter()
        .any(|c| c.kind == MachineConditionKind::Ready && c.status == ConditionStatus::True);

    if rev_matches && generation_synced && is_ready {
        MachineDriftState::InSync {
            rev: spec.target_rev.clone(),
            generation: spec.spec_generation,
        }
    } else {
        MachineDriftState::Drifted {
            expected_rev: spec.target_rev.clone(),
            observed_rev: status.observed_rev.clone(),
            expected_generation: spec.spec_generation,
            observed_generation: status.observed_generation,
        }
    }
}

/// Insert or replace one machine condition by `kind`, enforcing bounds.
///
/// # Errors
/// Returns [`SpecUpdateError::InvalidInput`] if `condition.reason` fails validation or if
/// inserting a new condition would exceed [`MAX_CONDITIONS_PER_MACHINE`].
pub fn upsert_condition(
    status: &mut MachineObservedStatus,
    condition: MachineCondition,
) -> Result<(), SpecUpdateError> {
    validate_condition_reason(&condition.reason)?;

    if let Some(existing) = status
        .conditions
        .iter_mut()
        .find(|existing| existing.kind == condition.kind)
    {
        *existing = condition;
        return Ok(());
    }

    if status.conditions.len() >= MAX_CONDITIONS_PER_MACHINE {
        return Err(invalid_input(
            "conditions",
            &format!("exceeds maximum of {MAX_CONDITIONS_PER_MACHINE} conditions per machine"),
        ));
    }

    status.conditions.push(condition);
    Ok(())
}

#[cfg(test)]
#[path = "drift_tests.rs"]
mod drift_tests;
