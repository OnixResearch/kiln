use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::ToString;
use alloc::vec;

use super::*;

#[test]
fn canonical_key_strings_match_specification() {
    assert_eq!(
        FinalizerKey::WorktreePruned.as_str(),
        "kiln.worktree/pruned"
    );
    assert_eq!(FinalizerKey::ClaimReleased.as_str(), "kiln.claim/released");
    assert_eq!(
        FinalizerKey::HerdrPaneClosed.as_str(),
        "kiln.herdr/pane-closed"
    );
    assert_eq!(FinalizerKey::GuestStopped.as_str(), "kiln.guest/stopped");
    assert_eq!(
        FinalizerKey::ArtifactFlushed.as_str(),
        "kiln.artifact/flushed"
    );
    assert_eq!(FinalizerKey::ALL.len(), 5);
}

#[test]
fn empty_finalizers_finish_directly_to_terminal() -> Result<(), FinalizerError> {
    let state = FinalizerState::new();
    let (next, effects) = step_finalizers(
        &state,
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Succeeded,
            now_ms: 1_000,
        },
    )?;

    assert!(effects.is_empty());
    assert_eq!(
        next.phase,
        AttemptLifecyclePhase::Terminal {
            outcome: TargetOutcome::Succeeded,
            completed_ms: 1_000,
            force_cleared: false,
        }
    );
    assert!(next.phase.is_terminal());
    assert!(next.pending.is_empty());
    assert!(next.force_clear_audit.is_none());
    Ok(())
}

// r[verify kiln.fleet.finalizers.gate]
// r[verify kiln.fleet.finalizers.hold]
#[test]
fn holds_in_terminating_until_all_attached_finalizers_complete() -> Result<(), FinalizerError> {
    let s0 = FinalizerState::new();
    let (s1, eff1) = step_finalizers(
        &s0,
        FinalizerCommand::Attach {
            key: FinalizerKey::ClaimReleased,
        },
    )?;
    assert!(eff1.is_empty());

    let (s2, eff2) = step_finalizers(
        &s1,
        FinalizerCommand::Attach {
            key: FinalizerKey::WorktreePruned,
        },
    )?;
    assert!(eff2.is_empty());

    let (s3, eff3) = step_finalizers(
        &s2,
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Succeeded,
            now_ms: 2_000,
        },
    )?;
    assert_eq!(
        s3.phase,
        AttemptLifecyclePhase::Terminating {
            target: TargetOutcome::Succeeded,
            started_ms: 2_000,
        }
    );
    assert_eq!(
        eff3,
        vec![
            FinalizerEffect::RunFinalizer {
                key: FinalizerKey::WorktreePruned,
                attempt: 1,
                not_before_ms: 2_000,
            },
            FinalizerEffect::RunFinalizer {
                key: FinalizerKey::ClaimReleased,
                attempt: 1,
                not_before_ms: 2_000,
            },
        ]
    );

    let (s4, eff4) = step_finalizers(
        &s3,
        FinalizerCommand::Complete {
            key: FinalizerKey::ClaimReleased,
            now_ms: 2_500,
        },
    )?;
    assert!(eff4.is_empty());
    assert_eq!(
        s4.phase,
        AttemptLifecyclePhase::Terminating {
            target: TargetOutcome::Succeeded,
            started_ms: 2_000,
        }
    );
    assert_eq!(s4.pending.len(), 1);
    assert!(s4.pending.contains(&FinalizerKey::WorktreePruned));

    let (s5, eff5) = step_finalizers(
        &s4,
        FinalizerCommand::Complete {
            key: FinalizerKey::WorktreePruned,
            now_ms: 3_000,
        },
    )?;
    assert!(eff5.is_empty());
    assert!(s5.pending.is_empty());
    assert_eq!(
        s5.phase,
        AttemptLifecyclePhase::Terminal {
            outcome: TargetOutcome::Succeeded,
            completed_ms: 3_000,
            force_cleared: false,
        }
    );
    Ok(())
}

// r[verify kiln.fleet.finalizers.retry]
// r[verify kiln.fleet.finalizers.stuck]
#[test]
fn bounded_retries_emit_backoff_and_transition_to_stuck() -> Result<(), FinalizerError> {
    assert_eq!(retry_delay_ms(1), 5_000);
    assert_eq!(retry_delay_ms(2), 10_000);
    assert_eq!(retry_delay_ms(3), 20_000);
    assert_eq!(retry_delay_ms(4), 40_000);
    assert_eq!(retry_delay_ms(5), 60_000);
    assert_eq!(retry_delay_ms(10), MAX_FINALIZER_RETRY_DELAY_MS);

    let s0 = FinalizerState::new();
    let (s1, _) = step_finalizers(
        &s0,
        FinalizerCommand::Attach {
            key: FinalizerKey::WorktreePruned,
        },
    )?;
    let (s2, _) = step_finalizers(
        &s1,
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Failed,
            now_ms: 10_000,
        },
    )?;

    let (s3, eff3) = step_finalizers(
        &s2,
        FinalizerCommand::FailAttempt {
            key: FinalizerKey::WorktreePruned,
            error: "dirty tree".to_string(),
            now_ms: 10_100,
        },
    )?;
    assert_eq!(
        eff3,
        vec![FinalizerEffect::RunFinalizer {
            key: FinalizerKey::WorktreePruned,
            attempt: 2,
            not_before_ms: 15_100,
        }]
    );
    assert_eq!(s3.attempts.get(&FinalizerKey::WorktreePruned), Some(&1));

    let (s4, eff4) = step_finalizers(
        &s3,
        FinalizerCommand::FailAttempt {
            key: FinalizerKey::WorktreePruned,
            error: "lock busy".to_string(),
            now_ms: 15_200,
        },
    )?;
    assert_eq!(
        eff4,
        vec![FinalizerEffect::RunFinalizer {
            key: FinalizerKey::WorktreePruned,
            attempt: 3,
            not_before_ms: 25_200,
        }]
    );
    assert_eq!(s4.attempts.get(&FinalizerKey::WorktreePruned), Some(&2));

    let (s5, eff5) = step_finalizers(
        &s4,
        FinalizerCommand::FailAttempt {
            key: FinalizerKey::WorktreePruned,
            error: "untracked artifacts".to_string(),
            now_ms: 25_300,
        },
    )?;
    assert_eq!(
        eff5,
        vec![FinalizerEffect::EmitStuckAlert {
            key: FinalizerKey::WorktreePruned,
            last_error: "untracked artifacts".to_string(),
        }]
    );
    assert_eq!(
        s5.attempts.get(&FinalizerKey::WorktreePruned),
        Some(&MAX_FINALIZER_ATTEMPTS)
    );
    assert!(s5.pending.contains(&FinalizerKey::WorktreePruned));
    assert_eq!(
        s5.phase,
        AttemptLifecyclePhase::FinalizerStuck {
            target: TargetOutcome::Failed,
            stuck_key: FinalizerKey::WorktreePruned,
            last_error: "untracked artifacts".to_string(),
        }
    );
    Ok(())
}

#[test]
fn force_clear_resumes_terminating_when_other_finalizers_remain_and_audits_terminal()
-> Result<(), FinalizerError> {
    let s0 = FinalizerState::new();
    let (s1, _) = step_finalizers(
        &s0,
        FinalizerCommand::Attach {
            key: FinalizerKey::WorktreePruned,
        },
    )?;
    let (s2, _) = step_finalizers(
        &s1,
        FinalizerCommand::Attach {
            key: FinalizerKey::GuestStopped,
        },
    )?;
    let (mut state, _) = step_finalizers(
        &s2,
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Cancelled,
            now_ms: 1_000,
        },
    )?;

    for i in 0..MAX_FINALIZER_ATTEMPTS {
        let (next, _) = step_finalizers(
            &state,
            FinalizerCommand::FailAttempt {
                key: FinalizerKey::GuestStopped,
                error: "vm unresponsive".to_string(),
                now_ms: 2_000 + u64::from(i) * 10_000,
            },
        )?;
        state = next;
    }
    assert!(matches!(
        state.phase,
        AttemptLifecyclePhase::FinalizerStuck {
            stuck_key: FinalizerKey::GuestStopped,
            ..
        }
    ));

    let (after_clear, eff_clear) = step_finalizers(
        &state,
        FinalizerCommand::OperatorForceClear {
            key: FinalizerKey::GuestStopped,
            operator: "britton".to_string(),
            reason: "host rebooted".to_string(),
            now_ms: 40_000,
        },
    )?;
    assert_eq!(
        eff_clear,
        vec![FinalizerEffect::RecordForceClear {
            key: FinalizerKey::GuestStopped,
            operator: "britton".to_string(),
            reason: "host rebooted".to_string(),
        }]
    );
    assert_eq!(
        after_clear.phase,
        AttemptLifecyclePhase::Terminating {
            target: TargetOutcome::Cancelled,
            started_ms: 40_000,
        }
    );
    assert!(after_clear.pending.contains(&FinalizerKey::WorktreePruned));
    assert!(!after_clear.pending.contains(&FinalizerKey::GuestStopped));
    assert!(after_clear.force_clear_audit.is_some());

    let (terminal, eff_done) = step_finalizers(
        &after_clear,
        FinalizerCommand::Complete {
            key: FinalizerKey::WorktreePruned,
            now_ms: 41_000,
        },
    )?;
    assert!(eff_done.is_empty());
    assert_eq!(
        terminal.phase,
        AttemptLifecyclePhase::Terminal {
            outcome: TargetOutcome::Cancelled,
            completed_ms: 41_000,
            force_cleared: true,
        }
    );
    Ok(())
}

#[test]
fn replays_of_attach_request_finish_and_complete_are_idempotent() -> Result<(), FinalizerError> {
    let s0 = FinalizerState::new();
    let (s1, _) = step_finalizers(
        &s0,
        FinalizerCommand::Attach {
            key: FinalizerKey::HerdrPaneClosed,
        },
    )?;
    let (s1_replay, eff_attach) = step_finalizers(
        &s1,
        FinalizerCommand::Attach {
            key: FinalizerKey::HerdrPaneClosed,
        },
    )?;
    assert_eq!(s1_replay, s1);
    assert!(eff_attach.is_empty());

    let (s2, _) = step_finalizers(
        &s1,
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Succeeded,
            now_ms: 500,
        },
    )?;
    let (s2_replay, eff_finish) = step_finalizers(
        &s2,
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Cancelled,
            now_ms: 999,
        },
    )?;
    assert_eq!(s2_replay, s2);
    assert!(eff_finish.is_empty());

    let (s3, _) = step_finalizers(
        &s2,
        FinalizerCommand::Complete {
            key: FinalizerKey::HerdrPaneClosed,
            now_ms: 600,
        },
    )?;
    let (s3_replay, eff_complete) = step_finalizers(
        &s3,
        FinalizerCommand::Complete {
            key: FinalizerKey::HerdrPaneClosed,
            now_ms: 700,
        },
    )?;
    assert_eq!(s3_replay, s3);
    assert!(eff_complete.is_empty());
    Ok(())
}

#[test]
fn negative_invalid_phases_and_inputs_are_rejected() -> Result<(), FinalizerError> {
    let running = FinalizerState::new();
    assert_eq!(
        step_finalizers(
            &running,
            FinalizerCommand::Complete {
                key: FinalizerKey::ClaimReleased,
                now_ms: 100,
            },
        ),
        Err(FinalizerError::InvalidPhaseForComplete)
    );
    assert_eq!(
        step_finalizers(
            &running,
            FinalizerCommand::FailAttempt {
                key: FinalizerKey::ClaimReleased,
                error: "err".to_string(),
                now_ms: 100,
            },
        ),
        Err(FinalizerError::InvalidPhaseForFailAttempt)
    );
    assert_eq!(
        step_finalizers(
            &running,
            FinalizerCommand::OperatorForceClear {
                key: FinalizerKey::ClaimReleased,
                operator: "op".to_string(),
                reason: "why".to_string(),
                now_ms: 100,
            },
        ),
        Err(FinalizerError::InvalidPhaseForForceClear)
    );

    let (s1, _) = step_finalizers(
        &running,
        FinalizerCommand::Attach {
            key: FinalizerKey::ClaimReleased,
        },
    )?;
    let (terminating, _) = step_finalizers(
        &s1,
        FinalizerCommand::RequestFinish {
            target: TargetOutcome::Succeeded,
            now_ms: 200,
        },
    )?;

    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::Attach {
                key: FinalizerKey::WorktreePruned,
            },
        ),
        Err(FinalizerError::InvalidPhaseForAttach)
    );
    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::FailAttempt {
                key: FinalizerKey::WorktreePruned,
                error: "not attached".to_string(),
                now_ms: 300,
            },
        ),
        Err(FinalizerError::FinalizerNotPending {
            key: FinalizerKey::WorktreePruned,
        })
    );
    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::FailAttempt {
                key: FinalizerKey::ClaimReleased,
                error: "bad\nline".to_string(),
                now_ms: 300,
            },
        ),
        Err(FinalizerError::InvalidErrorMessage)
    );

    // Operator / reason validation on force-clear.
    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::OperatorForceClear {
                key: FinalizerKey::ClaimReleased,
                operator: "".to_string(),
                reason: "valid reason".to_string(),
                now_ms: 300,
            },
        ),
        Err(FinalizerError::InvalidForceClearOperator)
    );
    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::OperatorForceClear {
                key: FinalizerKey::ClaimReleased,
                operator: "op\t1".to_string(),
                reason: "valid reason".to_string(),
                now_ms: 300,
            },
        ),
        Err(FinalizerError::InvalidForceClearOperator)
    );
    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::OperatorForceClear {
                key: FinalizerKey::ClaimReleased,
                operator: "alice".to_string(),
                reason: "   ".to_string(),
                now_ms: 300,
            },
        ),
        Err(FinalizerError::InvalidForceClearReason)
    );
    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::OperatorForceClear {
                key: FinalizerKey::ClaimReleased,
                operator: "alice".to_string(),
                reason: "x".repeat(MAX_FORCE_CLEAR_REASON_BYTES + 1),
                now_ms: 300,
            },
        ),
        Err(FinalizerError::InvalidForceClearReason)
    );
    assert_eq!(
        step_finalizers(
            &terminating,
            FinalizerCommand::OperatorForceClear {
                key: FinalizerKey::ArtifactFlushed,
                operator: "alice".to_string(),
                reason: "not pending".to_string(),
                now_ms: 300,
            },
        ),
        Err(FinalizerError::FinalizerNotPending {
            key: FinalizerKey::ArtifactFlushed,
        })
    );

    let (terminal, _) = step_finalizers(
        &terminating,
        FinalizerCommand::OperatorForceClear {
            key: FinalizerKey::ClaimReleased,
            operator: "alice".to_string(),
            reason: "manual release".to_string(),
            now_ms: 400,
        },
    )?;
    assert_eq!(
        step_finalizers(
            &terminal,
            FinalizerCommand::Attach {
                key: FinalizerKey::WorktreePruned,
            },
        ),
        Err(FinalizerError::InvalidPhaseForAttach)
    );
    assert_eq!(
        step_finalizers(
            &terminal,
            FinalizerCommand::OperatorForceClear {
                key: FinalizerKey::ClaimReleased,
                operator: "alice".to_string(),
                reason: "already done".to_string(),
                now_ms: 500,
            },
        ),
        Err(FinalizerError::InvalidPhaseForForceClear)
    );
    Ok(())
}

#[test]
fn serde_roundtrip_preserves_state() -> Result<(), serde_json::Error> {
    let mut state = FinalizerState::new();
    state.pending.insert(FinalizerKey::WorktreePruned);
    state.attempts.insert(FinalizerKey::WorktreePruned, 2);
    state.phase = AttemptLifecyclePhase::FinalizerStuck {
        target: TargetOutcome::Failed,
        stuck_key: FinalizerKey::WorktreePruned,
        last_error: "disk full".to_string(),
    };
    state.force_clear_audit = Some(ForceClearAudit {
        key: FinalizerKey::ClaimReleased,
        operator: "britton".to_string(),
        reason: "lease expired".to_string(),
        cleared_ms: 9_999,
    });

    let encoded = serde_json::to_string(&state)?;
    let decoded: FinalizerState = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, state);
    Ok(())
}

fn assert_state_invariants(state: &FinalizerState) {
    // F1 (No Silent Leak): Never in Terminal with non-empty pending, and
    // force_cleared == true iff force_clear_audit.is_some().
    match &state.phase {
        AttemptLifecyclePhase::Running => {}
        AttemptLifecyclePhase::Terminating { .. } => {
            assert!(
                !state.pending.is_empty(),
                "Terminating state must have at least one pending finalizer"
            );
        }
        AttemptLifecyclePhase::FinalizerStuck { stuck_key, .. } => {
            assert!(
                state.pending.contains(stuck_key),
                "FinalizerStuck must keep stuck_key in pending"
            );
        }
        AttemptLifecyclePhase::Terminal { force_cleared, .. } => {
            assert!(
                state.pending.is_empty(),
                "F1 violated: Terminal reached with pending finalizers: {:?}",
                state.pending
            );
            assert_eq!(
                *force_cleared,
                state.force_clear_audit.is_some(),
                "F1 violated: force_cleared ({force_cleared}) must match force_clear_audit presence"
            );
        }
    }

    // F3 (Bounded Retries): attempts[k] <= MAX_FINALIZER_ATTEMPTS always.
    for (&key, &count) in &state.attempts {
        assert!(
            count <= MAX_FINALIZER_ATTEMPTS,
            "F3 violated: attempts[{key:?}] = {count} > {MAX_FINALIZER_ATTEMPTS}"
        );
    }
}

#[test]
fn finalizer_state_machine_invariants_hold_under_exhaustive_bfs() {
    const KEYS: [FinalizerKey; 2] = [FinalizerKey::WorktreePruned, FinalizerKey::ClaimReleased];
    const OUTCOMES: [TargetOutcome; 3] = [
        TargetOutcome::Succeeded,
        TargetOutcome::Failed,
        TargetOutcome::Cancelled,
    ];
    const CANONICAL_MS: u64 = 1_000;

    let initial = FinalizerState::new();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(initial.clone());
    queue.push_back(initial);

    let mut total_transitions: usize = 0;
    let mut saw_running = false;
    let mut saw_terminating = false;
    let mut saw_stuck = false;
    let mut saw_terminal_clean = false;
    let mut saw_terminal_forced = false;

    while let Some(state) = queue.pop_front() {
        assert_state_invariants(&state);
        match state.phase {
            AttemptLifecyclePhase::Running => saw_running = true,
            AttemptLifecyclePhase::Terminating { .. } => saw_terminating = true,
            AttemptLifecyclePhase::FinalizerStuck { .. } => saw_stuck = true,
            AttemptLifecyclePhase::Terminal {
                force_cleared: false,
                ..
            } => saw_terminal_clean = true,
            AttemptLifecyclePhase::Terminal {
                force_cleared: true,
                ..
            } => saw_terminal_forced = true,
        }

        // F2 (Idempotency): Replaying Attach(k) or Complete(k) after a successful
        // step leaves state identical with zero duplicate effects.
        for key in KEYS {
            if let Ok((after_attach, _)) = step_finalizers(&state, FinalizerCommand::Attach { key })
            {
                let replay = step_finalizers(&after_attach, FinalizerCommand::Attach { key });
                assert_eq!(
                    replay,
                    Ok((after_attach, Vec::new())),
                    "F2 violated on Attach({key:?}) replay"
                );
            }

            if let Ok((after_complete, _)) = step_finalizers(
                &state,
                FinalizerCommand::Complete {
                    key,
                    now_ms: CANONICAL_MS,
                },
            ) {
                let replay = step_finalizers(
                    &after_complete,
                    FinalizerCommand::Complete {
                        key,
                        now_ms: CANONICAL_MS,
                    },
                );
                assert_eq!(
                    replay,
                    Ok((after_complete, Vec::new())),
                    "F2 violated on Complete({key:?}) replay"
                );
            }
        }

        let mut commands = alloc::vec::Vec::new();
        for key in KEYS {
            commands.push(FinalizerCommand::Attach { key });
            commands.push(FinalizerCommand::Complete {
                key,
                now_ms: CANONICAL_MS,
            });
            commands.push(FinalizerCommand::FailAttempt {
                key,
                error: "transient".to_string(),
                now_ms: CANONICAL_MS,
            });
            commands.push(FinalizerCommand::OperatorForceClear {
                key,
                operator: "op".to_string(),
                reason: "override".to_string(),
                now_ms: CANONICAL_MS,
            });
        }
        for target in OUTCOMES {
            commands.push(FinalizerCommand::RequestFinish {
                target,
                now_ms: CANONICAL_MS,
            });
        }

        for cmd in commands {
            total_transitions += 1;
            if let Ok((next, _effects)) = step_finalizers(&state, cmd) {
                assert_state_invariants(&next);

                // F4 (Terminal Monotonicity): Once Terminal, no command can revert
                // phase to Running/Terminating/FinalizerStuck or alter terminal state.
                if state.phase.is_terminal() {
                    assert!(
                        next.phase.is_terminal(),
                        "F4 violated: Terminal reverted to {:?}",
                        next.phase
                    );
                    assert_eq!(
                        next, state,
                        "F4 violated: Terminal state mutated by command"
                    );
                }

                if visited.insert(next.clone()) {
                    queue.push_back(next);
                }
            }
        }
    }

    assert!(saw_running);
    assert!(saw_terminating);
    assert!(saw_stuck);
    assert!(saw_terminal_clean);
    assert!(saw_terminal_forced);
    assert_eq!((visited.len(), total_transitions), (385, 4_235));
}
