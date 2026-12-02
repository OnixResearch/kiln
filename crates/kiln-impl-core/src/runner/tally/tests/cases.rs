#[test]
// r[verify kiln.implementation.outcome_metrics.scenario.report]
fn six_issue_outcomes_have_exact_denominators_and_effort() {
    let report = super::observe(super::six_outcomes());
    let summary = report.totals;
    assert_eq!(
        (summary.attempts, summary.finished, summary.open),
        (6, 6, 0)
    );
    assert_eq!((summary.verified_passes, summary.nonpasses), (1, 5));
    assert_eq!(summary.rejected_completed_of_nonpasses, super::ratio(1, 5));
    assert_eq!(summary.rejected_completed_of_completed, super::ratio(1, 2));
    assert_eq!(
        summary.failures,
        super::super::AttemptFailureSplit {
            deadline: 1,
            completed_rejected: 1,
            worker_failed: 1,
            aborted_cancelled: 1,
            other_unknown: 1,
        }
    );
    assert_eq!(
        summary.worker_terminals,
        super::super::AttemptWorkerTerminalCounts {
            completed: 2,
            failed: 1,
            aborted: 1,
            deadline: 1,
            unknown: 1,
        }
    );
    assert_eq!(
        summary.verification_outcomes,
        super::super::AttemptVerificationCounts {
            verified: 1,
            rejected: 1,
            unknown: 1,
            incomplete: 1,
            absent: 2,
        }
    );
    assert_eq!(summary.turns.all.complete_total, 28);
    assert_eq!(summary.turns.all.complete_samples, 5);
    assert_eq!(summary.turns.all.absent_samples, 1);
    assert_eq!(summary.turns.nonpass.complete_samples, 4);
    assert_eq!(summary.turns.nonpass.absent_samples, 1);
    assert_eq!(summary.turns.verified_pass.complete_samples, 1);
    assert!(!summary.turns.full_window_complete);
    assert_eq!(summary.turns.per_verified_pass, None);
    assert_eq!(summary.turns.failed_share, None);
    assert_eq!(summary.turns.verified_pass_mean, super::ratio(2, 1));
    assert_eq!(
        summary.turns.complete_cohort_per_verified_pass,
        super::ratio(28, 1)
    );
    assert_eq!(
        summary.turns.complete_cohort_failed_share,
        super::ratio(26, 28)
    );
    assert_eq!(summary.elapsed_ms.all.complete_samples, 6);
    assert_eq!(summary.elapsed_ms.per_verified_pass, super::ratio(210, 1));
    assert_eq!(summary.elapsed_ms.verified_pass_mean, super::ratio(10, 1));
    assert_eq!(summary.elapsed_ms.failed_share, super::ratio(200, 210));
    assert!(summary.elapsed_ms.full_window_complete);
    assert_eq!(report.groups.len(), 2);
}

#[test]
fn complete_cohort_and_full_window_have_distinct_mean_and_total_effort() {
    let mut rows = super::six_outcomes();
    super::set_field(
        rows.get_mut(5).unwrap_or_else(|| unreachable!()),
        "/worker_observation",
        super::row(7, 10, Some(60), "failed", Some("failed"), Some(13), None)
            .get("worker_observation")
            .unwrap_or_else(|| unreachable!())
            .clone(),
    );
    let summary = super::observe(rows).totals;
    assert!(summary.turns.full_window_complete);
    assert_eq!(summary.turns.per_verified_pass, super::ratio(41, 1));
    assert_eq!(summary.turns.verified_pass_mean, super::ratio(2, 1));
    assert_eq!(summary.turns.failed_share, super::ratio(39, 41));
    assert_eq!(
        summary.turns.per_verified_pass,
        summary.turns.complete_cohort_per_verified_pass
    );
}

#[test]
fn claim_window_is_half_open_and_not_a_completion_cutoff() {
    let rows = alloc::vec![
        super::row(1, 9, Some(1), "failed", Some("failed"), Some(1), None),
        super::row(2, 10, Some(1000), "failed", Some("failed"), Some(2), None),
        super::row(
            3,
            19,
            None,
            "executing",
            Some("completed"),
            Some(100),
            Some("rejected"),
        ),
        super::row(4, 20, Some(1), "failed", Some("failed"), Some(4), None),
        super::row(
            5,
            15,
            None,
            "verified",
            Some("completed"),
            Some(100),
            Some("verified"),
        ),
    ];
    let report = super::super::AttemptReport::observe(&super::ledger(rows), 10, 20)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(report.totals.attempts, 3);
    assert_eq!(report.totals.finished, 1);
    assert_eq!(report.totals.open, 1);
    assert_eq!(report.totals.terminal_without_end, 1);
    assert_eq!(report.totals.turns.all.complete_total, 2);
    assert_eq!(report.totals.elapsed_ms.all.complete_total, 1000);
    assert_eq!(report.totals.completed_rejected, 0);
    assert_eq!(report.totals.worker_terminals.completed, 0);
}

#[test]
fn empty_and_zero_denominators_never_fabricate_ratios() {
    let report = super::observe(alloc::vec::Vec::new());
    assert!(report.groups.is_empty());
    assert_eq!(report.totals.rejected_completed_of_nonpasses, None);
    assert_eq!(report.totals.rejected_completed_of_completed, None);
    assert_eq!(report.totals.turns.per_verified_pass, None);
    assert_eq!(report.totals.turns.failed_share, None);
    assert_eq!(report.totals.turns.verified_pass_mean, None);
    let report = super::observe(alloc::vec![super::row(
        1,
        0,
        Some(0),
        "failed",
        Some("failed"),
        Some(0),
        None,
    )]);
    assert_eq!(report.totals.turns.per_verified_pass, None);
    assert_eq!(report.totals.turns.failed_share, None);
    assert_eq!(report.totals.turns.complete_cohort_per_verified_pass, None);
    assert_eq!(report.totals.elapsed_ms.failed_share, None);
    assert_eq!(
        report.totals.rejected_completed_of_nonpasses,
        super::ratio(0, 1)
    );
    let mut pass = super::row(2, 0, Some(0), "verified", Some("completed"), Some(0), None);
    super::receipt(&mut pass);
    let report = super::observe(alloc::vec![pass]);
    assert_eq!(report.totals.turns.per_verified_pass, super::ratio(0, 1));
    assert_eq!(report.totals.turns.verified_pass_mean, super::ratio(0, 1));
    assert_eq!(report.totals.turns.failed_share, None);
}

#[test]
fn malformed_window_and_time_are_refused() {
    assert!(super::super::AttemptReport::observe(&crate::AttemptLedger::default(), 5, 5).is_err());
    assert!(super::super::AttemptReport::observe(&crate::AttemptLedger::default(), 6, 5).is_err());
    let mut bad = super::row(1, 5, Some(1), "failed", Some("failed"), Some(1), None);
    super::set_field(&mut bad, "/ended_at_ms", serde_json::json!(4));
    let error = super::super::AttemptReport::observe(&super::ledger(alloc::vec![bad]), 0, 10)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(error.code, "implementation_report_time");
}
