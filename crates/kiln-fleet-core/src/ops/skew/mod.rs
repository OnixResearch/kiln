//! Pure machine spec, observed status, and drift classification (`no_std + alloc`).
//!
//! Models Kubernetes-style `spec` / `status` / `observed_generation` semantics
//! for fleet hosts without performing any I/O, clock reads, or storage calls.

mod eval;
#[cfg(test)]
mod tests;

pub use eval::{apply_spec_update, classify_machine_drift, upsert_condition};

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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineSpec {
    pub machine: alloc::string::String,
    pub target_rev: alloc::string::String,
    pub target_flake_ref: alloc::string::String,
    pub spec_generation: u64,
    pub updated_ms: u64,
}

/// Typed Kubernetes-style condition axes reported for a managed machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachineConditionKind {
    Synced,
    Ready,
    SmokePassed,
    Degraded,
}

/// Three-valued condition state matching Kubernetes condition conventions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConditionStatus {
    True,
    False,
    Unknown,
}

/// One typed health or reconciliation condition observed on a machine.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineCondition {
    pub kind: MachineConditionKind,
    pub status: ConditionStatus,
    pub observed_generation: u64,
    pub reason: alloc::string::String,
    pub updated_ms: u64,
}

/// Latest observed runtime state reported by or probed from a managed machine.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineObservedStatus {
    pub machine: alloc::string::String,
    pub observed_rev: Option<alloc::string::String>,
    pub observed_generation: u64,
    pub system_path: Option<alloc::string::String>,
    pub conditions: alloc::vec::Vec<MachineCondition>,
    pub reported_ms: u64,
}

/// Deterministic drift classification derived from desired spec and observed status.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MachineDriftState {
    InSync {
        rev: alloc::string::String,
        generation: u64,
    },
    Drifted {
        expected_rev: alloc::string::String,
        observed_rev: Option<alloc::string::String>,
        expected_generation: u64,
        observed_generation: u64,
    },
    Degraded {
        reason: alloc::string::String,
    },
    Unknown {
        reason: alloc::string::String,
    },
}

/// Optimistically concurrency-controlled update request for a machine's desired spec.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecUpdateRequest {
    pub machine: alloc::string::String,
    pub target_rev: alloc::string::String,
    pub target_flake_ref: alloc::string::String,
    pub expected_generation: Option<u64>,
}

/// Pure validation or compare-and-swap error for spec/condition updates.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum SpecUpdateError {
    InvalidInput {
        field: alloc::string::String,
        message: alloc::string::String,
    },
    GenerationConflict {
        expected: u64,
        actual: u64,
    },
}

impl core::fmt::Display for SpecUpdateError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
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
