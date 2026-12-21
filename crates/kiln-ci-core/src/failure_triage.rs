//! Pure autonomous failure triage & repair work-spec classifier.
//!
//! [`classify_gate_failure`] maps an exact gate receipt, a bounded normalized
//! stderr excerpt, and retry/history facts into an exhaustive [`FailureClass`]
//! and a deterministic [`RepairWorkSpec`] (targeted claim unit, minimal
//! reproducer command, priority, and auto-retry vs dispatch-agent decision).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};

use crate::monorepo::blake3_framed_identity;
use crate::types::{CandidateId, ContentId};

/// Maximum stderr excerpt size admitted for pure failure classification.
pub const MAX_STDERR_EXCERPT_BYTES: usize = 16_384;
/// Hard ceiling on automatic retries for transient failures.
pub const MAX_AUTO_RETRIES: u8 = 2;
/// Domain separation tag for deterministic failure triage identities.
pub const TRIAGE_IDENTITY_DOMAIN: &str = "kiln.ci.failure_triage.v1";

/// Exact receipt emitted by a failed CI gate execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GateFailureReceipt {
    pub candidate_id: CandidateId,
    pub stack_identity: ContentId,
    pub gate_id: String,
    pub target_unit: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub oom_killed: bool,
    pub base_moved: bool,
    pub command: String,
}

/// Prior retry and historical flakiness facts supplied by the shell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RetryHistory {
    pub prior_attempts: u8,
    pub max_auto_retries: u8,
    pub previously_passed_on_same_snapshot: bool,
}

/// Exhaustive root-cause classification for a gate failure.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    DeterministicRegression,
    InfraFlake,
    StaleBase,
    ToolingMisconfig,
    TimeoutOrOom,
}

impl FailureClass {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeterministicRegression => "deterministic_regression",
            Self::InfraFlake => "infra_flake",
            Self::StaleBase => "stale_base",
            Self::ToolingMisconfig => "tooling_misconfig",
            Self::TimeoutOrOom => "timeout_or_oom",
        }
    }
}

/// Priority assigned to the resulting repair or retry work item.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairPriority {
    Critical,
    High,
    Normal,
    Low,
}

impl RepairPriority {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }
}

/// Autonomous action selected by the triage classifier.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairAction {
    AutoRetry {
        attempt_number: u8,
    },
    RebaseAndRespeculate,
    DispatchAgent {
        claim_unit: String,
        reproducer: String,
    },
    EscalateToOperator {
        reason: String,
    },
}

/// Deterministic repair work specification produced by [`classify_gate_failure`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RepairWorkSpec {
    pub triage_identity: ContentId,
    pub failure_class: FailureClass,
    pub claim_unit: String,
    pub reproducer_command: String,
    pub priority: RepairPriority,
    pub action: RepairAction,
    pub matched_signal: String,
}

/// Validation error for malformed triage inputs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriageError {
    EmptyGateId,
    EmptyTargetUnit,
    EmptyCommand,
    StderrExcerptTooLarge { len: usize, max: usize },
}

impl fmt::Display for TriageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyGateId => formatter.write_str("gate_id must not be empty"),
            Self::EmptyTargetUnit => formatter.write_str("target_unit must not be empty"),
            Self::EmptyCommand => formatter.write_str("command must not be empty"),
            Self::StderrExcerptTooLarge { len, max } => {
                write!(formatter, "stderr excerpt length {len} exceeds bound {max}")
            }
        }
    }
}

const STALE_BASE_SIGNALS: [&str; 5] = [
    "merge conflict",
    "conflict in",
    "stale base",
    "non-fast-forward",
    "failed to rebase",
];

const TIMEOUT_OR_OOM_SIGNALS: [&str; 7] = [
    "out of memory",
    "oom-killer",
    "killed (signal 9)",
    "sigkill",
    "timed out",
    "deadline exceeded",
    "memory allocation of",
];

const TOOLING_MISCONFIG_SIGNALS: [&str; 10] = [
    "command not found",
    "no such file or directory",
    "cannot find binary",
    "invalid flag",
    "unknown option",
    "permission denied",
    "missing environment variable",
    "linker `cc` not found",
    "failed to parse manifest",
    "unknown toolchain",
];

const INFRA_FLAKE_SIGNALS: [&str; 12] = [
    "connection reset",
    "connection refused",
    "broken pipe",
    "temporary failure in name resolution",
    "tls handshake",
    "502 bad gateway",
    "503 service unavailable",
    "504 gateway timeout",
    "no space left on device",
    "econnreset",
    "etimedout",
    "rate limit",
];

/// Classify a failed CI gate receipt + normalized stderr excerpt + retry history
/// into an exhaustive [`FailureClass`] and deterministic [`RepairWorkSpec`].
pub fn classify_gate_failure(
    receipt: &GateFailureReceipt,
    stderr_excerpt: &str,
    history: &RetryHistory,
) -> Result<RepairWorkSpec, TriageError> {
    if receipt.gate_id.trim().is_empty() {
        return Err(TriageError::EmptyGateId);
    }
    if receipt.target_unit.trim().is_empty() {
        return Err(TriageError::EmptyTargetUnit);
    }
    if receipt.command.trim().is_empty() {
        return Err(TriageError::EmptyCommand);
    }
    if stderr_excerpt.len() > MAX_STDERR_EXCERPT_BYTES {
        return Err(TriageError::StderrExcerptTooLarge {
            len: stderr_excerpt.len(),
            max: MAX_STDERR_EXCERPT_BYTES,
        });
    }

    let normalized_stderr = normalize_ascii_lower(stderr_excerpt);
    let claim_unit = receipt.target_unit.trim().to_string();
    let reproducer_command = receipt.command.trim().to_string();
    let retry_budget = history.max_auto_retries.min(MAX_AUTO_RETRIES);

    let (failure_class, matched_signal) =
        detect_failure_class(receipt, &normalized_stderr, history);

    let (priority, action) = match failure_class {
        FailureClass::StaleBase => (RepairPriority::High, RepairAction::RebaseAndRespeculate),
        FailureClass::TimeoutOrOom => {
            if receipt.timed_out && !receipt.oom_killed && history.prior_attempts < retry_budget {
                (
                    RepairPriority::Normal,
                    RepairAction::AutoRetry {
                        attempt_number: history.prior_attempts.saturating_add(1),
                    },
                )
            } else {
                (
                    RepairPriority::High,
                    RepairAction::DispatchAgent {
                        claim_unit: claim_unit.clone(),
                        reproducer: reproducer_command.clone(),
                    },
                )
            }
        }
        FailureClass::ToolingMisconfig => (
            RepairPriority::High,
            RepairAction::DispatchAgent {
                claim_unit: claim_unit.clone(),
                reproducer: reproducer_command.clone(),
            },
        ),
        FailureClass::InfraFlake => {
            if history.prior_attempts < retry_budget {
                (
                    RepairPriority::Normal,
                    RepairAction::AutoRetry {
                        attempt_number: history.prior_attempts.saturating_add(1),
                    },
                )
            } else {
                (
                    RepairPriority::Critical,
                    RepairAction::EscalateToOperator {
                        reason: format!(
                            "infra flake on gate {} exhausted {} auto-retries",
                            receipt.gate_id, retry_budget
                        ),
                    },
                )
            }
        }
        FailureClass::DeterministicRegression => (
            RepairPriority::High,
            RepairAction::DispatchAgent {
                claim_unit: claim_unit.clone(),
                reproducer: reproducer_command.clone(),
            },
        ),
    };

    let triage_identity = compute_triage_identity(
        receipt,
        failure_class,
        priority,
        &claim_unit,
        &reproducer_command,
        &action,
        &matched_signal,
    );

    Ok(RepairWorkSpec {
        triage_identity,
        failure_class,
        claim_unit,
        reproducer_command,
        priority,
        action,
        matched_signal,
    })
}

fn detect_failure_class(
    receipt: &GateFailureReceipt,
    normalized_stderr: &str,
    history: &RetryHistory,
) -> (FailureClass, String) {
    if receipt.base_moved {
        return (FailureClass::StaleBase, "receipt.base_moved".to_string());
    }
    if let Some(signal) = first_matching_signal(normalized_stderr, &STALE_BASE_SIGNALS) {
        return (FailureClass::StaleBase, signal.to_string());
    }

    if receipt.oom_killed {
        return (FailureClass::TimeoutOrOom, "receipt.oom_killed".to_string());
    }
    if receipt.timed_out {
        return (FailureClass::TimeoutOrOom, "receipt.timed_out".to_string());
    }
    if receipt.exit_code == Some(137) {
        return (FailureClass::TimeoutOrOom, "exit_code:137".to_string());
    }
    if receipt.exit_code == Some(124) {
        return (FailureClass::TimeoutOrOom, "exit_code:124".to_string());
    }
    if let Some(signal) = first_matching_signal(normalized_stderr, &TIMEOUT_OR_OOM_SIGNALS) {
        return (FailureClass::TimeoutOrOom, signal.to_string());
    }

    if matches!(receipt.exit_code, Some(126 | 127)) {
        return (
            FailureClass::ToolingMisconfig,
            format!("exit_code:{}", receipt.exit_code.unwrap_or(127)),
        );
    }
    if let Some(signal) = first_matching_signal(normalized_stderr, &TOOLING_MISCONFIG_SIGNALS) {
        return (FailureClass::ToolingMisconfig, signal.to_string());
    }

    if history.previously_passed_on_same_snapshot {
        return (
            FailureClass::InfraFlake,
            "history.previously_passed_on_same_snapshot".to_string(),
        );
    }
    if let Some(signal) = first_matching_signal(normalized_stderr, &INFRA_FLAKE_SIGNALS) {
        return (FailureClass::InfraFlake, signal.to_string());
    }

    let regression_signal = match receipt.exit_code {
        Some(code) => format!("deterministic_exit_code:{code}"),
        None => "deterministic_failure".to_string(),
    };
    (FailureClass::DeterministicRegression, regression_signal)
}

fn first_matching_signal<'a>(haystack: &str, signals: &'a [&'a str]) -> Option<&'a str> {
    signals
        .iter()
        .copied()
        .find(|signal| haystack.contains(signal))
}

fn normalize_ascii_lower(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars() {
        if ch.is_ascii_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_space = false;
        }
    }
    out
}

fn compute_triage_identity(
    receipt: &GateFailureReceipt,
    failure_class: FailureClass,
    priority: RepairPriority,
    claim_unit: &str,
    reproducer_command: &str,
    action: &RepairAction,
    matched_signal: &str,
) -> ContentId {
    let action_tag: &str = match action {
        RepairAction::AutoRetry { .. } => "auto_retry",
        RepairAction::RebaseAndRespeculate => "rebase_and_respeculate",
        RepairAction::DispatchAgent { .. } => "dispatch_agent",
        RepairAction::EscalateToOperator { .. } => "escalate_to_operator",
    };
    let attempt_bytes: [u8; 1] = match action {
        RepairAction::AutoRetry { attempt_number } => [*attempt_number],
        RepairAction::RebaseAndRespeculate
        | RepairAction::DispatchAgent { .. }
        | RepairAction::EscalateToOperator { .. } => [0],
    };

    let fields: Vec<(&str, &[u8])> = alloc::vec![
        ("candidate_id", receipt.candidate_id.as_str().as_bytes()),
        ("stack_identity", receipt.stack_identity.as_str().as_bytes()),
        ("gate_id", receipt.gate_id.as_bytes()),
        ("failure_class", failure_class.as_str().as_bytes()),
        ("priority", priority.as_str().as_bytes()),
        ("claim_unit", claim_unit.as_bytes()),
        ("reproducer", reproducer_command.as_bytes()),
        ("action", action_tag.as_bytes()),
        ("attempt", &attempt_bytes),
        ("matched_signal", matched_signal.as_bytes()),
    ];

    blake3_framed_identity(TRIAGE_IDENTITY_DOMAIN, &fields)
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    fn base_receipt() -> Result<GateFailureReceipt, String> {
        let candidate_id = CandidateId::new("cand-42").map_err(|err| err.message)?;
        let mut hex = String::with_capacity(64);
        for _ in 0..64 {
            hex.push('a');
        }
        let stack_identity = ContentId::from_blake3_hex(hex).map_err(|err| err.message)?;
        Ok(GateFailureReceipt {
            candidate_id,
            stack_identity,
            gate_id: "cargo-test".to_string(),
            target_unit: "crates/kiln-ci-core".to_string(),
            exit_code: Some(101),
            timed_out: false,
            oom_killed: false,
            base_moved: false,
            command: "cargo test -p kiln-ci-core".to_string(),
        })
    }

    #[test]
    fn classifies_all_five_failure_classes() -> Result<(), String> {
        let base = base_receipt()?;
        // 1. DeterministicRegression
        let reg = classify_gate_failure(
            &base,
            "error[E0308]: mismatched types\ntest result: FAILED.",
            &RetryHistory {
                prior_attempts: 0,
                max_auto_retries: 2,
                previously_passed_on_same_snapshot: false,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(reg.failure_class, FailureClass::DeterministicRegression);
        assert_eq!(reg.priority, RepairPriority::High);
        assert!(matches!(
            reg.action,
            RepairAction::DispatchAgent {
                ref claim_unit,
                ref reproducer,
            } if claim_unit == "crates/kiln-ci-core" && reproducer == "cargo test -p kiln-ci-core"
        ));

        // 2. InfraFlake -> AutoRetry within budget, EscalateToOperator when exhausted
        let flake_retry = classify_gate_failure(
            &base,
            "error: TLS handshake failed: Connection reset by peer",
            &RetryHistory {
                prior_attempts: 0,
                max_auto_retries: 2,
                previously_passed_on_same_snapshot: false,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(flake_retry.failure_class, FailureClass::InfraFlake);
        assert_eq!(
            flake_retry.action,
            RepairAction::AutoRetry { attempt_number: 1 }
        );

        let flake_escalate = classify_gate_failure(
            &base,
            "503 Service Unavailable from cache mirror",
            &RetryHistory {
                prior_attempts: 2,
                max_auto_retries: 2,
                previously_passed_on_same_snapshot: false,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(flake_escalate.failure_class, FailureClass::InfraFlake);
        assert_eq!(flake_escalate.priority, RepairPriority::Critical);
        assert!(matches!(
            flake_escalate.action,
            RepairAction::EscalateToOperator { .. }
        ));

        // 3. StaleBase
        let mut stale_receipt = base.clone();
        stale_receipt.base_moved = true;
        let stale = classify_gate_failure(&stale_receipt, "", &RetryHistory::default())
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(stale.failure_class, FailureClass::StaleBase);
        assert_eq!(stale.action, RepairAction::RebaseAndRespeculate);

        // 4. ToolingMisconfig
        let mut misconfig_receipt = base.clone();
        misconfig_receipt.exit_code = Some(127);
        let misconfig = classify_gate_failure(
            &misconfig_receipt,
            "bash: cargo: command not found",
            &RetryHistory::default(),
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(misconfig.failure_class, FailureClass::ToolingMisconfig);
        assert!(matches!(
            misconfig.action,
            RepairAction::DispatchAgent { .. }
        ));

        // 5. TimeoutOrOom (OOM dispatches agent; timeout retries while under budget)
        let mut oom_receipt = base.clone();
        oom_receipt.oom_killed = true;
        oom_receipt.exit_code = Some(137);
        let oom = classify_gate_failure(
            &oom_receipt,
            "Killed (signal 9)",
            &RetryHistory {
                prior_attempts: 0,
                max_auto_retries: 2,
                previously_passed_on_same_snapshot: false,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(oom.failure_class, FailureClass::TimeoutOrOom);
        assert!(matches!(oom.action, RepairAction::DispatchAgent { .. }));

        let mut timeout_receipt = base;
        timeout_receipt.timed_out = true;
        timeout_receipt.exit_code = Some(124);
        let timeout = classify_gate_failure(
            &timeout_receipt,
            "process timed out after 300s",
            &RetryHistory {
                prior_attempts: 0,
                max_auto_retries: 2,
                previously_passed_on_same_snapshot: false,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(timeout.failure_class, FailureClass::TimeoutOrOom);
        assert_eq!(
            timeout.action,
            RepairAction::AutoRetry { attempt_number: 1 }
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_inputs_and_oversized_stderr() -> Result<(), String> {
        let base = base_receipt()?;
        let mut empty_gate = base.clone();
        empty_gate.gate_id = "   ".to_string();
        assert_eq!(
            classify_gate_failure(&empty_gate, "", &RetryHistory::default()),
            Err(TriageError::EmptyGateId)
        );

        let mut empty_unit = base.clone();
        empty_unit.target_unit = String::new();
        assert_eq!(
            classify_gate_failure(&empty_unit, "", &RetryHistory::default()),
            Err(TriageError::EmptyTargetUnit)
        );

        let mut empty_cmd = base.clone();
        empty_cmd.command = String::new();
        assert_eq!(
            classify_gate_failure(&empty_cmd, "", &RetryHistory::default()),
            Err(TriageError::EmptyCommand)
        );

        let huge_stderr = "x".repeat(MAX_STDERR_EXCERPT_BYTES + 1);
        assert_eq!(
            classify_gate_failure(&base, &huge_stderr, &RetryHistory::default()),
            Err(TriageError::StderrExcerptTooLarge {
                len: MAX_STDERR_EXCERPT_BYTES + 1,
                max: MAX_STDERR_EXCERPT_BYTES,
            })
        );
        Ok(())
    }

    #[test]
    fn triage_identity_is_deterministic() -> Result<(), String> {
        let receipt = base_receipt()?;
        let history = RetryHistory {
            prior_attempts: 0,
            max_auto_retries: 2,
            previously_passed_on_same_snapshot: false,
        };
        let a = classify_gate_failure(&receipt, "Assertion FAILED: expected 1", &history)
            .map_err(|e| format!("{e:?}"))?;
        let b = classify_gate_failure(&receipt, "  assertion   failed: expected 1 ", &history)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(a.triage_identity, b.triage_identity);
        assert_eq!(a.triage_identity.as_str().len(), 64);
        Ok(())
    }
}
