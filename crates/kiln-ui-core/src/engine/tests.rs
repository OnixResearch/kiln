//! Unit tests for the deterministic Elm runtime and replay log.

fn sample_projection() -> crate::admin::ControlPlaneProjection {
    crate::admin::ControlPlaneProjection {
        tokens: alloc::vec![crate::admin::ApiTokenSummary {
            token_id: alloc::string::String::from("tok-1"),
            label: alloc::string::String::from("bot"),
            owner: alloc::string::String::from("alice"),
            role: alloc::string::String::from("admin"),
            allowed_repos: alloc::vec![],
            created_ms: 100,
            expires_ms: 9_999,
            revoked_at_ms: None,
        }],
        approvals: alloc::vec![crate::admin::PrApprovalSummary {
            approval_id: alloc::string::String::from("appr-1"),
            repository: alloc::string::String::from("onixresearch/kiln"),
            pull_request_number: 5,
            candidate_id: alloc::string::String::from("cand-1"),
            revision: alloc::string::String::from("abc123"),
            author: alloc::string::String::from("contrib"),
            status: alloc::string::String::from("pending"),
            decided_by: None,
            reason: None,
        }],
        remediations: alloc::vec![],
        workload_identity: None,
    }
}

fn sample_session_actions() -> alloc::vec::Vec<(super::RuntimeAction, u64)> {
    alloc::vec![
        (super::RuntimeAction::Bootstrap, 1_000),
        (
            super::RuntimeAction::SnapshotHydrated {
                head_rv: 10,
                observed_at_ms: 1_050,
            },
            1_050,
        ),
        (
            super::RuntimeAction::WatchBatchReceived(crate::radar::WatchBatch {
                head_rv: 12,
                events: alloc::vec![
                    crate::radar::WatchDelta {
                        rv: 11,
                        kind: alloc::string::String::from("modified"),
                        resource: alloc::string::String::from("tokens"),
                        key: alloc::string::String::from("tok-1"),
                    },
                    crate::radar::WatchDelta {
                        rv: 12,
                        kind: alloc::string::String::from("added"),
                        resource: alloc::string::String::from("approvals"),
                        key: alloc::string::String::from("appr-1"),
                    },
                ],
                resync_required: false,
            }),
            1_100,
        ),
        (super::RuntimeAction::RefreshReconcilePlan, 1_200),
        (
            super::RuntimeAction::FocusPanel(crate::geom::DockPanelId::Approvals),
            1_250,
        ),
        (
            super::RuntimeAction::ControlPlaneUpdated(sample_projection()),
            1_300,
        ),
        (
            super::RuntimeAction::PlanRemediation {
                repository: alloc::string::String::from("onixresearch/kiln"),
                branch: alloc::string::String::from("main"),
                revision: alloc::string::String::from("abc123"),
                candidate_id: alloc::string::String::from("cand-1"),
            },
            1_400,
        ),
        (
            super::RuntimeAction::Workspace(crate::desk::UiEvent::Key(
                crate::bindings::KeyEvent::char('j'),
            )),
            1_500,
        ),
        (
            super::RuntimeAction::WatchBatchReceived(crate::radar::WatchBatch {
                head_rv: 99,
                events: alloc::vec![],
                resync_required: true,
            }),
            1_600,
        ),
    ]
}

#[test]
fn elm_runtime_replay_determinism_holds_across_full_session() {
    let initial = super::RuntimeState::new(1440);
    let actions = sample_session_actions();
    let expected_len = u32::try_from(actions.len()).unwrap_or(u32::MAX);

    let log_a = super::verify_replay_determinism(&initial, &actions)
        .unwrap_or_else(|_| unreachable!("identical replays must match"));
    let log_b = super::verify_replay_determinism(&initial, &actions)
        .unwrap_or_else(|_| unreachable!("identical replays must match"));
    assert_eq!(log_a, log_b);
    assert_eq!(log_a.len(), expected_len);
    assert_eq!(log_a.trace_digest(), log_b.trace_digest());

    assert_eq!(
        log_a
            .entries()
            .first()
            .map(|e| e.resulting_effects.as_slice()),
        Some(
            [
                super::UiEffect::FetchSnapshot,
                super::UiEffect::FetchTokens,
                super::UiEffect::FetchApprovals
            ]
            .as_slice()
        )
    );
    assert_eq!(
        log_a
            .entries()
            .get(1)
            .map(|e| e.resulting_effects.as_slice()),
        Some([super::UiEffect::StartWatch { since_rv: 10 }].as_slice())
    );
    assert_eq!(
        log_a
            .entries()
            .get(2)
            .map(|e| e.resulting_effects.as_slice()),
        Some(
            [
                super::UiEffect::FetchTokens,
                super::UiEffect::FetchApprovals,
                super::UiEffect::StartWatch { since_rv: 12 }
            ]
            .as_slice()
        )
    );
    assert!(matches!(
        log_a
            .entries()
            .last()
            .and_then(|e| e.resulting_effects.first()),
        Some(super::UiEffect::ResyncFullSnapshot)
    ));
}

#[test]
fn watch_rv_regression_and_malformed_remediation_fail_closed() {
    let mut state = super::RuntimeState::new(1280);
    let _ = super::reduce_with_effects(
        &mut state,
        super::RuntimeAction::SnapshotHydrated {
            head_rv: 25,
            observed_at_ms: 100,
        },
        100,
    );
    assert_eq!(state.last_rv, 25);
    assert!(state.watch_active);

    let regressed = super::reduce_with_effects(
        &mut state,
        super::RuntimeAction::WatchBatchReceived(crate::radar::WatchBatch {
            head_rv: 20,
            events: alloc::vec![],
            resync_required: false,
        }),
        200,
    );
    assert!(!state.watch_active);
    assert!(state.resync_pending);
    assert_eq!(state.last_rv, 25);
    assert!(matches!(
        regressed.first(),
        Some(super::UiEffect::ResyncFullSnapshot)
    ));

    let bad_empty = super::reduce_with_effects(
        &mut state,
        super::RuntimeAction::PlanRemediation {
            repository: alloc::string::String::new(),
            branch: alloc::string::String::from("main"),
            revision: alloc::string::String::from("abc"),
            candidate_id: alloc::string::String::from("cand-1"),
        },
        300,
    );
    assert!(matches!(
        bad_empty.first(),
        Some(super::UiEffect::EmitNotice {
            severity: super::NoticeSeverity::Error,
            ..
        })
    ));

    let bad_ctrl = super::reduce_with_effects(
        &mut state,
        super::RuntimeAction::PlanRemediation {
            repository: alloc::string::String::from("onixresearch/kiln\nX-Inject: 1"),
            branch: alloc::string::String::from("main"),
            revision: alloc::string::String::from("abc"),
            candidate_id: alloc::string::String::from("cand-1"),
        },
        310,
    );
    assert!(matches!(
        bad_ctrl.first(),
        Some(super::UiEffect::EmitNotice {
            severity: super::NoticeSeverity::Error,
            ..
        })
    ));
}

#[test]
fn replay_log_enforces_bounds_and_detects_divergence() {
    let mut bounded = super::RuntimeState::with_replay_capacity(1280, 2);
    for step in 1..=5u64 {
        let _ = super::reduce_with_effects(
            &mut bounded,
            super::RuntimeAction::RefreshTokens,
            step * 10,
        );
    }
    assert_eq!(bounded.replay_log.len(), 2);
    assert_eq!(bounded.replay_log.dropped_count(), 3);
    assert_eq!(bounded.replay_log.entries().first().map(|e| e.seq), Some(4));
    assert_eq!(bounded.replay_log.entries().get(1).map(|e| e.seq), Some(5));

    let mut zero_cap = super::RuntimeState::with_replay_capacity(1280, 0);
    let _ = super::reduce_with_effects(&mut zero_cap, super::RuntimeAction::RefreshApprovals, 10);
    assert!(zero_cap.replay_log.is_empty());
    assert_eq!(zero_cap.replay_log.dropped_count(), 1);

    let mut mutated = bounded.replay_log.clone();
    if let Some(entry) = mutated.entries.get_mut(0) {
        entry
            .resulting_effects
            .push(super::UiEffect::FetchApprovals);
    }
    assert_eq!(
        super::verify_replay_logs_equal(&bounded.replay_log, &mutated),
        Err(super::ReplayDeterminismError::EntryDivergence { index: 0, seq: 4 })
    );
}
