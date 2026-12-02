fn grouped_rows() -> alloc::vec::Vec<serde_json::Value> {
    let mut rows = alloc::vec::Vec::with_capacity(6);
    for index in 1..=6 {
        let mut item = super::row(
            index,
            10,
            Some(index),
            "failed",
            Some("failed"),
            Some(index),
            None,
        );
        super::set_field(
            &mut item,
            "/dispatch",
            serde_json::json!({
                "schema": crate::DISPATCH_SCHEMA,
                "provider_profile": "provider-a", "plan": super::content(700),
                "effect_id": "dispatch-1",
                "idempotency_key": {"contract_version": 1, "provider_namespace": "kiln", "native_kind": "dispatch", "native_id": "1"},
                "reserved_at_ms": 10
            }),
        );
        match index {
            2 => super::set_field(
                &mut item,
                "/worker_observation/model",
                serde_json::json!("model-b"),
            ),
            3 => super::set_field(
                &mut item,
                "/worker_observation/worker_profile",
                serde_json::json!(super::content(101)),
            ),
            4 => super::set_field(
                &mut item,
                "/dispatch/provider_profile",
                serde_json::json!("provider-b"),
            ),
            5 => super::set_field(
                &mut item,
                "/worker_observation/harness",
                serde_json::json!("other-harness"),
            ),
            6 => {
                super::set_field(&mut item, "/worker_observation", serde_json::Value::Null);
                super::set_field(&mut item, "/dispatch", serde_json::Value::Null);
            }
            _ => {}
        }
        rows.push(item);
    }
    rows
}

#[test]
fn grouping_keeps_exact_profiles_providers_harnesses_models_and_unknowns() {
    let mut rows = grouped_rows();
    let forward = super::observe(rows.clone());
    rows.reverse();
    let reversed = super::observe(rows);
    assert_eq!(forward, reversed);
    assert_eq!(forward.groups.len(), 6);
    assert_eq!(
        forward.groups.first().unwrap_or_else(|| unreachable!()).key,
        super::super::AttemptReportGroupKey {
            worker_profile: None,
            provider_profile: None,
            harness: None,
            model: None,
        }
    );
    assert!(
        forward
            .groups
            .iter()
            .all(|group| group.summary.finished == 1)
    );
    assert_eq!(
        forward
            .groups
            .iter()
            .map(|group| group.summary.elapsed_ms.all.complete_total)
            .sum::<u64>(),
        21
    );
    let json = serde_json::to_value(&forward).unwrap_or_else(|_| unreachable!());
    assert!(
        json.pointer("/groups/0/worker_profile")
            .is_some_and(serde_json::Value::is_null)
    );
    assert!(
        json.pointer("/groups/0/model")
            .is_some_and(serde_json::Value::is_null)
    );
    let replay: super::super::AttemptReport =
        serde_json::from_value(json).unwrap_or_else(|_| unreachable!());
    assert_eq!(replay, forward);
}

#[test]
fn explicit_metrics_win_and_incomplete_turns_are_lower_bounds_only() {
    let mut rows = super::six_outcomes();
    super::metric_turns(
        rows.first_mut().unwrap_or_else(|| unreachable!()),
        crate::ModelTurnObservation::Incomplete {
            turns: 9,
            reason: crate::AbsenceReason::ProviderUnavailable,
        },
    );
    super::metric_turns(
        rows.get_mut(1).unwrap_or_else(|| unreachable!()),
        crate::ModelTurnObservation::Observed { turns: 17 },
    );
    super::metric_turns(
        rows.get_mut(2).unwrap_or_else(|| unreachable!()),
        crate::ModelTurnObservation::Absent {
            reason: crate::AbsenceReason::NotReported,
        },
    );
    // Preserve an old absent receipt even if a newer worker observation
    // became available; the report must fall back without rewriting it.
    super::set_field(
        rows.get_mut(2).unwrap_or_else(|| unreachable!()),
        "/metrics/usage/model_turns",
        serde_json::json!({
            "status": "absent", "reason": "not_reported"
        }),
    );
    super::set_field(
        rows.get_mut(3).unwrap_or_else(|| unreachable!()),
        "/worker_observation/usage/model_turns",
        serde_json::json!({
            "status": "incomplete", "turns": 8, "reason": "provider_unavailable"
        }),
    );
    let summary = super::observe(rows).totals;
    assert_eq!(summary.turns.all.complete_total, 33); // 17 + fallback 5 + 11
    assert_eq!(summary.turns.all.complete_samples, 3);
    assert_eq!(summary.turns.all.incomplete_samples, 2);
    assert_eq!(summary.turns.all.incomplete_lower_bound, 17);
    assert_eq!(summary.turns.all.absent_samples, 1);
    assert_eq!(summary.turns.verified_pass.incomplete_samples, 1);
    assert_eq!(summary.turns.verified_pass.incomplete_lower_bound, 9);
    assert_eq!(summary.turns.nonpass.incomplete_samples, 1);
    assert_eq!(summary.turns.nonpass.absent_samples, 1);
    assert_eq!(summary.turns.verified_pass_mean, None);
    assert_eq!(summary.turns.per_verified_pass, None);
    assert_eq!(summary.turns.complete_cohort_per_verified_pass, None);
    assert_eq!(
        summary.turns.complete_cohort_failed_share,
        super::ratio(33, 33)
    );
}

#[test]
fn legacy_missing_turn_field_is_absence_even_for_verified_passes() {
    let mut rows = super::six_outcomes();
    rows.first_mut()
        .and_then(|row| row.pointer_mut("/worker_observation/usage"))
        .and_then(serde_json::Value::as_object_mut)
        .unwrap_or_else(|| unreachable!())
        .remove("model_turns");
    let report = super::observe(rows);
    assert_eq!(report.totals.verified_passes, 1);
    assert_eq!(report.totals.turns.verified_pass.absent_samples, 1);
    assert_eq!(report.totals.turns.verified_pass.complete_samples, 0);
    assert_eq!(report.totals.turns.verified_pass.complete_total, 0);
    assert_eq!(report.totals.turns.per_verified_pass, None);
    assert_eq!(report.totals.turns.verified_pass_mean, None);
    assert_eq!(report.totals.turns.complete_cohort_per_verified_pass, None);
    assert_eq!(
        report.totals.elapsed_ms.per_verified_pass,
        super::ratio(210, 1)
    );
}

#[test]
fn verification_metadata_or_worker_completion_never_create_pass_authority() {
    let mut rows = super::six_outcomes();
    super::set_field(
        rows.first_mut().unwrap_or_else(|| unreachable!()),
        "/verification",
        serde_json::Value::Null,
    );
    super::set_field(
        rows.get_mut(1).unwrap_or_else(|| unreachable!()),
        "/verification_outcome",
        serde_json::json!("verified"),
    );
    super::receipt(rows.get_mut(2).unwrap_or_else(|| unreachable!())); // Receipt without Verified phase is not a pass.
    let ledger = super::ledger(rows);
    let before = ledger.clone();
    let report =
        super::super::AttemptReport::observe(&ledger, 0, 100).unwrap_or_else(|_| unreachable!());
    assert_eq!(report.totals.verified_passes, 0);
    assert_eq!(report.totals.nonpasses, 6);
    assert_eq!(report.totals.turns.per_verified_pass, None);
    assert_eq!(ledger, before);
    let encoded = serde_json::to_vec(&ledger).unwrap_or_else(|_| unreachable!());
    let replay: crate::AttemptLedger =
        serde_json::from_slice(&encoded).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::super::AttemptReport::observe(&replay, 0, 100).ok(),
        Some(report)
    );
}

#[test]
fn deadline_precedence_is_disjoint_and_only_exact_causes_count() {
    let mut deadline = super::row(
        1,
        0,
        Some(1),
        "blocked",
        Some("completed"),
        None,
        Some("rejected"),
    );
    super::set_field(&mut deadline, "/cause", serde_json::json!("lease_expired"));
    let mut prose = super::row(2, 0, Some(1), "blocked", None, None, None);
    super::set_field(
        &mut prose,
        "/cause",
        serde_json::json!("worker said timeout / lease_expired"),
    );
    let cancelled = super::row(3, 0, Some(1), "cancelled", None, None, None);
    let summary = super::observe(alloc::vec![deadline, prose, cancelled]).totals;
    assert_eq!(summary.completed_rejected, 1);
    assert_eq!(summary.rejected_completed_of_nonpasses, super::ratio(1, 3));
    assert_eq!(summary.rejected_completed_of_completed, super::ratio(1, 1));
    assert_eq!(
        summary.failures,
        super::super::AttemptFailureSplit {
            deadline: 1,
            completed_rejected: 0,
            worker_failed: 0,
            aborted_cancelled: 1,
            other_unknown: 1,
        }
    );
}

#[test]
fn checked_arithmetic_refuses_turn_elapsed_and_lower_bound_overflow() {
    let huge = super::row(
        1,
        0,
        Some(1),
        "failed",
        Some("failed"),
        Some(u64::MAX),
        None,
    );
    let one = super::row(2, 0, Some(1), "failed", Some("failed"), Some(1), None);
    let error = super::super::AttemptReport::observe(&super::ledger(alloc::vec![huge, one]), 0, 1)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(error.code, "implementation_report_overflow");
    let huge = super::row(1, 0, Some(u64::MAX), "failed", None, None, None);
    let one = super::row(2, 0, Some(1), "failed", None, None, None);
    assert!(
        super::super::AttemptReport::observe(&super::ledger(alloc::vec![huge, one]), 0, 1).is_err()
    );
    let mut huge = super::row(1, 0, Some(1), "failed", Some("failed"), None, None);
    super::set_field(
        &mut huge,
        "/worker_observation/usage/model_turns",
        serde_json::json!({
            "status": "incomplete", "turns": u64::MAX, "reason": "provider_unavailable"
        }),
    );
    let mut one = super::row(2, 0, Some(1), "failed", Some("failed"), None, None);
    super::set_field(
        &mut one,
        "/worker_observation/usage/model_turns",
        serde_json::json!({
            "status": "incomplete", "turns": 1, "reason": "provider_unavailable"
        }),
    );
    assert!(
        super::super::AttemptReport::observe(&super::ledger(alloc::vec![huge, one]), 0, 1).is_err()
    );
    let mut count = u64::MAX;
    assert!(super::super::observe::add(&mut count, 1).is_err());
}
