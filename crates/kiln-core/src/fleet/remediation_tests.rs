use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::*;

fn sample_report(source: FailureSource) -> RemediationFailureReport {
    RemediationFailureReport {
        repository: String::from("onixresearch/kiln"),
        branch: String::from("main"),
        revision: String::from("abc123def456"),
        candidate_id: String::from("cand-001"),
        source,
        error_summary: String::from("builder for '/nix/store/demo.drv' failed with exit code 1"),
        log_tail: String::from("2026-11-30T06:00:00Z error: missing dependency"),
        eval_warnings: vec![String::from("evaluation warning: deprecated option")],
        reported_ms: 1_000_000,
    }
}

fn attempt(
    fingerprint: &str,
    candidate_id: &str,
    attempt_number: u32,
    started_ms: u64,
    active: bool,
) -> RemediationAttemptRecord {
    RemediationAttemptRecord {
        fingerprint: String::from(fingerprint),
        candidate_id: String::from(candidate_id),
        attempt_number,
        started_ms,
        active,
    }
}

#[test]
fn defaults_match_named_constants() {
    let policy = RemediationPolicy::default();
    assert!(policy.enabled);
    assert_eq!(
        policy.max_attempts_per_fingerprint,
        DEFAULT_MAX_REMEDIATION_ATTEMPTS
    );
    assert_eq!(policy.cooldown_ms, DEFAULT_REMEDIATION_COOLDOWN_MS);
    assert_eq!(policy.auto_remediate_branches, vec![String::from("main")]);
    assert!(!policy.escalate_on_deploy_degraded);
    assert_eq!(DEFAULT_MAX_REMEDIATION_ATTEMPTS, 3);
    assert_eq!(MAX_REMEDIATION_ATTEMPTS_CAP, 10);
    assert_eq!(DEFAULT_REMEDIATION_COOLDOWN_MS, 300_000);
    assert_eq!(MAX_LOG_TAIL_BYTES, 8192);
    assert_eq!(MAX_ERROR_SUMMARY_BYTES, 512);
    assert_eq!(MAX_EVAL_WARNINGS, 64);
    assert_eq!(MAX_REMEDIATION_PROMPT_BYTES, 2048);
}

#[test]
fn fingerprint_is_stable_across_commits_timestamps_and_whitespace() -> CoreResult<()> {
    let first = sample_report(FailureSource::NixBuild {
        attr_path: String::from("packages.x86_64-linux.kiln"),
        drv_path: Some(String::from("/nix/store/1111-kiln.drv")),
    });
    let mut second = first.clone();
    second.branch = String::from("release/v2");
    second.revision = String::from("fff999eee888");
    second.candidate_id = String::from("cand-999");
    second.reported_ms = 9_999_999;
    second.log_tail = String::from("2026-12-01T12:34:56Z completely different timestamped log");
    second.eval_warnings = Vec::new();
    second.error_summary =
        String::from("  builder   for  '/nix/store/demo.drv'\n\tfailed with   exit code 1  ");

    let fp1 = compute_failure_fingerprint(&first)?;
    let fp2 = compute_failure_fingerprint(&second)?;
    assert_eq!(fp1.len(), 64);
    assert_eq!(fp1, fp2);
    Ok(())
}

#[test]
fn different_sources_repositories_and_summaries_produce_distinct_fingerprints() -> CoreResult<()> {
    let nix_eval = sample_report(FailureSource::NixEval);
    let nix_build_no_drv = sample_report(FailureSource::NixBuild {
        attr_path: String::from("checks.x86_64-linux.unit"),
        drv_path: None,
    });
    let nix_build_with_drv = sample_report(FailureSource::NixBuild {
        attr_path: String::from("checks.x86_64-linux.unit"),
        drv_path: Some(String::from("/nix/store/abc-unit.drv")),
    });
    let deploy_guard = sample_report(FailureSource::DeployGuardDegraded {
        host: String::from("aspen3"),
        failed_check: String::from("kiln-api-health"),
    });
    let check_gate = sample_report(FailureSource::CheckGate {
        gate_name: String::from("cargo-test"),
    });
    let mut other_repo = nix_eval.clone();
    other_repo.repository = String::from("onixresearch/noble-lang");
    let mut other_summary = nix_eval.clone();
    other_summary.error_summary = String::from("infinite recursion encountered");

    let fps = [
        compute_failure_fingerprint(&nix_eval)?,
        compute_failure_fingerprint(&nix_build_no_drv)?,
        compute_failure_fingerprint(&nix_build_with_drv)?,
        compute_failure_fingerprint(&deploy_guard)?,
        compute_failure_fingerprint(&check_gate)?,
        compute_failure_fingerprint(&other_repo)?,
        compute_failure_fingerprint(&other_summary)?,
    ];
    for (i, left) in fps.iter().enumerate() {
        for (j, right) in fps.iter().enumerate() {
            if i != j {
                assert_ne!(left, right);
            }
        }
    }
    Ok(())
}

#[test]
fn enqueues_on_first_failure_with_expected_priority_labels() -> CoreResult<()> {
    let policy = RemediationPolicy::default();

    let build_report = sample_report(FailureSource::NixBuild {
        attr_path: String::from("packages.x86_64-linux.default"),
        drv_path: None,
    });
    let build_fp = compute_failure_fingerprint(&build_report)?;
    let build_decision = plan_remediation(&policy, &build_report, &[], 2_000_000)?;
    let RemediationDecision::EnqueueRepairWork(plan) = build_decision else {
        panic_free_fail("expected EnqueueRepairWork for NixBuild");
        return Ok(());
    };
    assert_eq!(plan.fingerprint, build_fp);
    assert_eq!(plan.attempt_number, 1);
    assert_eq!(plan.priority_label, "high");
    assert_eq!(plan.candidate_id, "cand-001");
    assert!(plan.prompt_summary.len() <= MAX_REMEDIATION_PROMPT_BYTES);

    let eval_decision = plan_remediation(&policy, &sample_report(FailureSource::NixEval), &[], 1)?;
    assert!(matches!(
        eval_decision,
        RemediationDecision::EnqueueRepairWork(ref p) if p.priority_label == "high"
    ));

    let gate_decision = plan_remediation(
        &policy,
        &sample_report(FailureSource::CheckGate {
            gate_name: String::from("clippy"),
        }),
        &[],
        1,
    )?;
    assert!(matches!(
        gate_decision,
        RemediationDecision::EnqueueRepairWork(ref p) if p.priority_label == "normal"
    ));

    let guard_decision = plan_remediation(
        &policy,
        &sample_report(FailureSource::DeployGuardDegraded {
            host: String::from("aspen1"),
            failed_check: String::from("smoke"),
        }),
        &[],
        1,
    )?;
    assert!(matches!(
        guard_decision,
        RemediationDecision::EnqueueRepairWork(ref p) if p.priority_label == "urgent"
    ));
    Ok(())
}

#[test]
fn prompt_summary_truncates_cleanly_at_utf8_char_boundary() -> CoreResult<()> {
    let policy = RemediationPolicy::default();
    let mut report = sample_report(FailureSource::NixEval);
    // Fill log_tail with 4-byte UTF-8 characters so byte limit falls inside a multi-byte char.
    report.log_tail = "\u{1F980}".repeat(1000);
    assert!(report.log_tail.len() <= MAX_LOG_TAIL_BYTES);

    let decision = plan_remediation(&policy, &report, &[], 10_000)?;
    let RemediationDecision::EnqueueRepairWork(plan) = decision else {
        panic_free_fail("expected EnqueueRepairWork");
        return Ok(());
    };
    assert!(plan.prompt_summary.len() <= MAX_REMEDIATION_PROMPT_BYTES);
    assert!(core::str::from_utf8(plan.prompt_summary.as_bytes()).is_ok());
    Ok(())
}

#[test]
fn skips_active_duplicate_and_ignores_unrelated_fingerprints() -> CoreResult<()> {
    let policy = RemediationPolicy::default();
    let report = sample_report(FailureSource::NixEval);
    let fp = compute_failure_fingerprint(&report)?;

    // Active attempt for a different fingerprint does not block this failure.
    let unrelated_history = [attempt(
        "0".repeat(64).as_str(),
        "cand-other",
        1,
        9_000,
        true,
    )];
    let admitted = plan_remediation(&policy, &report, &unrelated_history, 10_000)?;
    assert!(matches!(
        admitted,
        RemediationDecision::EnqueueRepairWork(ref p) if p.attempt_number == 1
    ));

    // Active attempt for matching fingerprint skips even if budget would otherwise be exhausted.
    let active_history = [
        attempt(&fp, "cand-prev-1", 1, 1_000, false),
        attempt(&fp, "cand-prev-2", 2, 2_000, false),
        attempt(&fp, "cand-active", 3, 3_000, true),
    ];
    let skipped = plan_remediation(&policy, &report, &active_history, 3_050)?;
    assert_eq!(
        skipped,
        RemediationDecision::SkipActiveDuplicate {
            fingerprint: fp,
            active_candidate_id: String::from("cand-active"),
        }
    );
    Ok(())
}

#[test]
fn defers_during_cooldown_and_allows_after_cooldown() -> CoreResult<()> {
    let policy = RemediationPolicy {
        cooldown_ms: 300_000,
        ..RemediationPolicy::default()
    };
    let report = sample_report(FailureSource::CheckGate {
        gate_name: String::from("nix-flake-check"),
    });
    let fp = compute_failure_fingerprint(&report)?;

    // Unsorted history: most recent started_ms is 500_000.
    let history = [
        attempt(&fp, "cand-2", 2, 500_000, false),
        attempt(&fp, "cand-1", 1, 100_000, false),
    ];

    // Within cooldown window: 500_000 + 300_000 = 800_000; at 650_000 -> retry_after 150_000.
    let deferred = plan_remediation(&policy, &report, &history, 650_000)?;
    assert_eq!(
        deferred,
        RemediationDecision::DeferCooldown {
            fingerprint: fp.clone(),
            retry_after_ms: 150_000,
        }
    );

    // Exact boundary (800_000) is no longer inside cooldown -> enqueue attempt 3.
    let allowed = plan_remediation(&policy, &report, &history, 800_000)?;
    let RemediationDecision::EnqueueRepairWork(plan) = allowed else {
        panic_free_fail("expected EnqueueRepairWork at cooldown boundary");
        return Ok(());
    };
    assert_eq!(plan.fingerprint, fp);
    assert_eq!(plan.attempt_number, 3);
    Ok(())
}

#[test]
fn escalates_after_attempt_budget_exhausted() -> CoreResult<()> {
    let policy = RemediationPolicy {
        max_attempts_per_fingerprint: 2,
        cooldown_ms: 300_000,
        ..RemediationPolicy::default()
    };
    let report = sample_report(FailureSource::NixEval);
    let fp = compute_failure_fingerprint(&report)?;

    let history = [
        attempt(&fp, "cand-1", 1, 100_000, false),
        attempt(&fp, "cand-2", 2, 500_000, false),
    ];
    // Even if within cooldown of cand-2, exhausted budget (priority 5) beats cooldown (priority 6).
    let decision = plan_remediation(&policy, &report, &history, 510_000)?;
    assert!(matches!(
        decision,
        RemediationDecision::EscalateOperator {
            fingerprint: ref d_fp,
            attempts_exhausted: 2,
            ..
        } if d_fp == &fp
    ));
    Ok(())
}

#[test]
fn escalates_immediately_on_deploy_guard_degraded_when_configured() -> CoreResult<()> {
    let policy = RemediationPolicy {
        escalate_on_deploy_degraded: true,
        ..RemediationPolicy::default()
    };
    let report = sample_report(FailureSource::DeployGuardDegraded {
        host: String::from("aspen3"),
        failed_check: String::from("systemd-failed-units"),
    });
    let fp = compute_failure_fingerprint(&report)?;

    // Priority 3 beats Priority 4 (active duplicate).
    let history = [attempt(&fp, "cand-active", 1, 1_000, true)];
    let decision = plan_remediation(&policy, &report, &history, 2_000)?;
    assert!(matches!(
        decision,
        RemediationDecision::EscalateOperator {
            fingerprint: ref d_fp,
            ref reason,
            attempts_exhausted: 1,
        } if d_fp == &fp && reason.contains("aspen3") && reason.contains("systemd-failed-units")
    ));
    Ok(())
}

#[test]
fn branch_wildcard_and_exact_filters_enforce_eligibility() -> CoreResult<()> {
    let prefix_policy = RemediationPolicy {
        auto_remediate_branches: vec![String::from("main"), String::from("release/*")],
        ..RemediationPolicy::default()
    };

    let mut release_report = sample_report(FailureSource::NixEval);
    release_report.branch = String::from("release/24.11");
    assert!(matches!(
        plan_remediation(&prefix_policy, &release_report, &[], 1_000)?,
        RemediationDecision::EnqueueRepairWork(_)
    ));

    let mut feature_report = sample_report(FailureSource::NixEval);
    feature_report.branch = String::from("feat/wip");
    assert_eq!(
        plan_remediation(&prefix_policy, &feature_report, &[], 1_000)?,
        RemediationDecision::BranchNotEligible {
            branch: String::from("feat/wip"),
        }
    );

    let wildcard_policy = RemediationPolicy {
        auto_remediate_branches: vec![String::from("*")],
        ..RemediationPolicy::default()
    };
    assert!(matches!(
        plan_remediation(&wildcard_policy, &feature_report, &[], 1_000)?,
        RemediationDecision::EnqueueRepairWork(_)
    ));

    let empty_branches_policy = RemediationPolicy {
        auto_remediate_branches: Vec::new(),
        ..RemediationPolicy::default()
    };
    assert_eq!(
        plan_remediation(&empty_branches_policy, &feature_report, &[], 1_000)?,
        RemediationDecision::BranchNotEligible {
            branch: String::from("feat/wip"),
        }
    );
    Ok(())
}

#[test]
fn disabled_policy_returns_disabled_before_branch_or_budget_checks() -> CoreResult<()> {
    let policy = RemediationPolicy {
        enabled: false,
        max_attempts_per_fingerprint: 0,
        cooldown_ms: 0,
        auto_remediate_branches: Vec::new(),
        escalate_on_deploy_degraded: true,
    };
    let mut report = sample_report(FailureSource::DeployGuardDegraded {
        host: String::from("aspen3"),
        failed_check: String::from("smoke"),
    });
    report.branch = String::from("feature/not-main");

    let decision = plan_remediation(&policy, &report, &[], 1_000)?;
    assert_eq!(decision, RemediationDecision::Disabled);
    Ok(())
}

#[test]
fn rejects_oversized_log_tail_eval_warnings_and_invalid_policy_budget() {
    let valid_policy = RemediationPolicy::default();

    let mut oversized_log = sample_report(FailureSource::NixEval);
    oversized_log.log_tail = "x".repeat(MAX_LOG_TAIL_BYTES + 1);
    let err_log = plan_remediation(&valid_policy, &oversized_log, &[], 1_000);
    assert!(matches!(err_log, Err(ref d) if d.field == "log_tail"));

    let mut oversized_warnings = sample_report(FailureSource::NixEval);
    oversized_warnings.eval_warnings = vec![String::from("warn"); MAX_EVAL_WARNINGS + 1];
    let err_warnings = plan_remediation(&valid_policy, &oversized_warnings, &[], 1_000);
    assert!(matches!(err_warnings, Err(ref d) if d.field == "eval_warnings"));

    let zero_budget = RemediationPolicy {
        max_attempts_per_fingerprint: 0,
        ..RemediationPolicy::default()
    };
    let err_zero = plan_remediation(
        &zero_budget,
        &sample_report(FailureSource::NixEval),
        &[],
        1_000,
    );
    assert!(matches!(err_zero, Err(ref d) if d.field == "max_attempts_per_fingerprint"));

    let over_cap_budget = RemediationPolicy {
        max_attempts_per_fingerprint: MAX_REMEDIATION_ATTEMPTS_CAP + 1,
        ..RemediationPolicy::default()
    };
    let err_cap = plan_remediation(
        &over_cap_budget,
        &sample_report(FailureSource::NixEval),
        &[],
        1_000,
    );
    assert!(matches!(err_cap, Err(ref d) if d.field == "max_attempts_per_fingerprint"));

    let mut empty_summary = sample_report(FailureSource::NixEval);
    empty_summary.error_summary = String::from("   \n\t ");
    let err_summary = compute_failure_fingerprint(&empty_summary);
    assert!(matches!(err_summary, Err(ref d) if d.field == "error_summary"));

    let mut oversized_summary = sample_report(FailureSource::NixEval);
    oversized_summary.error_summary = "e".repeat(MAX_ERROR_SUMMARY_BYTES + 1);
    let err_summary_len = compute_failure_fingerprint(&oversized_summary);
    assert!(matches!(err_summary_len, Err(ref d) if d.field == "error_summary"));

    let mut bad_source = sample_report(FailureSource::CheckGate {
        gate_name: String::new(),
    });
    assert!(matches!(
        compute_failure_fingerprint(&bad_source),
        Err(ref d) if d.field == "source.gate_name"
    ));
    bad_source.repository = String::from("bad repo");
    assert!(matches!(
        compute_failure_fingerprint(&bad_source),
        Err(ref d) if d.field == "repository"
    ));
}

#[test]
fn serde_round_trip_preserves_tagged_enums_and_plans() -> Result<(), serde_json::Error> {
    let policy = RemediationPolicy::default();
    let report = sample_report(FailureSource::NixBuild {
        attr_path: String::from("checks.x86_64-linux.all"),
        drv_path: Some(String::from("/nix/store/xyz-all.drv")),
    });
    let Ok(decision) = plan_remediation(&policy, &report, &[], 5_000) else {
        panic_free_fail("expected valid decision");
        return Ok(());
    };

    let json = serde_json::to_string(&decision)?;
    assert!(json.contains("\"outcome\":\"enqueue_repair_work\""));
    let decoded: RemediationDecision = serde_json::from_str(&json)?;
    assert_eq!(decoded, decision);

    let source_json = serde_json::to_string(&report.source)?;
    assert!(source_json.contains("\"kind\":\"nix_build\""));
    let decoded_source: FailureSource = serde_json::from_str(&source_json)?;
    assert_eq!(decoded_source, report.source);
    Ok(())
}

fn panic_free_fail(msg: &str) {
    assert_eq!(msg, "");
}
