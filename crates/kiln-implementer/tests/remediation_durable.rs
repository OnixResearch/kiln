//! Integration tests for durable closed-loop CI remediation persistence and
//! idempotent repair work-item enqueueing in `kiln-implementer`.

use std::collections::BTreeSet;
use std::path::Path;

use kiln_core::fleet::remediation::{
    FailureSource, MAX_REMEDIATION_PROMPT_BYTES, RemediationAttemptRecord, RemediationDecision,
    RemediationFailureReport, RemediationPolicy, compute_failure_fingerprint,
};
use kiln_core::implementation::Enrollment;
use kiln_implementer::{Implementer, RemediationApplyOutcome};

#[derive(Clone, Copy)]
enum JournalKind {
    Rollback,
    Wal,
}

fn test_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::new(),
        actors: BTreeSet::new(),
    }
}

fn open_ledger(path: &Path, kind: JournalKind) -> Result<Implementer, String> {
    match kind {
        JournalKind::Rollback => Implementer::open(path, test_enrollment()),
        JournalKind::Wal => Implementer::open_wal(path, test_enrollment()),
    }
}

fn open_read_view(path: &Path, kind: JournalKind) -> Result<Implementer, String> {
    match kind {
        JournalKind::Rollback => Implementer::open_read_only(path, test_enrollment()),
        JournalKind::Wal => Implementer::open_read_only_snapshot(path, test_enrollment()),
    }
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn sample_policy(max_attempts: u32, cooldown_ms: u64) -> RemediationPolicy {
    RemediationPolicy {
        enabled: true,
        max_attempts_per_fingerprint: max_attempts,
        cooldown_ms,
        auto_remediate_branches: vec!["main".to_owned(), "release/*".to_owned()],
        escalate_on_deploy_degraded: false,
    }
}

fn sample_report(candidate_id: &str, revision: &str, reported_ms: u64) -> RemediationFailureReport {
    RemediationFailureReport {
        repository: "OnixResearch/kiln".to_owned(),
        branch: "main".to_owned(),
        revision: revision.to_owned(),
        candidate_id: candidate_id.to_owned(),
        source: FailureSource::NixBuild {
            attr_path: "packages.x86_64-linux.kiln-fleet".to_owned(),
            drv_path: Some("/nix/store/aaa-kiln-fleet.drv".to_owned()),
        },
        error_summary: "error[E0308]: mismatched types in fleet handler".to_owned(),
        log_tail: "cargo build failed with exit code 101".to_owned(),
        eval_warnings: vec!["unused import in test fixture".to_owned()],
        reported_ms,
    }
}

fn assert_hex_64(value: &str) -> Result<(), String> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("expected 64-char hex BLAKE3 digest, got `{value}`"));
    }
    Ok(())
}

fn run_closed_loop_lifecycle(kind: JournalKind) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("remediation.sqlite");
    let policy = sample_policy(2, 60_000);
    let report_1 = sample_report("cand-1", "rev-001", 100_000);
    let expected_fp = compute_failure_fingerprint(&report_1)
        .map_err(|diag| format!("{}: {}", diag.code, diag.message))?;

    // 1. First failure -> EnqueueRepairWork (enqueued: true) and verify durability across reopen.
    let first_outcome = {
        let mut implementer = open_ledger(&db_path, kind)?;
        let outcome = implementer.enqueue_remediation_work(&policy, &report_1, 100_000)?;
        assert!(outcome.enqueued);
        assert_eq!(outcome.fingerprint, expected_fp);
        assert_eq!(
            outcome.attempt_key.as_deref(),
            Some(format!("{expected_fp}:1").as_str())
        );
        let work_id = outcome
            .work_identity
            .as_deref()
            .ok_or_else(|| "expected work_identity on enqueued repair".to_owned())?;
        assert_hex_64(work_id)?;
        match &outcome.decision {
            RemediationDecision::EnqueueRepairWork(plan) => {
                assert_eq!(plan.fingerprint, expected_fp);
                assert_eq!(plan.attempt_number, 1);
                assert_eq!(plan.candidate_id, "cand-1");
            }
            other => {
                return Err(format!("expected EnqueueRepairWork, got {other:?}"));
            }
        }
        // Verify JSON roundtrip of RemediationApplyOutcome.
        let encoded = serde_json::to_string(&outcome).map_err(text)?;
        let decoded: RemediationApplyOutcome = serde_json::from_str(&encoded).map_err(text)?;
        assert_eq!(decoded, outcome);
        outcome
    };

    // Reopen fresh handle and verify row persisted durably.
    let mut implementer = open_ledger(&db_path, kind)?;
    let persisted = implementer.list_remediation_attempts(Some(&expected_fp))?;
    assert_eq!(
        persisted,
        vec![RemediationAttemptRecord {
            fingerprint: expected_fp.clone(),
            candidate_id: "cand-1".to_owned(),
            attempt_number: 1,
            started_ms: 100_000,
            active: true,
        }]
    );

    // 2. Immediate duplicate call -> SkipActiveDuplicate (enqueued: false, zero duplicate rows).
    let report_dup = sample_report("cand-1b", "rev-002", 105_000);
    let dup_outcome = implementer.enqueue_remediation_work(&policy, &report_dup, 105_000)?;
    assert!(!dup_outcome.enqueued);
    assert_eq!(dup_outcome.fingerprint, expected_fp);
    assert_eq!(dup_outcome.attempt_key, None);
    assert_eq!(dup_outcome.work_identity, None);
    assert_eq!(
        dup_outcome.decision,
        RemediationDecision::SkipActiveDuplicate {
            fingerprint: expected_fp.clone(),
            active_candidate_id: "cand-1".to_owned(),
        }
    );
    assert_eq!(
        implementer
            .list_remediation_attempts(Some(&expected_fp))?
            .len(),
        1
    );

    // 3. Mark attempt #1 inactive -> call within cooldown -> DeferCooldown (enqueued: false).
    implementer.set_clock_ms(120_000);
    implementer.record_remediation_attempt(
        &RemediationAttemptRecord {
            fingerprint: expected_fp.clone(),
            candidate_id: "cand-1".to_owned(),
            attempt_number: 1,
            started_ms: 100_000,
            active: false,
        },
        &report_1.repository,
        &report_1.branch,
        &report_1.revision,
        None,
        "attempt 1 finished without resolving failure",
    )?;
    assert_eq!(
        implementer
            .list_remediation_attempts(Some(&expected_fp))?
            .len(),
        1
    );

    let cooldown_outcome = implementer.enqueue_remediation_work(&policy, &report_dup, 130_000)?;
    assert!(!cooldown_outcome.enqueued);
    assert_eq!(cooldown_outcome.attempt_key, None);
    assert_eq!(cooldown_outcome.work_identity, None);
    assert_eq!(
        cooldown_outcome.decision,
        RemediationDecision::DeferCooldown {
            fingerprint: expected_fp.clone(),
            retry_after_ms: 30_000,
        }
    );
    assert_eq!(
        implementer
            .list_remediation_attempts(Some(&expected_fp))?
            .len(),
        1
    );

    // 4. Advance past cooldown -> attempt #2 enqueued (attempt_number == 2).
    let report_2 = sample_report("cand-2", "rev-003", 160_000);
    let second_outcome = implementer.enqueue_remediation_work(&policy, &report_2, 160_000)?;
    assert!(second_outcome.enqueued);
    assert_eq!(
        second_outcome.attempt_key.as_deref(),
        Some(format!("{expected_fp}:2").as_str())
    );
    let second_work_id = second_outcome
        .work_identity
        .as_deref()
        .ok_or_else(|| "expected work_identity for attempt #2".to_owned())?;
    assert_hex_64(second_work_id)?;
    assert_ne!(second_outcome.work_identity, first_outcome.work_identity);
    match &second_outcome.decision {
        RemediationDecision::EnqueueRepairWork(plan) => {
            assert_eq!(plan.attempt_number, 2);
            assert_eq!(plan.candidate_id, "cand-2");
        }
        other => {
            return Err(format!(
                "expected EnqueueRepairWork for attempt #2, got {other:?}"
            ));
        }
    }

    // Mark attempt #2 inactive and advance past cooldown.
    implementer.set_clock_ms(190_000);
    implementer.record_remediation_attempt(
        &RemediationAttemptRecord {
            fingerprint: expected_fp.clone(),
            candidate_id: "cand-2".to_owned(),
            attempt_number: 2,
            started_ms: 160_000,
            active: false,
        },
        &report_2.repository,
        &report_2.branch,
        &report_2.revision,
        second_outcome.work_identity.as_deref(),
        "attempt 2 finished without resolving failure",
    )?;

    // 5. Exhaust max_attempts_per_fingerprint (2) -> EscalateOperator (enqueued: false).
    let report_3 = sample_report("cand-3", "rev-004", 250_000);
    let escalated = implementer.enqueue_remediation_work(&policy, &report_3, 250_000)?;
    assert!(!escalated.enqueued);
    assert_eq!(escalated.attempt_key, None);
    assert_eq!(escalated.work_identity, None);
    match &escalated.decision {
        RemediationDecision::EscalateOperator {
            fingerprint,
            attempts_exhausted,
            ..
        } => {
            assert_eq!(fingerprint, &expected_fp);
            assert_eq!(*attempts_exhausted, 2);
        }
        other => {
            return Err(format!("expected EscalateOperator, got {other:?}"));
        }
    }

    // Final history has exactly 2 rows ordered by started_ms ASC, attempt_number ASC.
    let history = implementer.list_remediation_attempts(Some(&expected_fp))?;
    assert_eq!(history.len(), 2);
    assert_eq!(history.first().map(|r| r.attempt_number), Some(1));
    assert_eq!(history.get(1).map(|r| r.attempt_number), Some(2));
    drop(implementer);

    // 6. Read-only / snapshot handle sees persisted history and refuses mutations.
    let mut read_only = open_read_view(&db_path, kind)?;
    assert_eq!(
        read_only.list_remediation_attempts(Some(&expected_fp))?,
        history
    );
    assert!(
        read_only
            .enqueue_remediation_work(&policy, &report_3, 260_000)
            .is_err()
    );
    assert!(
        read_only
            .record_remediation_attempt(
                &RemediationAttemptRecord {
                    fingerprint: expected_fp,
                    candidate_id: "cand-ro".to_owned(),
                    attempt_number: 3,
                    started_ms: 260_000,
                    active: true,
                },
                "OnixResearch/kiln",
                "main",
                "rev-ro",
                None,
                "must fail on read-only handle",
            )
            .is_err()
    );

    Ok(())
}

#[test]
fn remediation_closed_loop_lifecycle_rollback_journal() -> Result<(), String> {
    run_closed_loop_lifecycle(JournalKind::Rollback)
}

#[test]
fn remediation_closed_loop_lifecycle_wal_journal() -> Result<(), String> {
    run_closed_loop_lifecycle(JournalKind::Wal)
}

#[test]
fn remediation_work_identity_is_deterministic_across_stores() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let policy = sample_policy(3, 10_000);
    let report = sample_report("cand-det", "rev-det", 50_000);

    let mut rollback = open_ledger(&dir.path().join("a.sqlite"), JournalKind::Rollback)?;
    let mut wal = open_ledger(&dir.path().join("b.sqlite"), JournalKind::Wal)?;

    let out_a = rollback.enqueue_remediation_work(&policy, &report, 50_000)?;
    let out_b = wal.enqueue_remediation_work(&policy, &report, 50_000)?;
    assert_eq!(out_a, out_b);
    assert!(out_a.enqueued);
    let work_id = out_a
        .work_identity
        .as_deref()
        .ok_or_else(|| "expected deterministic work_identity".to_owned())?;
    assert_hex_64(work_id)?;
    Ok(())
}

#[test]
fn remediation_non_enqueue_decisions_persist_nothing() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let mut implementer = open_ledger(&dir.path().join("noop.sqlite"), JournalKind::Wal)?;

    // Disabled policy.
    let mut disabled = sample_policy(3, 60_000);
    disabled.enabled = false;
    let report = sample_report("cand-1", "rev-1", 10_000);
    let out_disabled = implementer.enqueue_remediation_work(&disabled, &report, 10_000)?;
    assert!(!out_disabled.enqueued);
    assert_eq!(out_disabled.decision, RemediationDecision::Disabled);
    assert_eq!(out_disabled.attempt_key, None);
    assert_eq!(out_disabled.work_identity, None);

    // Branch not eligible.
    let mut wrong_branch = sample_report("cand-2", "rev-2", 20_000);
    wrong_branch.branch = "feature/unmatched".to_owned();
    let policy = sample_policy(3, 60_000);
    let out_branch = implementer.enqueue_remediation_work(&policy, &wrong_branch, 20_000)?;
    assert!(!out_branch.enqueued);
    assert_eq!(
        out_branch.decision,
        RemediationDecision::BranchNotEligible {
            branch: "feature/unmatched".to_owned(),
        }
    );

    // Deploy guard immediate escalation.
    let mut escalate_policy = sample_policy(3, 60_000);
    escalate_policy.escalate_on_deploy_degraded = true;
    let mut deploy_report = sample_report("cand-3", "rev-3", 30_000);
    deploy_report.source = FailureSource::DeployGuardDegraded {
        host: "aspen3".to_owned(),
        failed_check: "systemd-kiln-fleet".to_owned(),
    };
    let out_escalate =
        implementer.enqueue_remediation_work(&escalate_policy, &deploy_report, 30_000)?;
    assert!(!out_escalate.enqueued);
    assert!(matches!(
        out_escalate.decision,
        RemediationDecision::EscalateOperator {
            attempts_exhausted: 0,
            ..
        }
    ));

    assert!(implementer.list_remediation_attempts(None)?.is_empty());
    Ok(())
}

#[test]
fn remediation_list_filters_and_orders_deterministically() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let mut implementer = open_ledger(&dir.path().join("ordering.sqlite"), JournalKind::Rollback)?;

    let r_late = RemediationAttemptRecord {
        fingerprint: "fp-alpha".to_owned(),
        candidate_id: "cand-2".to_owned(),
        attempt_number: 2,
        started_ms: 2_000,
        active: false,
    };
    let r_early = RemediationAttemptRecord {
        fingerprint: "fp-alpha".to_owned(),
        candidate_id: "cand-1".to_owned(),
        attempt_number: 1,
        started_ms: 1_000,
        active: false,
    };
    let r_other = RemediationAttemptRecord {
        fingerprint: "fp-beta".to_owned(),
        candidate_id: "cand-b1".to_owned(),
        attempt_number: 1,
        started_ms: 1_000,
        active: true,
    };

    implementer.record_remediation_attempt(
        &r_late,
        "OnixResearch/kiln",
        "main",
        "rev-2",
        None,
        "second alpha attempt",
    )?;
    implementer.record_remediation_attempt(
        &r_other,
        "OnixResearch/kiln",
        "main",
        "rev-b1",
        None,
        "first beta attempt",
    )?;
    implementer.record_remediation_attempt(
        &r_early,
        "OnixResearch/kiln",
        "main",
        "rev-1",
        None,
        "first alpha attempt",
    )?;

    let alpha_only = implementer.list_remediation_attempts(Some("fp-alpha"))?;
    assert_eq!(alpha_only, vec![r_early.clone(), r_late.clone()]);

    let beta_only = implementer.list_remediation_attempts(Some("fp-beta"))?;
    assert_eq!(beta_only, vec![r_other.clone()]);

    let missing = implementer.list_remediation_attempts(Some("fp-does-not-exist"))?;
    assert!(missing.is_empty());

    let all = implementer.list_remediation_attempts(None)?;
    assert_eq!(all.len(), 3);
    assert_eq!(all.first().map(|r| r.started_ms), Some(1_000));
    assert_eq!(all.get(1).map(|r| r.started_ms), Some(1_000));
    assert_eq!(all.get(2), Some(&r_late));
    Ok(())
}

#[test]
fn remediation_rejects_invalid_fields_and_malformed_inputs() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let mut implementer = open_ledger(&dir.path().join("invalid.sqlite"), JournalKind::Rollback)?;

    let valid = RemediationAttemptRecord {
        fingerprint: "fp-valid".to_owned(),
        candidate_id: "cand-1".to_owned(),
        attempt_number: 1,
        started_ms: 1_000,
        active: true,
    };

    // attempt_number == 0 rejected.
    let mut zero_attempt = valid.clone();
    zero_attempt.attempt_number = 0;
    assert!(
        implementer
            .record_remediation_attempt(&zero_attempt, "repo", "main", "rev", None, "summary")
            .is_err()
    );

    // Empty / whitespace / control-char fingerprint rejected.
    let mut bad_fp = valid.clone();
    bad_fp.fingerprint = "bad fp\n".to_owned();
    assert!(
        implementer
            .record_remediation_attempt(&bad_fp, "repo", "main", "rev", None, "summary")
            .is_err()
    );

    // Empty repository, branch, revision, or invalid work_identity rejected.
    assert!(
        implementer
            .record_remediation_attempt(&valid, "", "main", "rev", None, "summary")
            .is_err()
    );
    assert!(
        implementer
            .record_remediation_attempt(&valid, "repo", "bad branch", "rev", None, "summary")
            .is_err()
    );
    assert!(
        implementer
            .record_remediation_attempt(&valid, "repo", "main", "", None, "summary")
            .is_err()
    );
    assert!(
        implementer
            .record_remediation_attempt(&valid, "repo", "main", "rev", Some("bad id"), "summary")
            .is_err()
    );

    // Empty, control-char, or oversized prompt_summary rejected.
    assert!(
        implementer
            .record_remediation_attempt(&valid, "repo", "main", "rev", None, "   \n\t ")
            .is_err()
    );
    assert!(
        implementer
            .record_remediation_attempt(&valid, "repo", "main", "rev", None, "bad\0summary")
            .is_err()
    );
    let huge_prompt = "a".repeat(MAX_REMEDIATION_PROMPT_BYTES + 1);
    assert!(
        implementer
            .record_remediation_attempt(&valid, "repo", "main", "rev", None, &huge_prompt)
            .is_err()
    );

    // Invalid fingerprint filter on list rejected.
    assert!(implementer.list_remediation_attempts(Some("")).is_err());
    assert!(
        implementer
            .list_remediation_attempts(Some("fp with space"))
            .is_err()
    );

    // Malformed report or invalid policy in enqueue_remediation_work rejected with zero persisted rows.
    let mut bad_report = sample_report("cand-1", "rev-1", 10_000);
    bad_report.error_summary = "   ".to_owned();
    assert!(
        implementer
            .enqueue_remediation_work(&sample_policy(3, 60_000), &bad_report, 10_000)
            .is_err()
    );

    let mut bad_policy = sample_policy(0, 60_000);
    bad_policy.enabled = true;
    assert!(
        implementer
            .enqueue_remediation_work(
                &bad_policy,
                &sample_report("cand-1", "rev-1", 10_000),
                10_000
            )
            .is_err()
    );

    assert!(implementer.list_remediation_attempts(None)?.is_empty());
    Ok(())
}
