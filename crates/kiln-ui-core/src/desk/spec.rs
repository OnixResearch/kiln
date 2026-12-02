//! Unit tests for multi-select safety, steering bar drafts, freshness, chords, and receipts.

#[test]
fn multi_select_forbids_blind_prompt_broadcast_and_bulk_cancel() {
    let now = 100_000;
    let mut state = super::tests::fresh_operator_state(1280, now);
    let a1 = crate::pick::TypedRef::new(
        crate::locator::ObjectKind::Attempt,
        super::tests::sample_blake3('1'),
        Some(1),
    );
    let a2 = crate::pick::TypedRef::new(
        crate::locator::ObjectKind::Attempt,
        super::tests::sample_blake3('2'),
        Some(2),
    );
    state.selection.toggle(a1);
    state.selection.toggle(a2);

    let prompt_eff = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('i')),
        now,
    );
    assert!(matches!(
        prompt_eff.first(),
        Some(crate::engine::UiEffect::ShowBlockedNotice {
            reason: crate::policy::MutationBlockReason::SingleTargetOnly {
                verb: crate::policy::Verb::PromptAgent,
                count: 2
            }
        })
    ));

    let cancel_eff = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('D')),
        now,
    );
    assert!(matches!(
        cancel_eff.first(),
        Some(crate::engine::UiEffect::ShowBlockedNotice {
            reason: crate::policy::MutationBlockReason::SingleTargetOnly {
                verb: crate::policy::Verb::CancelAttempt,
                count: 2
            }
        })
    ));
}

#[test]
fn nudge_prefills_steering_bar_and_esc_always_returns_to_normal() {
    let now = 100_000;
    let mut state = super::tests::fresh_operator_state(1280, now);
    let a1 = crate::pick::TypedRef::new(
        crate::locator::ObjectKind::Attempt,
        super::tests::sample_blake3('1'),
        Some(1),
    );
    state.reduce(
        super::UiEvent::CursorChanged {
            target: Some(a1.clone()),
            run_outcome: None,
        },
        now,
    );

    let eff = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('n')),
        now,
    );
    assert!(eff.is_empty());
    assert_eq!(state.mode, crate::bindings::Mode::Input);
    assert!(matches!(
        &state.dock,
        crate::geom::Layer1Dock::SteeringBar { draft, .. } if draft == super::DEFAULT_NUDGE_TEMPLATE
    ));

    state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::bare(crate::bindings::Key::Esc)),
        now + 10,
    );
    assert_eq!(state.mode, crate::bindings::Mode::Normal);
    assert_eq!(state.dock, crate::geom::Layer1Dock::None);
    assert_eq!(
        state.drafts.get(&a1.id).map(alloc::string::String::as_str),
        Some(super::DEFAULT_NUDGE_TEMPLATE)
    );
}

#[test]
fn unknown_run_blocks_rerun_and_stale_snapshot_blocks_all_mutations() {
    let now = 100_000;
    let mut state = super::tests::fresh_operator_state(1280, now);
    let run = crate::pick::TypedRef::new(
        crate::locator::ObjectKind::CiRun,
        super::tests::sample_blake3('c'),
        None,
    );
    state.reduce(
        super::UiEvent::CursorChanged {
            target: Some(run),
            run_outcome: Some(crate::policy::RunOutcome::Unknown),
        },
        now,
    );

    let rerun_eff = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('r')),
        now,
    );
    assert!(matches!(
        rerun_eff.first(),
        Some(crate::engine::UiEffect::ShowBlockedNotice {
            reason: crate::policy::MutationBlockReason::UnknownRunMustReconcile
        })
    ));

    let probe_eff = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('p')),
        now,
    );
    assert!(matches!(
        probe_eff.first(),
        Some(crate::engine::UiEffect::DispatchMutation {
            verb: crate::policy::Verb::ProbeReconcile,
            ..
        })
    ));

    state.pending_mutation = None;
    let stale_eff = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('p')),
        now + 30_001,
    );
    assert!(matches!(
        stale_eff.first(),
        Some(crate::engine::UiEffect::ShowBlockedNotice {
            reason: crate::policy::MutationBlockReason::StaleSnapshot { .. }
        })
    ));
}

#[test]
fn canonical_graph_chords_resolve_without_collisions() {
    let now = 100_000;
    let mut state = super::tests::fresh_operator_state(1280, now);

    state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('g')),
        now,
    );
    assert_eq!(
        state.pending_chord,
        Some(crate::bindings::PendingChord::Goto)
    );
    assert!(!state.frame().which_key.is_empty());

    let eff_c = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('c')),
        now,
    );
    assert_eq!(
        eff_c,
        alloc::vec![crate::engine::UiEffect::GraphCrossJump {
            from: None,
            target: crate::bindings::GraphTarget::Cairn
        }]
    );

    state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('g')),
        now,
    );
    let eff_l = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('l')),
        now,
    );
    assert_eq!(
        eff_l,
        alloc::vec![crate::engine::UiEffect::GraphCrossJump {
            from: None,
            target: crate::bindings::GraphTarget::ClaimLease
        }]
    );

    state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('g')),
        now,
    );
    let eff_s = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('s')),
        now,
    );
    assert_eq!(
        eff_s,
        alloc::vec![crate::engine::UiEffect::GraphCrossJump {
            from: None,
            target: crate::bindings::GraphTarget::Swarm
        }]
    );
}

#[test]
fn non_2xx_settlement_does_not_auto_advance_and_pins_receipt_ledger() {
    let now = 100_000;
    let mut state = super::tests::fresh_operator_state(1280, now);
    let c1 = crate::pick::TypedRef::new(
        crate::locator::ObjectKind::Claim,
        super::tests::sample_blake3('f'),
        Some(42),
    );
    state.reduce(
        super::UiEvent::CursorChanged {
            target: Some(c1.clone()),
            run_outcome: None,
        },
        now,
    );
    state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('r')),
        now,
    );
    let req_id = state
        .pending_mutation
        .as_ref()
        .map(|p| p.request_id.clone())
        .unwrap_or_default();

    let eff = state.reduce(
        super::UiEvent::MutationSettled {
            request_id: req_id,
            target_id: c1.id,
            fence: Some(42),
            status: crate::policy::ReceiptStatus::RejectedStaleFence {
                detail: alloc::string::String::from("409 fence mismatch"),
            },
        },
        now + 100,
    );
    assert!(eff.is_empty());
    assert_eq!(state.receipt_ledger.failed_or_unknown_count(), 1);
    assert!(matches!(
        state.dock,
        crate::geom::Layer1Dock::BatchReceipts { .. }
    ));
}
