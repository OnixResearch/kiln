//! Pure Self-Healing CI Remediation state machine (`no_std + alloc`).
//!
//! Computes deterministic failure fingerprints and decides whether an observed
//! CI or deploy-guard failure should be skipped, deferred on cooldown,
//! enqueued as repair work, or escalated to an operator. Shells own persistence,
//! clocks, and repair-agent dispatch.

mod check;
mod decide;
#[cfg(test)]
mod tests;

pub use decide::{compute_failure_fingerprint, plan_remediation};

/// Domain separation tag for deterministic remediation failure fingerprints.
pub const REMEDIATION_FINGERPRINT_SCHEMA: &str = "kiln.fleet-remediation-fingerprint.v1";

/// Default maximum remediation attempts per distinct failure fingerprint.
pub const DEFAULT_MAX_REMEDIATION_ATTEMPTS: u32 = 3;

/// Hard upper bound on configurable remediation attempts per fingerprint.
pub const MAX_REMEDIATION_ATTEMPTS_CAP: u32 = 10;

/// Default cooldown window between remediation attempts for the same fingerprint, in ms.
pub const DEFAULT_REMEDIATION_COOLDOWN_MS: u64 = 300_000;

/// Maximum UTF-8 bytes accepted in a failure report's `log_tail`.
pub const MAX_LOG_TAIL_BYTES: usize = 8192;

/// Maximum UTF-8 bytes accepted in a failure report's `error_summary`.
pub const MAX_ERROR_SUMMARY_BYTES: usize = 512;

/// Maximum number of evaluation warnings retained on a failure report.
pub const MAX_EVAL_WARNINGS: usize = 64;

/// Maximum UTF-8 bytes emitted in a planned repair prompt summary.
pub const MAX_REMEDIATION_PROMPT_BYTES: usize = 2048;

/// Maximum UTF-8 bytes accepted for a repository identifier.
pub const MAX_REPOSITORY_BYTES: usize = 256;

/// Maximum UTF-8 bytes accepted for a branch name or branch pattern.
pub const MAX_BRANCH_BYTES: usize = 256;

/// Maximum UTF-8 bytes accepted for a source revision identifier.
pub const MAX_REVISION_BYTES: usize = 128;

/// Maximum UTF-8 bytes accepted for a candidate identifier.
pub const MAX_CANDIDATE_ID_BYTES: usize = 128;

/// Maximum UTF-8 bytes accepted for structured source descriptor fields.
pub const MAX_SOURCE_FIELD_BYTES: usize = 512;

/// Maximum UTF-8 bytes accepted per evaluation warning entry.
pub const MAX_EVAL_WARNING_BYTES: usize = 2048;

/// Subsystem that emitted a CI or deployment failure report.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FailureSource {
    NixEval,
    NixBuild {
        attr_path: alloc::string::String,
        drv_path: Option<alloc::string::String>,
    },
    DeployGuardDegraded {
        host: alloc::string::String,
        failed_check: alloc::string::String,
    },
    CheckGate {
        gate_name: alloc::string::String,
    },
}

/// Pure observation of a CI, evaluation, or deploy-guard failure.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemediationFailureReport {
    pub repository: alloc::string::String,
    pub branch: alloc::string::String,
    pub revision: alloc::string::String,
    pub candidate_id: alloc::string::String,
    pub source: FailureSource,
    pub error_summary: alloc::string::String,
    pub log_tail: alloc::string::String,
    pub eval_warnings: alloc::vec::Vec<alloc::string::String>,
    pub reported_ms: u64,
}

/// Repository or fleet policy governing automated self-healing remediation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemediationPolicy {
    pub enabled: bool,
    pub max_attempts_per_fingerprint: u32,
    pub cooldown_ms: u64,
    pub auto_remediate_branches: alloc::vec::Vec<alloc::string::String>,
    pub escalate_on_deploy_degraded: bool,
}

impl Default for RemediationPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_attempts_per_fingerprint: DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            cooldown_ms: DEFAULT_REMEDIATION_COOLDOWN_MS,
            auto_remediate_branches: alloc::vec![alloc::string::String::from("main")],
            escalate_on_deploy_degraded: false,
        }
    }
}

/// Recorded historical or active remediation attempt for deduplication and budgets.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemediationAttemptRecord {
    pub fingerprint: alloc::string::String,
    pub candidate_id: alloc::string::String,
    pub attempt_number: u32,
    pub started_ms: u64,
    pub active: bool,
}

/// Concrete repair work item emitted when remediation is admitted.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemediationWorkPlan {
    pub fingerprint: alloc::string::String,
    pub repository: alloc::string::String,
    pub branch: alloc::string::String,
    pub revision: alloc::string::String,
    pub candidate_id: alloc::string::String,
    pub attempt_number: u32,
    pub prompt_summary: alloc::string::String,
    pub priority_label: alloc::string::String,
}

/// Pure outcome produced by [`plan_remediation`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RemediationDecision {
    Disabled,
    BranchNotEligible {
        branch: alloc::string::String,
    },
    SkipActiveDuplicate {
        fingerprint: alloc::string::String,
        active_candidate_id: alloc::string::String,
    },
    DeferCooldown {
        fingerprint: alloc::string::String,
        retry_after_ms: u64,
    },
    EnqueueRepairWork(RemediationWorkPlan),
    EscalateOperator {
        fingerprint: alloc::string::String,
        reason: alloc::string::String,
        attempts_exhausted: u32,
    },
}
