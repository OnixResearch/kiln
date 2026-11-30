//! Pure Self-Healing CI Remediation state machine (`no_std + alloc`).
//!
//! Computes deterministic failure fingerprints and decides whether an observed
//! CI or deploy-guard failure should be skipped, deferred on cooldown,
//! enqueued as repair work, or escalated to an operator. Shells own persistence,
//! clocks, and repair-agent dispatch.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use super::{bounded_line, bounded_token, content_identity, push_field, refusal};
use crate::types::CoreResult;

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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FailureSource {
    NixEval,
    NixBuild {
        attr_path: String,
        drv_path: Option<String>,
    },
    DeployGuardDegraded {
        host: String,
        failed_check: String,
    },
    CheckGate {
        gate_name: String,
    },
}

/// Pure observation of a CI, evaluation, or deploy-guard failure.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemediationFailureReport {
    pub repository: String,
    pub branch: String,
    pub revision: String,
    pub candidate_id: String,
    pub source: FailureSource,
    pub error_summary: String,
    pub log_tail: String,
    pub eval_warnings: Vec<String>,
    pub reported_ms: u64,
}

/// Repository or fleet policy governing automated self-healing remediation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemediationPolicy {
    pub enabled: bool,
    pub max_attempts_per_fingerprint: u32,
    pub cooldown_ms: u64,
    pub auto_remediate_branches: Vec<String>,
    pub escalate_on_deploy_degraded: bool,
}

impl Default for RemediationPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_attempts_per_fingerprint: DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            cooldown_ms: DEFAULT_REMEDIATION_COOLDOWN_MS,
            auto_remediate_branches: vec![String::from("main")],
            escalate_on_deploy_degraded: false,
        }
    }
}

/// Recorded historical or active remediation attempt for deduplication and budgets.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemediationAttemptRecord {
    pub fingerprint: String,
    pub candidate_id: String,
    pub attempt_number: u32,
    pub started_ms: u64,
    pub active: bool,
}

/// Concrete repair work item emitted when remediation is admitted.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemediationWorkPlan {
    pub fingerprint: String,
    pub repository: String,
    pub branch: String,
    pub revision: String,
    pub candidate_id: String,
    pub attempt_number: u32,
    pub prompt_summary: String,
    pub priority_label: String,
}

/// Pure outcome produced by [`plan_remediation`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RemediationDecision {
    Disabled,
    BranchNotEligible {
        branch: String,
    },
    SkipActiveDuplicate {
        fingerprint: String,
        active_candidate_id: String,
    },
    DeferCooldown {
        fingerprint: String,
        retry_after_ms: u64,
    },
    EnqueueRepairWork(RemediationWorkPlan),
    EscalateOperator {
        fingerprint: String,
        reason: String,
        attempts_exhausted: u32,
    },
}

fn validate_source(source: &FailureSource) -> CoreResult<()> {
    match source {
        FailureSource::NixEval => Ok(()),
        FailureSource::NixBuild {
            attr_path,
            drv_path,
        } => {
            if !bounded_line(attr_path, MAX_SOURCE_FIELD_BYTES) {
                return Err(refusal(
                    "remediation_invalid_source",
                    "source.attr_path",
                    "nix_build attr_path must be bounded single-line text",
                ));
            }
            if let Some(drv) = drv_path
                && !bounded_line(drv, MAX_SOURCE_FIELD_BYTES)
            {
                return Err(refusal(
                    "remediation_invalid_source",
                    "source.drv_path",
                    "nix_build drv_path must be bounded single-line text",
                ));
            }
            Ok(())
        }
        FailureSource::DeployGuardDegraded { host, failed_check } => {
            if !bounded_token(host, MAX_SOURCE_FIELD_BYTES) {
                return Err(refusal(
                    "remediation_invalid_source",
                    "source.host",
                    "deploy_guard_degraded host must be a bounded ASCII token",
                ));
            }
            if !bounded_line(failed_check, MAX_SOURCE_FIELD_BYTES) {
                return Err(refusal(
                    "remediation_invalid_source",
                    "source.failed_check",
                    "deploy_guard_degraded failed_check must be bounded single-line text",
                ));
            }
            Ok(())
        }
        FailureSource::CheckGate { gate_name } => {
            if !bounded_line(gate_name, MAX_SOURCE_FIELD_BYTES) {
                return Err(refusal(
                    "remediation_invalid_source",
                    "source.gate_name",
                    "check_gate gate_name must be bounded single-line text",
                ));
            }
            Ok(())
        }
    }
}

fn normalize_error_summary(summary: &str) -> CoreResult<String> {
    if summary.len() > MAX_ERROR_SUMMARY_BYTES {
        return Err(refusal(
            "remediation_invalid_report",
            "error_summary",
            "error_summary exceeds MAX_ERROR_SUMMARY_BYTES",
        ));
    }
    if summary
        .chars()
        .any(|ch| ch.is_control() && !ch.is_whitespace())
    {
        return Err(refusal(
            "remediation_invalid_report",
            "error_summary",
            "error_summary contains non-whitespace control characters",
        ));
    }
    let mut normalized = String::new();
    for word in summary.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    if normalized.is_empty() {
        return Err(refusal(
            "remediation_invalid_report",
            "error_summary",
            "error_summary must not be empty or whitespace-only",
        ));
    }
    Ok(normalized)
}

fn validate_report(report: &RemediationFailureReport) -> CoreResult<()> {
    if !bounded_token(&report.repository, MAX_REPOSITORY_BYTES) {
        return Err(refusal(
            "remediation_invalid_report",
            "repository",
            "repository must be a bounded non-empty ASCII token",
        ));
    }
    if !bounded_token(&report.branch, MAX_BRANCH_BYTES) {
        return Err(refusal(
            "remediation_invalid_report",
            "branch",
            "branch must be a bounded non-empty ASCII token",
        ));
    }
    if !bounded_token(&report.revision, MAX_REVISION_BYTES) {
        return Err(refusal(
            "remediation_invalid_report",
            "revision",
            "revision must be a bounded non-empty ASCII token",
        ));
    }
    if !bounded_token(&report.candidate_id, MAX_CANDIDATE_ID_BYTES) {
        return Err(refusal(
            "remediation_invalid_report",
            "candidate_id",
            "candidate_id must be a bounded non-empty ASCII token",
        ));
    }
    validate_source(&report.source)?;
    let _ = normalize_error_summary(&report.error_summary)?;
    if report.log_tail.len() > MAX_LOG_TAIL_BYTES {
        return Err(refusal(
            "remediation_invalid_report",
            "log_tail",
            "log_tail exceeds MAX_LOG_TAIL_BYTES",
        ));
    }
    if report.eval_warnings.len() > MAX_EVAL_WARNINGS {
        return Err(refusal(
            "remediation_invalid_report",
            "eval_warnings",
            "eval_warnings exceeds MAX_EVAL_WARNINGS",
        ));
    }
    for warning in &report.eval_warnings {
        if warning.len() > MAX_EVAL_WARNING_BYTES {
            return Err(refusal(
                "remediation_invalid_report",
                "eval_warnings",
                "eval_warning entry exceeds MAX_EVAL_WARNING_BYTES",
            ));
        }
    }
    Ok(())
}

fn validate_policy(policy: &RemediationPolicy) -> CoreResult<()> {
    if !policy.enabled {
        return Ok(());
    }
    if policy.max_attempts_per_fingerprint == 0
        || policy.max_attempts_per_fingerprint > MAX_REMEDIATION_ATTEMPTS_CAP
    {
        return Err(refusal(
            "remediation_invalid_policy",
            "max_attempts_per_fingerprint",
            "max_attempts_per_fingerprint must be within 1..=MAX_REMEDIATION_ATTEMPTS_CAP when enabled",
        ));
    }
    for pattern in &policy.auto_remediate_branches {
        if !bounded_token(pattern, MAX_BRANCH_BYTES) {
            return Err(refusal(
                "remediation_invalid_policy",
                "auto_remediate_branches",
                "branch pattern must be a bounded non-empty ASCII token",
            ));
        }
    }
    Ok(())
}

fn branch_matches(branch: &str, pattern: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        branch.starts_with(prefix)
    } else {
        branch == pattern
    }
}

fn priority_for_source(source: &FailureSource) -> &'static str {
    match source {
        FailureSource::DeployGuardDegraded { .. } => "urgent",
        FailureSource::NixBuild { .. } | FailureSource::NixEval => "high",
        FailureSource::CheckGate { .. } => "normal",
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return String::from(text);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    String::from(text.get(..end).unwrap_or(""))
}

fn format_source_label(source: &FailureSource) -> String {
    match source {
        FailureSource::NixEval => String::from("nix_eval"),
        FailureSource::NixBuild {
            attr_path,
            drv_path,
        } => match drv_path {
            Some(drv) => format!("nix_build({attr_path}, drv={drv})"),
            None => format!("nix_build({attr_path})"),
        },
        FailureSource::DeployGuardDegraded { host, failed_check } => {
            format!("deploy_guard_degraded(host={host}, check={failed_check})")
        }
        FailureSource::CheckGate { gate_name } => format!("check_gate({gate_name})"),
    }
}

fn build_prompt_summary(
    report: &RemediationFailureReport,
    attempt_number: u32,
    max_attempts: u32,
) -> String {
    let source_label = format_source_label(&report.source);
    let normalized_summary = normalize_error_summary(&report.error_summary)
        .unwrap_or_else(|_| report.error_summary.clone());
    let mut prompt = format!(
        "Remediate {source_label} failure in {} branch={} rev={} candidate={} (attempt {attempt_number}/{max_attempts}): {normalized_summary}",
        report.repository, report.branch, report.revision, report.candidate_id
    );
    if !report.eval_warnings.is_empty() {
        prompt.push_str("\nEval warnings:\n");
        for warning in &report.eval_warnings {
            prompt.push_str("- ");
            prompt.push_str(warning);
            prompt.push('\n');
            if prompt.len() >= MAX_REMEDIATION_PROMPT_BYTES {
                break;
            }
        }
    }
    if !report.log_tail.is_empty() && prompt.len() < MAX_REMEDIATION_PROMPT_BYTES {
        prompt.push_str("\nLog tail:\n");
        prompt.push_str(&report.log_tail);
    }
    truncate_utf8(&prompt, MAX_REMEDIATION_PROMPT_BYTES)
}

/// Compute a deterministic, domain-tagged BLAKE3 hex fingerprint over
/// `repository`, `source`, and whitespace-normalized `error_summary`.
///
/// Invariant to `revision`, `candidate_id`, `reported_ms`, and `log_tail`
/// so recurring identical failures deduplicate across commits and timestamps.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if `repository`, `source`, or
/// `error_summary` fails bound or format validation.
pub fn compute_failure_fingerprint(report: &RemediationFailureReport) -> CoreResult<String> {
    if !bounded_token(&report.repository, MAX_REPOSITORY_BYTES) {
        return Err(refusal(
            "remediation_invalid_report",
            "repository",
            "repository must be a bounded non-empty ASCII token",
        ));
    }
    validate_source(&report.source)?;
    let normalized_summary = normalize_error_summary(&report.error_summary)?;

    let mut bytes = Vec::new();
    push_field(
        &mut bytes,
        REMEDIATION_FINGERPRINT_SCHEMA,
        "remediation.fingerprint",
    )?;
    push_field(&mut bytes, &report.repository, "remediation.repository")?;
    match &report.source {
        FailureSource::NixEval => {
            push_field(&mut bytes, "nix_eval", "remediation.source.kind")?;
        }
        FailureSource::NixBuild {
            attr_path,
            drv_path,
        } => {
            push_field(&mut bytes, "nix_build", "remediation.source.kind")?;
            push_field(&mut bytes, attr_path, "remediation.source.attr_path")?;
            match drv_path {
                Some(drv) => {
                    push_field(&mut bytes, "some", "remediation.source.drv_present")?;
                    push_field(&mut bytes, drv, "remediation.source.drv_path")?;
                }
                None => {
                    push_field(&mut bytes, "none", "remediation.source.drv_present")?;
                }
            }
        }
        FailureSource::DeployGuardDegraded { host, failed_check } => {
            push_field(
                &mut bytes,
                "deploy_guard_degraded",
                "remediation.source.kind",
            )?;
            push_field(&mut bytes, host, "remediation.source.host")?;
            push_field(&mut bytes, failed_check, "remediation.source.failed_check")?;
        }
        FailureSource::CheckGate { gate_name } => {
            push_field(&mut bytes, "check_gate", "remediation.source.kind")?;
            push_field(&mut bytes, gate_name, "remediation.source.gate_name")?;
        }
    }
    push_field(&mut bytes, &normalized_summary, "remediation.error_summary")?;

    let identity = content_identity(&bytes)?;
    Ok(identity.as_str().to_string())
}

/// Evaluate whether an observed failure report should trigger automated repair,
/// be skipped/deferred, or escalate to an operator.
///
/// Enforces policy rules in strict priority order:
/// 1. Disabled policy -> [`RemediationDecision::Disabled`]
/// 2. Branch filter -> [`RemediationDecision::BranchNotEligible`]
/// 3. Immediate deploy-guard escalation -> [`RemediationDecision::EscalateOperator`]
/// 4. Active duplicate in flight -> [`RemediationDecision::SkipActiveDuplicate`]
/// 5. Attempt budget exhausted -> [`RemediationDecision::EscalateOperator`]
/// 6. Cooldown active -> [`RemediationDecision::DeferCooldown`]
/// 7. Admit repair plan -> [`RemediationDecision::EnqueueRepairWork`]
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if `report` or `policy` violates
/// named input bounds or configuration invariants.
pub fn plan_remediation(
    policy: &RemediationPolicy,
    report: &RemediationFailureReport,
    history: &[RemediationAttemptRecord],
    now_ms: u64,
) -> CoreResult<RemediationDecision> {
    validate_report(report)?;
    validate_policy(policy)?;
    let fingerprint = compute_failure_fingerprint(report)?;

    if !policy.enabled {
        return Ok(RemediationDecision::Disabled);
    }

    if !policy
        .auto_remediate_branches
        .iter()
        .any(|pattern| branch_matches(&report.branch, pattern))
    {
        return Ok(RemediationDecision::BranchNotEligible {
            branch: report.branch.clone(),
        });
    }

    let mut prior_attempts: u32 = 0;
    let mut active_candidate: Option<&str> = None;
    let mut latest_started_ms: Option<u64> = None;

    for record in history {
        if record.fingerprint != fingerprint {
            continue;
        }
        prior_attempts = prior_attempts.saturating_add(1);
        if record.active && active_candidate.is_none() {
            active_candidate = Some(record.candidate_id.as_str());
        }
        latest_started_ms = Some(match latest_started_ms {
            Some(prev) => prev.max(record.started_ms),
            None => record.started_ms,
        });
    }

    if policy.escalate_on_deploy_degraded
        && let FailureSource::DeployGuardDegraded { host, failed_check } = &report.source
    {
        return Ok(RemediationDecision::EscalateOperator {
            fingerprint,
            reason: format!("deploy guard degraded on host {host} (failed check: {failed_check})"),
            attempts_exhausted: prior_attempts,
        });
    }

    if let Some(active_candidate_id) = active_candidate {
        return Ok(RemediationDecision::SkipActiveDuplicate {
            fingerprint,
            active_candidate_id: String::from(active_candidate_id),
        });
    }

    if prior_attempts >= policy.max_attempts_per_fingerprint {
        return Ok(RemediationDecision::EscalateOperator {
            fingerprint,
            reason: format!(
                "remediation attempt budget exhausted ({prior_attempts}/{} attempts)",
                policy.max_attempts_per_fingerprint
            ),
            attempts_exhausted: prior_attempts,
        });
    }

    if let Some(last_started_ms) = latest_started_ms {
        let cooldown_until_ms = last_started_ms.saturating_add(policy.cooldown_ms);
        if now_ms < cooldown_until_ms {
            return Ok(RemediationDecision::DeferCooldown {
                fingerprint,
                retry_after_ms: cooldown_until_ms.saturating_sub(now_ms),
            });
        }
    }

    let attempt_number = prior_attempts.saturating_add(1);
    let priority_label = String::from(priority_for_source(&report.source));
    let prompt_summary =
        build_prompt_summary(report, attempt_number, policy.max_attempts_per_fingerprint);

    Ok(RemediationDecision::EnqueueRepairWork(
        RemediationWorkPlan {
            fingerprint,
            repository: report.repository.clone(),
            branch: report.branch.clone(),
            revision: report.revision.clone(),
            candidate_id: report.candidate_id.clone(),
            attempt_number,
            prompt_summary,
            priority_label,
        },
    ))
}

#[cfg(test)]
#[path = "remediation_tests.rs"]
mod tests;
