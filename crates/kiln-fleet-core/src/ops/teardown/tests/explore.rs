use alloc::string::ToString;

const KEYS: [super::super::FinalizerKey; 2] = [
    super::super::FinalizerKey::WorktreePruned,
    super::super::FinalizerKey::ClaimReleased,
];
const OUTCOMES: [super::super::TargetOutcome; 3] = [
    super::super::TargetOutcome::Succeeded,
    super::super::TargetOutcome::Failed,
    super::super::TargetOutcome::Cancelled,
];
const CANONICAL_MS: u64 = 1_000;

fn assert_state_invariants(state: &super::super::FinalizerState) {
    match &state.phase {
        super::super::AttemptLifecyclePhase::Running => {}
        super::super::AttemptLifecyclePhase::Terminating { .. } => {
            assert!(!state.pending.is_empty());
        }
        super::super::AttemptLifecyclePhase::FinalizerStuck { stuck_key, .. } => {
            assert!(state.pending.contains(stuck_key));
        }
        super::super::AttemptLifecyclePhase::Terminal { force_cleared, .. } => {
            assert!(state.pending.is_empty());
            assert_eq!(*force_cleared, state.force_clear_audit.is_some());
        }
    }

    for &count in state.attempts.values() {
        assert!(count <= super::super::MAX_FINALIZER_ATTEMPTS);
    }
}

fn verify_idempotency(state: &super::super::FinalizerState) {
    for key in KEYS {
        if let Ok((after_attach, _)) =
            super::super::step_finalizers(state, super::super::FinalizerCommand::Attach { key })
        {
            let replay = super::super::step_finalizers(
                &after_attach,
                super::super::FinalizerCommand::Attach { key },
            );
            assert_eq!(replay, Ok((after_attach, alloc::vec::Vec::new())));
        }

        if let Ok((after_complete, _)) = super::super::step_finalizers(
            state,
            super::super::FinalizerCommand::Complete {
                key,
                now_ms: CANONICAL_MS,
            },
        ) {
            let replay = super::super::step_finalizers(
                &after_complete,
                super::super::FinalizerCommand::Complete {
                    key,
                    now_ms: CANONICAL_MS,
                },
            );
            assert_eq!(replay, Ok((after_complete, alloc::vec::Vec::new())));
        }
    }
}

fn build_commands() -> alloc::vec::Vec<super::super::FinalizerCommand> {
    let mut commands = alloc::vec::Vec::with_capacity(KEYS.len() * 4 + OUTCOMES.len());
    for key in KEYS {
        commands.push(super::super::FinalizerCommand::Attach { key });
        commands.push(super::super::FinalizerCommand::Complete {
            key,
            now_ms: CANONICAL_MS,
        });
        commands.push(super::super::FinalizerCommand::FailAttempt {
            key,
            error: "transient".to_string(),
            now_ms: CANONICAL_MS,
        });
        commands.push(super::super::FinalizerCommand::OperatorForceClear {
            key,
            operator: "op".to_string(),
            reason: "override".to_string(),
            now_ms: CANONICAL_MS,
        });
    }
    for target in OUTCOMES {
        commands.push(super::super::FinalizerCommand::RequestFinish {
            target,
            now_ms: CANONICAL_MS,
        });
    }
    commands
}

#[test]
fn finalizer_state_machine_invariants_hold_under_exhaustive_bfs() {
    let initial = super::super::FinalizerState::new();
    let mut visited = alloc::collections::BTreeSet::new();
    let mut queue = alloc::collections::VecDeque::with_capacity(512);
    visited.insert(initial.clone());
    queue.push_back(initial);

    let mut total_transitions: usize = 0;
    let mut has_seen_running = false;
    let mut has_seen_terminating = false;
    let mut has_seen_stuck = false;
    let mut has_seen_terminal_clean = false;
    let mut has_seen_terminal_forced = false;

    while let Some(state) = queue.pop_front() {
        assert_state_invariants(&state);
        match state.phase {
            super::super::AttemptLifecyclePhase::Running => has_seen_running = true,
            super::super::AttemptLifecyclePhase::Terminating { .. } => has_seen_terminating = true,
            super::super::AttemptLifecyclePhase::FinalizerStuck { .. } => has_seen_stuck = true,
            super::super::AttemptLifecyclePhase::Terminal {
                force_cleared: false,
                ..
            } => has_seen_terminal_clean = true,
            super::super::AttemptLifecyclePhase::Terminal {
                force_cleared: true,
                ..
            } => has_seen_terminal_forced = true,
        }
        verify_idempotency(&state);

        for cmd in build_commands() {
            total_transitions += 1;
            if let Ok((next, _effects)) = super::super::step_finalizers(&state, cmd) {
                assert_state_invariants(&next);
                if state.phase.is_terminal() {
                    assert!(next.phase.is_terminal());
                    assert_eq!(next, state);
                }
                if visited.len() < 1_024 && visited.insert(next.clone()) {
                    queue.push_back(next);
                }
            }
        }
    }

    assert!(has_seen_running);
    assert!(has_seen_terminating);
    assert!(has_seen_stuck);
    assert!(has_seen_terminal_clean);
    assert!(has_seen_terminal_forced);
    assert_eq!((visited.len(), total_transitions), (385, 4_235));
}
