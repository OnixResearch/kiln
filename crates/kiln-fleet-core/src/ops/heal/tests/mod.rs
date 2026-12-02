mod rules;

pub(super) fn sample_report(source: super::FailureSource) -> super::RemediationFailureReport {
    super::RemediationFailureReport {
        repository: alloc::string::String::from("onixresearch/kiln"),
        branch: alloc::string::String::from("main"),
        revision: alloc::string::String::from("abc123def456"),
        candidate_id: alloc::string::String::from("cand-001"),
        source,
        error_summary: alloc::string::String::from(
            "builder for '/nix/store/demo.drv' failed with exit code 1",
        ),
        log_tail: alloc::string::String::from("2026-11-30T06:00:00Z error: missing dependency"),
        eval_warnings: alloc::vec![alloc::string::String::from(
            "evaluation warning: deprecated option"
        )],
        reported_ms: 1_000_000,
    }
}

pub(super) fn attempt(
    fingerprint: &str,
    candidate_id: &str,
    attempt_number: u32,
    started_ms: u64,
    active: bool,
) -> super::RemediationAttemptRecord {
    super::RemediationAttemptRecord {
        fingerprint: alloc::string::String::from(fingerprint),
        candidate_id: alloc::string::String::from(candidate_id),
        attempt_number,
        started_ms,
        active,
    }
}

pub(super) fn panic_free_fail(msg: &str) {
    assert_eq!(msg, "");
}

#[test]
fn defaults_match_named_constants() {
    let policy = super::RemediationPolicy::default();
    assert!(policy.enabled);
    assert_eq!(
        policy.max_attempts_per_fingerprint,
        super::DEFAULT_MAX_REMEDIATION_ATTEMPTS
    );
    assert_eq!(policy.cooldown_ms, super::DEFAULT_REMEDIATION_COOLDOWN_MS);
    assert_eq!(
        policy.auto_remediate_branches,
        alloc::vec![alloc::string::String::from("main")]
    );
    assert!(!policy.escalate_on_deploy_degraded);
    assert_eq!(super::DEFAULT_MAX_REMEDIATION_ATTEMPTS, 3);
    assert_eq!(super::MAX_REMEDIATION_ATTEMPTS_CAP, 10);
    assert_eq!(super::DEFAULT_REMEDIATION_COOLDOWN_MS, 300_000);
    assert_eq!(super::MAX_LOG_TAIL_BYTES, 8192);
    assert_eq!(super::MAX_ERROR_SUMMARY_BYTES, 512);
    assert_eq!(super::MAX_EVAL_WARNINGS, 64);
    assert_eq!(super::MAX_REMEDIATION_PROMPT_BYTES, 2048);
}

#[test]
fn fingerprint_is_stable_across_commits_timestamps_and_whitespace() -> crate::types::CoreResult<()>
{
    let first = sample_report(super::FailureSource::NixBuild {
        attr_path: alloc::string::String::from("packages.x86_64-linux.kiln"),
        drv_path: Some(alloc::string::String::from("/nix/store/1111-kiln.drv")),
    });
    let mut second = first.clone();
    second.branch = alloc::string::String::from("release/v2");
    second.revision = alloc::string::String::from("fff999eee888");
    second.candidate_id = alloc::string::String::from("cand-999");
    second.reported_ms = 9_999_999;
    second.log_tail =
        alloc::string::String::from("2026-12-01T12:34:56Z completely different timestamped log");
    second.eval_warnings = alloc::vec::Vec::new();
    second.error_summary = alloc::string::String::from(
        "  builder   for  '/nix/store/demo.drv'\n\tfailed with   exit code 1  ",
    );

    let fp1 = super::compute_failure_fingerprint(&first)?;
    let fp2 = super::compute_failure_fingerprint(&second)?;
    assert_eq!(fp1.len(), 64);
    assert_eq!(fp1, fp2);
    Ok(())
}

#[test]
fn different_sources_repositories_and_summaries_produce_distinct_fingerprints()
-> crate::types::CoreResult<()> {
    let nix_eval = sample_report(super::FailureSource::NixEval);
    let nix_build_no_drv = sample_report(super::FailureSource::NixBuild {
        attr_path: alloc::string::String::from("checks.x86_64-linux.unit"),
        drv_path: None,
    });
    let nix_build_with_drv = sample_report(super::FailureSource::NixBuild {
        attr_path: alloc::string::String::from("checks.x86_64-linux.unit"),
        drv_path: Some(alloc::string::String::from("/nix/store/abc-unit.drv")),
    });
    let deploy_guard = sample_report(super::FailureSource::DeployGuardDegraded {
        host: alloc::string::String::from("aspen3"),
        failed_check: alloc::string::String::from("kiln-api-health"),
    });
    let check_gate = sample_report(super::FailureSource::CheckGate {
        gate_name: alloc::string::String::from("cargo-test"),
    });
    let mut other_repo = nix_eval.clone();
    other_repo.repository = alloc::string::String::from("onixresearch/noble-lang");
    let mut other_summary = nix_eval.clone();
    other_summary.error_summary = alloc::string::String::from("infinite recursion encountered");

    let fps = [
        super::compute_failure_fingerprint(&nix_eval)?,
        super::compute_failure_fingerprint(&nix_build_no_drv)?,
        super::compute_failure_fingerprint(&nix_build_with_drv)?,
        super::compute_failure_fingerprint(&deploy_guard)?,
        super::compute_failure_fingerprint(&check_gate)?,
        super::compute_failure_fingerprint(&other_repo)?,
        super::compute_failure_fingerprint(&other_summary)?,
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
fn enqueues_on_first_failure_with_expected_priority_labels() -> crate::types::CoreResult<()> {
    let policy = super::RemediationPolicy::default();
    let build_report = sample_report(super::FailureSource::NixBuild {
        attr_path: alloc::string::String::from("packages.x86_64-linux.default"),
        drv_path: None,
    });
    let build_fp = super::compute_failure_fingerprint(&build_report)?;
    let build_decision = super::plan_remediation(&policy, &build_report, &[], 2_000_000)?;
    let super::RemediationDecision::EnqueueRepairWork(plan) = build_decision else {
        panic_free_fail("expected EnqueueRepairWork for NixBuild");
        return Ok(());
    };
    assert_eq!(plan.fingerprint, build_fp);
    assert_eq!(plan.attempt_number, 1);
    assert_eq!(plan.priority_label, "high");
    assert_eq!(plan.candidate_id, "cand-001");
    assert!(plan.prompt_summary.len() <= super::MAX_REMEDIATION_PROMPT_BYTES);

    let eval_decision = super::plan_remediation(
        &policy,
        &sample_report(super::FailureSource::NixEval),
        &[],
        1,
    )?;
    assert!(matches!(
        eval_decision,
        super::RemediationDecision::EnqueueRepairWork(ref p) if p.priority_label == "high"
    ));

    let gate_decision = super::plan_remediation(
        &policy,
        &sample_report(super::FailureSource::CheckGate {
            gate_name: alloc::string::String::from("clippy"),
        }),
        &[],
        1,
    )?;
    assert!(matches!(
        gate_decision,
        super::RemediationDecision::EnqueueRepairWork(ref p) if p.priority_label == "normal"
    ));

    let guard_decision = super::plan_remediation(
        &policy,
        &sample_report(super::FailureSource::DeployGuardDegraded {
            host: alloc::string::String::from("aspen1"),
            failed_check: alloc::string::String::from("smoke"),
        }),
        &[],
        1,
    )?;
    assert!(matches!(
        guard_decision,
        super::RemediationDecision::EnqueueRepairWork(ref p) if p.priority_label == "urgent"
    ));
    Ok(())
}

#[test]
fn prompt_summary_truncates_cleanly_at_utf8_char_boundary() -> crate::types::CoreResult<()> {
    let policy = super::RemediationPolicy::default();
    let mut report = sample_report(super::FailureSource::NixEval);
    report.log_tail = "\u{1F980}".repeat(1000);
    assert!(report.log_tail.len() <= super::MAX_LOG_TAIL_BYTES);

    let decision = super::plan_remediation(&policy, &report, &[], 10_000)?;
    let super::RemediationDecision::EnqueueRepairWork(plan) = decision else {
        panic_free_fail("expected EnqueueRepairWork");
        return Ok(());
    };
    assert!(plan.prompt_summary.len() <= super::MAX_REMEDIATION_PROMPT_BYTES);
    assert!(core::str::from_utf8(plan.prompt_summary.as_bytes()).is_ok());
    Ok(())
}
