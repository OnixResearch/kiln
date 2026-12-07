pub(super) fn validate_source(source: &super::FailureSource) -> crate::types::CoreResult<()> {
    match source {
        super::FailureSource::NixEval => Ok(()),
        super::FailureSource::NixBuild {
            attr_path,
            drv_path,
        } => {
            if !crate::support::bounded_line(attr_path, super::MAX_SOURCE_FIELD_BYTES) {
                return Err(crate::support::refusal(
                    "remediation_invalid_source",
                    "source.attr_path",
                    "nix_build attr_path must be bounded single-line text",
                ));
            }
            if let Some(drv) = drv_path
                && !crate::support::bounded_line(drv, super::MAX_SOURCE_FIELD_BYTES)
            {
                return Err(crate::support::refusal(
                    "remediation_invalid_source",
                    "source.drv_path",
                    "nix_build drv_path must be bounded single-line text",
                ));
            }
            Ok(())
        }
        super::FailureSource::DeployGuardDegraded { host, failed_check } => {
            if !crate::support::bounded_token(host, super::MAX_SOURCE_FIELD_BYTES) {
                return Err(crate::support::refusal(
                    "remediation_invalid_source",
                    "source.host",
                    "deploy_guard_degraded host must be a bounded ASCII token",
                ));
            }
            if !crate::support::bounded_line(failed_check, super::MAX_SOURCE_FIELD_BYTES) {
                return Err(crate::support::refusal(
                    "remediation_invalid_source",
                    "source.failed_check",
                    "deploy_guard_degraded failed_check must be bounded single-line text",
                ));
            }
            Ok(())
        }
        super::FailureSource::CheckGate { gate_name } => {
            if !crate::support::bounded_line(gate_name, super::MAX_SOURCE_FIELD_BYTES) {
                return Err(crate::support::refusal(
                    "remediation_invalid_source",
                    "source.gate_name",
                    "check_gate gate_name must be bounded single-line text",
                ));
            }
            Ok(())
        }
    }
}

pub(super) fn normalize_error_summary(
    summary: &str,
) -> crate::types::CoreResult<alloc::string::String> {
    if summary.len() > super::MAX_ERROR_SUMMARY_BYTES {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "error_summary",
            "error_summary exceeds MAX_ERROR_SUMMARY_BYTES",
        ));
    }
    if summary
        .chars()
        .any(|ch| ch.is_control() && !ch.is_whitespace())
    {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "error_summary",
            "error_summary contains non-whitespace control characters",
        ));
    }
    let mut normalized = alloc::string::String::with_capacity(summary.len());
    for word in summary.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    if normalized.is_empty() {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "error_summary",
            "error_summary must not be empty or whitespace-only",
        ));
    }
    Ok(normalized)
}

pub(super) fn validate_report(
    report: &super::RemediationFailureReport,
) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_token(&report.repository, super::MAX_REPOSITORY_BYTES) {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "repository",
            "repository must be a bounded non-empty ASCII token",
        ));
    }
    if !crate::support::bounded_token(&report.branch, super::MAX_BRANCH_BYTES) {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "branch",
            "branch must be a bounded non-empty ASCII token",
        ));
    }
    if !crate::support::bounded_token(&report.revision, super::MAX_REVISION_BYTES) {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "revision",
            "revision must be a bounded non-empty ASCII token",
        ));
    }
    if !crate::support::bounded_token(&report.candidate_id, super::MAX_CANDIDATE_ID_BYTES) {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "candidate_id",
            "candidate_id must be a bounded non-empty ASCII token",
        ));
    }
    validate_source(&report.source)?;
    let _ = normalize_error_summary(&report.error_summary)?;
    if report.log_tail.len() > super::MAX_LOG_TAIL_BYTES {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "log_tail",
            "log_tail exceeds MAX_LOG_TAIL_BYTES",
        ));
    }
    if report.eval_warnings.len() > super::MAX_EVAL_WARNINGS {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "eval_warnings",
            "eval_warnings exceeds MAX_EVAL_WARNINGS",
        ));
    }
    for warning in &report.eval_warnings {
        if warning.len() > super::MAX_EVAL_WARNING_BYTES {
            return Err(crate::support::refusal(
                "remediation_invalid_report",
                "eval_warnings",
                "eval_warning entry exceeds MAX_EVAL_WARNING_BYTES",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_policy(policy: &super::RemediationPolicy) -> crate::types::CoreResult<()> {
    if !policy.enabled {
        return Ok(());
    }
    if policy.max_attempts_per_fingerprint == 0
        || policy.max_attempts_per_fingerprint > super::MAX_REMEDIATION_ATTEMPTS_CAP
    {
        return Err(crate::support::refusal(
            "remediation_invalid_policy",
            "max_attempts_per_fingerprint",
            "max_attempts_per_fingerprint must be within 1..=MAX_REMEDIATION_ATTEMPTS_CAP when enabled",
        ));
    }
    for pattern in &policy.auto_remediate_branches {
        if !crate::support::bounded_token(pattern, super::MAX_BRANCH_BYTES) {
            return Err(crate::support::refusal(
                "remediation_invalid_policy",
                "auto_remediate_branches",
                "branch pattern must be a bounded non-empty ASCII token",
            ));
        }
    }
    Ok(())
}

pub(super) fn branch_matches(branch: &str, pattern: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        branch.starts_with(prefix)
    } else {
        branch == pattern
    }
}

pub(super) fn priority_for_source(source: &super::FailureSource) -> &'static str {
    match source {
        super::FailureSource::DeployGuardDegraded { .. } => "urgent",
        super::FailureSource::NixBuild { .. } | super::FailureSource::NixEval => "high",
        super::FailureSource::CheckGate { .. } => "normal",
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> alloc::string::String {
    if text.len() <= max_bytes {
        return alloc::string::String::from(text);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    alloc::string::String::from(text.get(..end).unwrap_or(""))
}

fn format_source_label(source: &super::FailureSource) -> alloc::string::String {
    match source {
        super::FailureSource::NixEval => alloc::string::String::from("nix_eval"),
        super::FailureSource::NixBuild {
            attr_path,
            drv_path,
        } => match drv_path {
            Some(drv) => alloc::format!("nix_build({attr_path}, drv={drv})"),
            None => alloc::format!("nix_build({attr_path})"),
        },
        super::FailureSource::DeployGuardDegraded { host, failed_check } => {
            alloc::format!("deploy_guard_degraded(host={host}, check={failed_check})")
        }
        super::FailureSource::CheckGate { gate_name } => {
            alloc::format!("check_gate({gate_name})")
        }
    }
}

pub(super) fn build_prompt_summary(
    report: &super::RemediationFailureReport,
    attempt_number: u32,
    max_attempts: u32,
) -> alloc::string::String {
    let source_label = format_source_label(&report.source);
    let normalized_summary = normalize_error_summary(&report.error_summary)
        .unwrap_or_else(|_| report.error_summary.clone());
    let mut prompt = alloc::format!(
        "Remediate {source_label} failure in {} branch={} rev={} candidate={} (attempt {attempt_number}/{max_attempts}): {normalized_summary}",
        report.repository,
        report.branch,
        report.revision,
        report.candidate_id
    );
    if !report.eval_warnings.is_empty() {
        prompt.push_str("\nEval warnings:\n");
        for warning in &report.eval_warnings {
            prompt.push_str("- ");
            prompt.push_str(warning);
            prompt.push('\n');
            if prompt.len() >= super::MAX_REMEDIATION_PROMPT_BYTES {
                break;
            }
        }
    }
    if !report.log_tail.is_empty() && prompt.len() < super::MAX_REMEDIATION_PROMPT_BYTES {
        prompt.push_str("\nLog tail:\n");
        prompt.push_str(&report.log_tail);
    }
    truncate_utf8(&prompt, super::MAX_REMEDIATION_PROMPT_BYTES)
}
