use alloc::string::ToString;

/// Compute a deterministic, domain-tagged BLAKE3 hex fingerprint over
/// `repository`, `source`, and whitespace-normalized `error_summary`.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if `repository`, `source`, or
/// `error_summary` fails bound or format validation.
pub fn compute_failure_fingerprint(
    report: &super::RemediationFailureReport,
) -> crate::types::CoreResult<alloc::string::String> {
    if !crate::support::bounded_token(&report.repository, super::MAX_REPOSITORY_BYTES) {
        return Err(crate::support::refusal(
            "remediation_invalid_report",
            "repository",
            "repository must be a bounded non-empty ASCII token",
        ));
    }
    super::check::validate_source(&report.source)?;
    let normalized_summary = super::check::normalize_error_summary(&report.error_summary)?;

    let mut bytes = alloc::vec::Vec::new();
    crate::support::push_field(
        &mut bytes,
        super::REMEDIATION_FINGERPRINT_SCHEMA,
        "remediation.fingerprint",
    )?;
    crate::support::push_field(&mut bytes, &report.repository, "remediation.repository")?;
    encode_source_fields(&mut bytes, &report.source)?;
    crate::support::push_field(&mut bytes, &normalized_summary, "remediation.error_summary")?;

    let identity = crate::support::content_identity(&bytes)?;
    Ok(identity.as_str().to_string())
}

fn encode_source_fields(
    bytes: &mut impl core::iter::Extend<u8>,
    source: &super::FailureSource,
) -> crate::types::CoreResult<()> {
    match source {
        super::FailureSource::NixEval => {
            crate::support::push_field(bytes, "nix_eval", "remediation.source.kind")?;
        }
        super::FailureSource::NixBuild {
            attr_path,
            drv_path,
        } => {
            crate::support::push_field(bytes, "nix_build", "remediation.source.kind")?;
            crate::support::push_field(bytes, attr_path, "remediation.source.attr_path")?;
            match drv_path {
                Some(drv) => {
                    crate::support::push_field(bytes, "some", "remediation.source.drv_present")?;
                    crate::support::push_field(bytes, drv, "remediation.source.drv_path")?;
                }
                None => {
                    crate::support::push_field(bytes, "none", "remediation.source.drv_present")?;
                }
            }
        }
        super::FailureSource::DeployGuardDegraded { host, failed_check } => {
            crate::support::push_field(bytes, "deploy_guard_degraded", "remediation.source.kind")?;
            crate::support::push_field(bytes, host, "remediation.source.host")?;
            crate::support::push_field(bytes, failed_check, "remediation.source.failed_check")?;
        }
        super::FailureSource::CheckGate { gate_name } => {
            crate::support::push_field(bytes, "check_gate", "remediation.source.kind")?;
            crate::support::push_field(bytes, gate_name, "remediation.source.gate_name")?;
        }
    }
    Ok(())
}

struct HistorySummary<'a> {
    prior_attempts: u32,
    active_candidate: Option<&'a str>,
    latest_started_ms: Option<u64>,
}

fn summarize_history<'a>(
    history: &'a [super::RemediationAttemptRecord],
    fingerprint: &str,
) -> HistorySummary<'a> {
    let mut prior_attempts: u32 = 0;
    let mut active_candidate: Option<&'a str> = None;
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
    HistorySummary {
        prior_attempts,
        active_candidate,
        latest_started_ms,
    }
}

/// Evaluate whether an observed failure report should trigger automated repair,
/// be skipped/deferred, or escalate to an operator.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if `report` or `policy` violates
/// named input bounds or configuration invariants.
pub fn plan_remediation(
    policy: &super::RemediationPolicy,
    report: &super::RemediationFailureReport,
    history: &[super::RemediationAttemptRecord],
    now_ms: u64,
) -> crate::types::CoreResult<super::RemediationDecision> {
    super::check::validate_report(report)?;
    super::check::validate_policy(policy)?;
    let fingerprint = compute_failure_fingerprint(report)?;

    if !policy.enabled {
        return Ok(super::RemediationDecision::Disabled);
    }
    if !policy
        .auto_remediate_branches
        .iter()
        .any(|pattern| super::check::branch_matches(&report.branch, pattern))
    {
        return Ok(super::RemediationDecision::BranchNotEligible {
            branch: report.branch.clone(),
        });
    }

    let summary = summarize_history(history, &fingerprint);
    if policy.escalate_on_deploy_degraded
        && let super::FailureSource::DeployGuardDegraded { host, failed_check } = &report.source
    {
        return Ok(super::RemediationDecision::EscalateOperator {
            fingerprint,
            reason: alloc::format!(
                "deploy guard degraded on host {host} (failed check: {failed_check})"
            ),
            attempts_exhausted: summary.prior_attempts,
        });
    }
    if let Some(active_candidate_id) = summary.active_candidate {
        return Ok(super::RemediationDecision::SkipActiveDuplicate {
            fingerprint,
            active_candidate_id: alloc::string::String::from(active_candidate_id),
        });
    }
    if summary.prior_attempts >= policy.max_attempts_per_fingerprint {
        return Ok(super::RemediationDecision::EscalateOperator {
            fingerprint,
            reason: alloc::format!(
                "remediation attempt budget exhausted ({}/{} attempts)",
                summary.prior_attempts,
                policy.max_attempts_per_fingerprint
            ),
            attempts_exhausted: summary.prior_attempts,
        });
    }
    if let Some(last_started_ms) = summary.latest_started_ms {
        let cooldown_until_ms =
            u128::from(last_started_ms).saturating_add(u128::from(policy.cooldown_ms));
        let now_u128 = u128::from(now_ms);
        if now_u128 < cooldown_until_ms {
            let retry_after_ms =
                u64::try_from(cooldown_until_ms.saturating_sub(now_u128)).unwrap_or(u64::MAX);
            return Ok(super::RemediationDecision::DeferCooldown {
                fingerprint,
                retry_after_ms,
            });
        }
    }

    Ok(build_enqueue_decision(
        policy,
        report,
        fingerprint,
        summary.prior_attempts,
    ))
}

fn build_enqueue_decision(
    policy: &super::RemediationPolicy,
    report: &super::RemediationFailureReport,
    fingerprint: alloc::string::String,
    prior_attempts: u32,
) -> super::RemediationDecision {
    let attempt_number = prior_attempts.saturating_add(1);
    let priority_label =
        alloc::string::String::from(super::check::priority_for_source(&report.source));
    let prompt_summary = super::check::build_prompt_summary(
        report,
        attempt_number,
        policy.max_attempts_per_fingerprint,
    );
    super::RemediationDecision::EnqueueRepairWork(super::RemediationWorkPlan {
        fingerprint,
        repository: report.repository.clone(),
        branch: report.branch.clone(),
        revision: report.revision.clone(),
        candidate_id: report.candidate_id.clone(),
        attempt_number,
        prompt_summary,
        priority_label,
    })
}
