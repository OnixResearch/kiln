#[test]
fn glob_matching_enforces_pattern_safety_and_case_insensitive_repos() {
    assert!(crate::waves::batch::matchers::valid_target_glob(
        "onixresearch/*"
    ));
    assert!(crate::waves::batch::matchers::valid_target_glob(
        "onixresearch/kiln-*"
    ));
    assert!(crate::waves::batch::matchers::valid_target_glob("kiln-?"));
    assert!(!crate::waves::batch::matchers::valid_target_glob(""));
    assert!(!crate::waves::batch::matchers::valid_target_glob(
        "onixresearch/*@main"
    ));
    assert!(!crate::waves::batch::matchers::valid_target_glob(
        "../escape"
    ));
    assert!(!crate::waves::batch::matchers::valid_target_glob(
        "onixresearch/[a-z]"
    ));
    assert!(crate::waves::batch::matchers::glob_matches(
        "OnixResearch/kiln-*",
        "onixresearch/kiln-web",
        "kiln-web"
    ));
    assert!(crate::waves::batch::matchers::glob_matches(
        "onixresearch/*",
        "OnixResearch/lattice",
        "lattice"
    ));
    assert!(!crate::waves::batch::matchers::glob_matches(
        "onixresearch/*",
        "other/lattice",
        "onixresearch-lattice"
    ));
    assert!(crate::waves::batch::matchers::glob_matches(
        "kiln-*",
        "onixresearch/kiln",
        "kiln-audit"
    ));
    assert!(!crate::waves::batch::matchers::glob_matches(
        "kiln-*",
        "onixresearch/kiln",
        "other-audit"
    ));
}

fn advance_initial_budget_slots(run: &mut crate::waves::batch::model::FanOutRun) {
    assert!(run.validate().is_ok());
    assert!(run.admit_child(0, "run-0".into(), 101).is_ok());
    assert!(run.admit_child(1, "run-1".into(), 102).is_ok());
    assert_eq!(run.active_count(), 2);
    assert!(run.admit_child(2, "run-2".into(), 103).is_err());
    assert_eq!(
        run.record_child_outcome(
            0,
            crate::waves::batch::model::FanoutChildStatus::Unknown,
            Some("unknown".into()),
            Some("provider_unknown".into()),
            104,
        ),
        Ok(true)
    );
    assert_eq!(
        run.record_child_outcome(
            1,
            crate::waves::batch::model::FanoutChildStatus::Failure,
            Some("domain_failure".into()),
            None,
            105,
        ),
        Ok(true)
    );
    assert_eq!(run.active_count(), 0);
}

#[test]
fn concurrency_budget_and_unknown_isolation() {
    let mut run = crate::waves::batch::fixtures::sample_run(4, 2, 3);
    advance_initial_budget_slots(&mut run);
    assert!(run.admit_child(2, "run-2".into(), 106).is_ok());
    assert!(!run.budget.can_admit());
    assert!(run.admit_child(3, "run-3".into(), 107).is_err());
    run.exhaust_budget(107);
    assert_eq!(
        run.children.get(3).map(|c| c.status),
        Some(crate::waves::batch::model::FanoutChildStatus::Skipped)
    );
    assert_eq!(
        run.children.get(3).and_then(|c| c.reason.as_deref()),
        Some(crate::waves::batch::model::STOP_REASON_BUDGET_EXHAUSTED)
    );
    assert_eq!(
        run.stop_reason.as_deref(),
        Some(crate::waves::batch::model::STOP_REASON_BUDGET_EXHAUSTED)
    );
    assert_eq!(run.phase, crate::waves::batch::model::FanoutPhase::Active);
    assert_eq!(
        run.record_child_outcome(
            2,
            crate::waves::batch::model::FanoutChildStatus::Success,
            Some("success".into()),
            None,
            108
        ),
        Ok(true)
    );
    assert_eq!(
        run.phase,
        crate::waves::batch::model::FanoutPhase::Completed
    );
    assert_eq!(
        run.record_child_outcome(
            0,
            crate::waves::batch::model::FanoutChildStatus::Success,
            Some("success".into()),
            None,
            109
        ),
        Ok(true)
    );
    assert_eq!(
        run.counts(),
        crate::waves::batch::model::FanoutCounts {
            total: 4,
            pending: 0,
            active: 0,
            success: 2,
            failure: 1,
            unknown: 0,
            skipped: 1,
        }
    );
    assert!(run.validate().is_ok());
}

#[test]
fn pause_continue_and_cancel_are_admission_only() {
    let mut run = crate::waves::batch::fixtures::sample_run(3, 1, 10);
    assert!(run.admit_child(0, "run-0".into(), 101).is_ok());
    assert!(run.pause(102).is_ok());
    assert_eq!(
        run.admission,
        crate::waves::batch::model::FanoutAdmissionState::Paused
    );
    assert_eq!(run.phase, crate::waves::batch::model::FanoutPhase::Paused);
    assert_eq!(
        run.children.first().map(|c| c.status),
        Some(crate::waves::batch::model::FanoutChildStatus::Active)
    );
    assert!(run.admit_child(1, "run-1".into(), 103).is_err());
    assert!(run.continue_admission(104).is_ok());
    assert_eq!(
        run.admission,
        crate::waves::batch::model::FanoutAdmissionState::Open
    );
    assert_eq!(run.phase, crate::waves::batch::model::FanoutPhase::Active);
    assert!(run.cancel(105).is_ok());
    assert_eq!(
        run.admission,
        crate::waves::batch::model::FanoutAdmissionState::Cancelled
    );
    assert_eq!(run.phase, crate::waves::batch::model::FanoutPhase::Active);
    assert_eq!(
        run.children.get(1).and_then(|c| c.reason.as_deref()),
        Some(crate::waves::batch::model::STOP_REASON_CANCELLED)
    );
    assert!(run.continue_admission(106).is_err());
    assert!(run.pause(106).is_err());
    assert_eq!(
        run.record_child_outcome(
            0,
            crate::waves::batch::model::FanoutChildStatus::Success,
            Some("success".into()),
            None,
            107
        ),
        Ok(true)
    );
    assert_eq!(
        run.phase,
        crate::waves::batch::model::FanoutPhase::Cancelled
    );
    assert_eq!(run.completed_at_ms, Some(107));
}

#[test]
fn find_claim_overlap_checks_live_unexpired_claims() {
    let claim_scope = crate::fleet_scope::parse_scope_text("OnixResearch/kiln crates/kiln-core")
        .unwrap_or_else(|_| unreachable!());
    let claim = crate::fleet_claim_types::FleetClaim {
        identity: crate::types::ContentId::from_blake3_hex("d".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        scope: claim_scope,
        extra_scopes: alloc::vec::Vec::new(),
        holder: crate::fleet_claim_types::FleetAgent {
            tool: "codex".into(),
            host: "aspen3".into(),
            session: "s1".into(),
        },
        purpose: "edit".into(),
        fence: 1,
        initial_fence: None,
        granted_ms: 100,
        expires_ms: 500,
        state: crate::fleet_claim_types::ClaimState::Open,
        attempt: None,
        claim_mirror: crate::fleet_claim_types::MirrorStatus::Posted { message_id: None },
        release_mirror: crate::fleet_claim_types::MirrorStatus::Pending,
        touched: alloc::vec::Vec::new(),
        pinned: alloc::vec::Vec::new(),
        carved_units: alloc::vec::Vec::new(),
        renew_count: 0,
        whole_reason: None,
        holder_pid: None,
        rex_block_id: None,
        last_heartbeat_ms: None,
        orphaned_since_ms: None,
    };
    let overlapping = crate::fleet_scope::parse_scope_text("onixresearch/kiln .")
        .unwrap_or_else(|_| unreachable!());
    let disjoint = crate::fleet_scope::parse_scope_text("onixresearch/kiln docs")
        .unwrap_or_else(|_| unreachable!());
    assert!(
        crate::waves::batch::matchers::find_claim_overlap(
            &overlapping,
            core::slice::from_ref(&claim),
            200
        )
        .is_some()
    );
    assert!(
        crate::waves::batch::matchers::find_claim_overlap(
            &disjoint,
            core::slice::from_ref(&claim),
            200
        )
        .is_none()
    );
    assert!(
        crate::waves::batch::matchers::find_claim_overlap(
            &overlapping,
            core::slice::from_ref(&claim),
            500
        )
        .is_none()
    );
}

#[test]
fn validate_rejects_mutating_child_without_write_scope() {
    let mut run = crate::waves::batch::fixtures::sample_run(1, 1, 1);
    if let Some(child) = run.children.first_mut() {
        child.write_scope = None;
    }
    assert!(run.validate().is_err());
    let mut ro_run = crate::waves::batch::fixtures::sample_run(1, 1, 1);
    ro_run.mode = crate::waves::batch::model::FanoutMode::ReadOnly;
    assert!(ro_run.validate().is_err());
    let _ = crate::fleet_scope::ScopePath::Whole;
}
