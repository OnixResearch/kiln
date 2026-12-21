//! Self-healing remediation planning, application, and deploy-guard helpers.

const DEPLOY_GUARD_REPOSITORY: &str = "fleet/deploy-guard";
const DEPLOY_GUARD_BRANCH: &str = "main";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RemediationFailureReportBody {
    repository: String,
    branch: String,
    revision: String,
    candidate_id: String,
    source: kiln_fleet_core::remediation::FailureSource,
    error_summary: String,
    #[serde(default = "crate::runtime::default_empty_string")]
    log_tail: String,
    #[serde(default = "crate::runtime::default_empty_vec")]
    eval_warnings: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    reported_ms: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RemediatePlanBody {
    #[serde(default = "crate::runtime::default_none")]
    policy: Option<kiln_fleet_core::remediation::RemediationPolicy>,
    report: RemediationFailureReportBody,
    #[serde(default = "crate::runtime::default_empty_vec")]
    history: Vec<kiln_fleet_core::remediation::RemediationAttemptRecord>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RemediateApplyBody {
    #[serde(default = "crate::runtime::default_none")]
    policy: Option<kiln_fleet_core::remediation::RemediationPolicy>,
    report: RemediationFailureReportBody,
}

fn default_remediation_policy() -> kiln_fleet_core::remediation::RemediationPolicy {
    kiln_fleet_core::remediation::RemediationPolicy {
        enabled: true,
        max_attempts_per_fingerprint:
            kiln_fleet_core::remediation::DEFAULT_MAX_REMEDIATION_ATTEMPTS,
        cooldown_ms: kiln_fleet_core::remediation::DEFAULT_REMEDIATION_COOLDOWN_MS,
        auto_remediate_branches: vec![String::from("main")],
        escalate_on_deploy_degraded: false,
    }
}

fn build_failure_report(
    body: RemediationFailureReportBody,
    now_ms: u64,
) -> kiln_fleet_core::remediation::RemediationFailureReport {
    kiln_fleet_core::remediation::RemediationFailureReport {
        repository: body.repository,
        branch: body.branch,
        revision: body.revision,
        candidate_id: body.candidate_id,
        source: body.source,
        error_summary: body.error_summary,
        log_tail: body.log_tail,
        eval_warnings: body.eval_warnings,
        reported_ms: body.reported_ms.unwrap_or(now_ms),
    }
}

fn sanitize_bounded_summary(raw: &str, fallback: &str, max_bytes: usize) -> String {
    let mut normalized = String::with_capacity(max_bytes);
    for word in raw.split_whitespace() {
        let cleaned: String = word.chars().filter(|ch| !ch.is_control()).collect();
        if cleaned.is_empty() {
            continue;
        }
        if !normalized.is_empty() {
            if normalized.len().saturating_add(1) > max_bytes {
                break;
            }
            normalized.push(' ');
        }
        let remaining = max_bytes.saturating_sub(normalized.len());
        if remaining == 0 {
            break;
        }
        if cleaned.len() <= remaining {
            normalized.push_str(&cleaned);
        } else {
            let mut end = remaining;
            while end > 0 && !cleaned.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            normalized.push_str(cleaned.get(..end).unwrap_or(""));
            break;
        }
    }
    if normalized.is_empty() {
        fallback.to_owned()
    } else {
        normalized
    }
}

fn sanitize_bounded_revision(candidate: Option<&str>) -> String {
    if let Some(rev) = candidate
        && !rev.is_empty()
        && rev.len() <= kiln_fleet_core::remediation::MAX_REVISION_BYTES
        && rev.bytes().all(|byte| byte.is_ascii_graphic())
    {
        rev.to_owned()
    } else {
        "unknown".to_owned()
    }
}

fn extract_deploy_guard_failure(
    status: &kiln_fleet_core::drift::MachineObservedStatus,
) -> Option<(&'static str, &str, &'static str)> {
    status
        .conditions
        .iter()
        .find(|cond| {
            cond.kind == kiln_fleet_core::drift::MachineConditionKind::Degraded
                && cond.status == kiln_fleet_core::drift::ConditionStatus::True
        })
        .map(|cond| {
            (
                "degraded",
                cond.reason.as_str(),
                "machine reported degraded",
            )
        })
        .or_else(|| {
            status
                .conditions
                .iter()
                .find(|cond| {
                    cond.kind == kiln_fleet_core::drift::MachineConditionKind::SmokePassed
                        && cond.status == kiln_fleet_core::drift::ConditionStatus::False
                })
                .map(|cond| {
                    (
                        "smoke_passed",
                        cond.reason.as_str(),
                        "machine smoke check failed",
                    )
                })
        })
}

pub(in crate::gateway::coord) fn plan_deploy_guard_remediation(
    host: &str,
    status: &kiln_fleet_core::drift::MachineObservedStatus,
    target_rev: Option<&str>,
    now_ms: u64,
) -> Option<serde_json::Value> {
    let (failed_check, reason, default_reason) = extract_deploy_guard_failure(status)?;
    let failure_report = kiln_fleet_core::remediation::RemediationFailureReport {
        repository: DEPLOY_GUARD_REPOSITORY.to_owned(),
        branch: DEPLOY_GUARD_BRANCH.to_owned(),
        revision: sanitize_bounded_revision(status.observed_rev.as_deref().or(target_rev)),
        candidate_id: format!("deploy-guard-{host}-gen-{}", status.observed_generation),
        source: kiln_fleet_core::remediation::FailureSource::DeployGuardDegraded {
            host: host.to_owned(),
            failed_check: failed_check.to_owned(),
        },
        error_summary: sanitize_bounded_summary(
            reason,
            default_reason,
            kiln_fleet_core::remediation::MAX_ERROR_SUMMARY_BYTES,
        ),
        log_tail: String::new(),
        eval_warnings: Vec::new(),
        reported_ms: now_ms,
    };
    let policy = default_remediation_policy();
    let fingerprint =
        kiln_fleet_core::remediation::compute_failure_fingerprint(&failure_report).ok()?;
    let decision =
        kiln_fleet_core::remediation::plan_remediation(&policy, &failure_report, &[], now_ms)
            .ok()?;
    Some(serde_json::json!({
        "fingerprint": fingerprint,
        "decision": decision,
    }))
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn remediate_plan(
        &self,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: RemediatePlanBody = crate::gateway::core::diag::parse_body(body)?;
        let report = build_failure_report(parsed.report, now_ms);
        let policy = parsed.policy.unwrap_or_else(default_remediation_policy);
        let fingerprint = kiln_fleet_core::remediation::compute_failure_fingerprint(&report)
            .map_err(|diagnostic| {
                crate::gateway::core::err_reply(400, &diagnostic.code, diagnostic.message)
            })?;
        let decision = kiln_fleet_core::remediation::plan_remediation(
            &policy,
            &report,
            &parsed.history,
            now_ms,
        )
        .map_err(|diagnostic| {
            crate::gateway::core::err_reply(400, &diagnostic.code, diagnostic.message)
        })?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "fingerprint": fingerprint,
                "decision": decision,
            }),
        ))
    }

    pub(in crate::gateway) fn remediate_apply(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: RemediateApplyBody = crate::gateway::core::diag::parse_body(body)?;
        let is_admin = if principal.token_id.is_some() {
            principal.is_admin()
        } else {
            self.is_effective_operator(principal.machine.as_str())
        };
        if !is_admin {
            if principal.token_id.is_none() {
                return Err(crate::gateway::core::err_reply(
                    403,
                    "fleet_operator",
                    "only an operator machine or authorized API token may apply remediation",
                ));
            }
            if !kiln_fleet_core::tokens::role_permits(
                principal.role,
                kiln_fleet_core::tokens::ApiTokenAction::ManageEffects,
            ) {
                return Err(crate::gateway::core::err_reply(
                    403,
                    "fleet_token",
                    "api token role does not permit remediation application",
                ));
            }
            let repo_trimmed = parsed.report.repository.trim();
            let repo_allowed = !repo_trimmed.is_empty()
                && principal.allowed_repos.iter().any(|pattern| {
                    kiln_fleet_core::tokens::repo_matches_scope(repo_trimmed, pattern)
                });
            if !repo_allowed {
                return Err(crate::gateway::core::err_reply(
                    403,
                    "fleet_token_repo_denied",
                    format!(
                        "api token `{}` is not authorized to apply remediation for repository `{}`",
                        principal.display_name(),
                        parsed.report.repository
                    ),
                ));
            }
        }
        let report = build_failure_report(parsed.report, now_ms);
        // Strip caller-supplied RemediationPolicy overrides from non-admins so
        // non-admins cannot bypass branch allowlists, attempt caps, or cooldowns.
        let policy = if is_admin {
            parsed.policy.unwrap_or_else(default_remediation_policy)
        } else {
            default_remediation_policy()
        };
        let mut pool = self.open("POST /v1/remediate/apply")?;
        let outcome = crate::gateway::core::checked_out_mut(&mut pool)?
            .enqueue_remediation_work(&policy, &report, now_ms)
            .map_err(|error| {
                crate::gateway::core::diag::mappers::remediation_apply_error(&error)
            })?;
        crate::log::info(
            "api.remediation_applied",
            serde_json::json!({
                "actor": principal.display_name(),
                "fingerprint": outcome.fingerprint,
                "enqueued": outcome.enqueued,
                "attempt_key": outcome.attempt_key,
                "work_identity": outcome.work_identity,
            }),
        );
        let status = if outcome.enqueued { 201 } else { 200 };
        Ok(crate::http::Response::new(
            status,
            serde_json::json!(outcome),
        ))
    }
}
