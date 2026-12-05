#[test]
fn skips_active_duplicate_and_ignores_unrelated_fingerprints() -> crate::types::CoreResult<()> {
    let policy = super::super::RemediationPolicy::default();
    let report = super::sample_report(super::super::FailureSource::NixEval);
    let fp = super::super::compute_failure_fingerprint(&report)?;

    let unrelated_history = [super::attempt(
        "0".repeat(64).as_str(),
        "cand-other",
        1,
        9_000,
        true,
    )];
    let admitted = super::super::plan_remediation(&policy, &report, &unrelated_history, 10_000)?;
    assert!(matches!(
        admitted,
        super::super::RemediationDecision::EnqueueRepairWork(ref p) if p.attempt_number == 1
    ));

    let active_history = [
        super::attempt(&fp, "cand-prev-1", 1, 1_000, false),
        super::attempt(&fp, "cand-prev-2", 2, 2_000, false),
        super::attempt(&fp, "cand-active", 3, 3_000, true),
    ];
    let skipped = super::super::plan_remediation(&policy, &report, &active_history, 3_050)?;
    assert_eq!(
        skipped,
        super::super::RemediationDecision::SkipActiveDuplicate {
            fingerprint: fp,
            active_candidate_id: alloc::string::String::from("cand-active"),
        }
    );
    Ok(())
}

#[test]
fn defers_during_cooldown_and_allows_after_cooldown() -> crate::types::CoreResult<()> {
    let policy = super::super::RemediationPolicy {
        cooldown_ms: 300_000,
        ..super::super::RemediationPolicy::default()
    };
    let report = super::sample_report(super::super::FailureSource::CheckGate {
        gate_name: alloc::string::String::from("nix-flake-check"),
    });
    let fp = super::super::compute_failure_fingerprint(&report)?;

    let history = [
        super::attempt(&fp, "cand-2", 2, 500_000, false),
        super::attempt(&fp, "cand-1", 1, 100_000, false),
    ];
    let deferred = super::super::plan_remediation(&policy, &report, &history, 650_000)?;
    assert_eq!(
        deferred,
        super::super::RemediationDecision::DeferCooldown {
            fingerprint: fp.clone(),
            retry_after_ms: 150_000,
        }
    );

    let allowed = super::super::plan_remediation(&policy, &report, &history, 800_000)?;
    let super::super::RemediationDecision::EnqueueRepairWork(plan) = allowed else {
        super::panic_free_fail("expected EnqueueRepairWork at cooldown boundary");
        return Ok(());
    };
    assert_eq!(plan.fingerprint, fp);
    assert_eq!(plan.attempt_number, 3);
    Ok(())
}

#[test]
fn escalates_after_attempt_budget_exhausted_or_deploy_guard_degraded()
-> crate::types::CoreResult<()> {
    let budget_policy = super::super::RemediationPolicy {
        max_attempts_per_fingerprint: 2,
        cooldown_ms: 300_000,
        ..super::super::RemediationPolicy::default()
    };
    let report = super::sample_report(super::super::FailureSource::NixEval);
    let fp = super::super::compute_failure_fingerprint(&report)?;
    let history = [
        super::attempt(&fp, "cand-1", 1, 100_000, false),
        super::attempt(&fp, "cand-2", 2, 500_000, false),
    ];
    let decision = super::super::plan_remediation(&budget_policy, &report, &history, 510_000)?;
    assert!(matches!(
        decision,
        super::super::RemediationDecision::EscalateOperator {
            fingerprint: ref d_fp,
            attempts_exhausted: 2,
            ..
        } if d_fp == &fp
    ));

    let guard_policy = super::super::RemediationPolicy {
        escalate_on_deploy_degraded: true,
        ..super::super::RemediationPolicy::default()
    };
    let guard_report = super::sample_report(super::super::FailureSource::DeployGuardDegraded {
        host: alloc::string::String::from("aspen3"),
        failed_check: alloc::string::String::from("systemd-failed-units"),
    });
    let guard_fp = super::super::compute_failure_fingerprint(&guard_report)?;
    let guard_history = [super::attempt(&guard_fp, "cand-active", 1, 1_000, true)];
    let guard_decision =
        super::super::plan_remediation(&guard_policy, &guard_report, &guard_history, 2_000)?;
    assert!(matches!(
        guard_decision,
        super::super::RemediationDecision::EscalateOperator {
            fingerprint: ref d_fp,
            ref reason,
            attempts_exhausted: 1,
        } if d_fp == &guard_fp && reason.contains("aspen3") && reason.contains("systemd-failed-units")
    ));
    Ok(())
}

#[test]
fn branch_filters_and_disabled_policy_enforce_eligibility() -> crate::types::CoreResult<()> {
    let prefix_policy = super::super::RemediationPolicy {
        auto_remediate_branches: alloc::vec![
            alloc::string::String::from("main"),
            alloc::string::String::from("release/*"),
        ],
        ..super::super::RemediationPolicy::default()
    };

    let mut release_report = super::sample_report(super::super::FailureSource::NixEval);
    release_report.branch = alloc::string::String::from("release/24.11");
    assert!(matches!(
        super::super::plan_remediation(&prefix_policy, &release_report, &[], 1_000)?,
        super::super::RemediationDecision::EnqueueRepairWork(_)
    ));

    let mut feature_report = super::sample_report(super::super::FailureSource::NixEval);
    feature_report.branch = alloc::string::String::from("feat/wip");
    assert_eq!(
        super::super::plan_remediation(&prefix_policy, &feature_report, &[], 1_000)?,
        super::super::RemediationDecision::BranchNotEligible {
            branch: alloc::string::String::from("feat/wip"),
        }
    );

    let wildcard_policy = super::super::RemediationPolicy {
        auto_remediate_branches: alloc::vec![alloc::string::String::from("*")],
        ..super::super::RemediationPolicy::default()
    };
    assert!(matches!(
        super::super::plan_remediation(&wildcard_policy, &feature_report, &[], 1_000)?,
        super::super::RemediationDecision::EnqueueRepairWork(_)
    ));

    let disabled = super::super::RemediationPolicy {
        enabled: false,
        max_attempts_per_fingerprint: 0,
        cooldown_ms: 0,
        auto_remediate_branches: alloc::vec::Vec::new(),
        escalate_on_deploy_degraded: true,
    };
    assert_eq!(
        super::super::plan_remediation(&disabled, &feature_report, &[], 1_000)?,
        super::super::RemediationDecision::Disabled
    );
    Ok(())
}

#[test]
fn rejects_oversized_inputs_and_round_trips_serde() -> Result<(), serde_json::Error> {
    let valid_policy = super::super::RemediationPolicy::default();
    let mut oversized_log = super::sample_report(super::super::FailureSource::NixEval);
    oversized_log.log_tail = "x".repeat(super::super::MAX_LOG_TAIL_BYTES + 1);
    assert!(matches!(
        super::super::plan_remediation(&valid_policy, &oversized_log, &[], 1_000),
        Err(ref d) if d.field == "log_tail"
    ));

    let mut oversized_warnings = super::sample_report(super::super::FailureSource::NixEval);
    oversized_warnings.eval_warnings =
        alloc::vec![alloc::string::String::from("warn"); super::super::MAX_EVAL_WARNINGS + 1];
    assert!(matches!(
        super::super::plan_remediation(&valid_policy, &oversized_warnings, &[], 1_000),
        Err(ref d) if d.field == "eval_warnings"
    ));

    let zero_budget = super::super::RemediationPolicy {
        max_attempts_per_fingerprint: 0,
        ..super::super::RemediationPolicy::default()
    };
    assert!(matches!(
        super::super::plan_remediation(
            &zero_budget,
            &super::sample_report(super::super::FailureSource::NixEval),
            &[],
            1_000,
        ),
        Err(ref d) if d.field == "max_attempts_per_fingerprint"
    ));

    let mut empty_summary = super::sample_report(super::super::FailureSource::NixEval);
    empty_summary.error_summary = alloc::string::String::from("   \n\t ");
    assert!(matches!(
        super::super::compute_failure_fingerprint(&empty_summary),
        Err(ref d) if d.field == "error_summary"
    ));

    let report = super::sample_report(super::super::FailureSource::NixBuild {
        attr_path: alloc::string::String::from("checks.x86_64-linux.all"),
        drv_path: Some(alloc::string::String::from("/nix/store/xyz-all.drv")),
    });
    let Ok(decision) = super::super::plan_remediation(&valid_policy, &report, &[], 5_000) else {
        super::panic_free_fail("expected valid decision");
        return Ok(());
    };
    let json = serde_json::to_string(&decision)?;
    assert!(json.contains("\"outcome\":\"enqueue_repair_work\""));
    let decoded: super::super::RemediationDecision = serde_json::from_str(&json)?;
    assert_eq!(decoded, decision);
    Ok(())
}

#[test]
fn remediation_cooldown_is_not_bypassed_at_u64_max() -> crate::types::CoreResult<()> {
    let policy = super::super::RemediationPolicy {
        cooldown_ms: 60_000,
        ..super::super::RemediationPolicy::default()
    };
    let report = super::sample_report(super::super::FailureSource::NixEval);
    let fp = super::super::compute_failure_fingerprint(&report)?;
    let history = alloc::vec![super::super::RemediationAttemptRecord {
        fingerprint: fp,
        candidate_id: alloc::string::String::from("cand-prev"),
        attempt_number: 1,
        started_ms: u64::MAX,
        active: false,
    }];
    let decision = super::super::plan_remediation(&policy, &report, &history, u64::MAX)?;
    assert!(matches!(
        decision,
        super::super::RemediationDecision::DeferCooldown {
            retry_after_ms: 60_000,
            ..
        }
    ));
    Ok(())
}
