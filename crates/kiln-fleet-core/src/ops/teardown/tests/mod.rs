mod explore;
mod negative;

use alloc::string::ToString;

#[test]
fn canonical_key_strings_match_specification() {
    assert_eq!(
        super::FinalizerKey::WorktreePruned.as_str(),
        "kiln.worktree/pruned"
    );
    assert_eq!(
        super::FinalizerKey::ClaimReleased.as_str(),
        "kiln.claim/released"
    );
    assert_eq!(
        super::FinalizerKey::HerdrPaneClosed.as_str(),
        "kiln.herdr/pane-closed"
    );
    assert_eq!(
        super::FinalizerKey::GuestStopped.as_str(),
        "kiln.guest/stopped"
    );
    assert_eq!(
        super::FinalizerKey::ArtifactFlushed.as_str(),
        "kiln.artifact/flushed"
    );
    assert_eq!(super::FinalizerKey::ALL.len(), 5);
}

#[test]
fn empty_finalizers_finish_directly_to_terminal() -> Result<(), super::FinalizerError> {
    let state = super::FinalizerState::new();
    let (next, effects) = super::step_finalizers(
        &state,
        super::FinalizerCommand::RequestFinish {
            target: super::TargetOutcome::Succeeded,
            now_ms: 1_000,
        },
    )?;

    assert!(effects.is_empty());
    assert_eq!(
        next.phase,
        super::AttemptLifecyclePhase::Terminal {
            outcome: super::TargetOutcome::Succeeded,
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
fn holds_in_terminating_until_all_attached_finalizers_complete() -> Result<(), super::FinalizerError>
{
    let (s1, eff1) = super::step_finalizers(
        &super::FinalizerState::new(),
        super::FinalizerCommand::Attach {
            key: super::FinalizerKey::ClaimReleased,
        },
    )?;
    assert!(eff1.is_empty());
    let (s2, eff2) = super::step_finalizers(
        &s1,
        super::FinalizerCommand::Attach {
            key: super::FinalizerKey::WorktreePruned,
        },
    )?;
    assert!(eff2.is_empty());

    let (s3, eff3) = super::step_finalizers(
        &s2,
        super::FinalizerCommand::RequestFinish {
            target: super::TargetOutcome::Succeeded,
            now_ms: 2_000,
        },
    )?;
    assert_eq!(
        eff3,
        alloc::vec![
            super::FinalizerEffect::RunFinalizer {
                key: super::FinalizerKey::WorktreePruned,
                attempt: 1,
                not_before_ms: 2_000,
            },
            super::FinalizerEffect::RunFinalizer {
                key: super::FinalizerKey::ClaimReleased,
                attempt: 1,
                not_before_ms: 2_000,
            },
        ]
    );

    let (s4, eff4) = super::step_finalizers(
        &s3,
        super::FinalizerCommand::Complete {
            key: super::FinalizerKey::ClaimReleased,
            now_ms: 2_500,
        },
    )?;
    assert!(eff4.is_empty());
    assert_eq!(s4.pending.len(), 1);
    assert!(s4.pending.contains(&super::FinalizerKey::WorktreePruned));

    let (s5, eff5) = super::step_finalizers(
        &s4,
        super::FinalizerCommand::Complete {
            key: super::FinalizerKey::WorktreePruned,
            now_ms: 3_000,
        },
    )?;
    assert!(eff5.is_empty());
    assert!(s5.pending.is_empty());
    assert_eq!(
        s5.phase,
        super::AttemptLifecyclePhase::Terminal {
            outcome: super::TargetOutcome::Succeeded,
            completed_ms: 3_000,
            force_cleared: false,
        }
    );
    Ok(())
}

fn fail_step(
    state: &super::FinalizerState,
    key: super::FinalizerKey,
    error: &str,
    now_ms: u64,
) -> Result<
    (
        super::FinalizerState,
        alloc::vec::Vec<super::FinalizerEffect>,
    ),
    super::FinalizerError,
> {
    super::step_finalizers(
        state,
        super::FinalizerCommand::FailAttempt {
            key,
            error: error.to_string(),
            now_ms,
        },
    )
}

// r[verify kiln.fleet.finalizers.retry]
// r[verify kiln.fleet.finalizers.stuck]
#[test]
fn bounded_retries_emit_backoff_and_transition_to_stuck() -> Result<(), super::FinalizerError> {
    for (attempt, expected) in [
        (1, 5_000),
        (2, 10_000),
        (3, 20_000),
        (4, 40_000),
        (5, 60_000),
        (10, super::MAX_FINALIZER_RETRY_DELAY_MS),
    ] {
        assert_eq!(super::retry_delay_ms(attempt), expected);
    }
    let key = super::FinalizerKey::WorktreePruned;
    let (s1, _) = super::step_finalizers(
        &super::FinalizerState::new(),
        super::FinalizerCommand::Attach { key },
    )?;
    let (s2, _) = super::step_finalizers(
        &s1,
        super::FinalizerCommand::RequestFinish {
            target: super::TargetOutcome::Failed,
            now_ms: 10_000,
        },
    )?;
    let (s3, eff3) = fail_step(&s2, key, "dirty tree", 10_100)?;
    assert_eq!(
        eff3,
        alloc::vec![super::FinalizerEffect::RunFinalizer {
            key,
            attempt: 2,
            not_before_ms: 15_100
        }]
    );
    let (s4, eff4) = fail_step(&s3, key, "lock busy", 15_200)?;
    assert_eq!(
        eff4,
        alloc::vec![super::FinalizerEffect::RunFinalizer {
            key,
            attempt: 3,
            not_before_ms: 25_200
        }]
    );
    let (s5, eff5) = fail_step(&s4, key, "untracked artifacts", 25_300)?;
    assert_eq!(
        eff5,
        alloc::vec![super::FinalizerEffect::EmitStuckAlert {
            key,
            last_error: "untracked artifacts".to_string()
        }]
    );
    assert_eq!(
        s5.phase,
        super::AttemptLifecyclePhase::FinalizerStuck {
            target: super::TargetOutcome::Failed,
            stuck_key: key,
            last_error: "untracked artifacts".to_string(),
        }
    );
    Ok(())
}

#[test]
fn force_clear_resumes_terminating_and_audits_terminal() -> Result<(), super::FinalizerError> {
    let (s1, _) = super::step_finalizers(
        &super::FinalizerState::new(),
        super::FinalizerCommand::Attach {
            key: super::FinalizerKey::WorktreePruned,
        },
    )?;
    let (s2, _) = super::step_finalizers(
        &s1,
        super::FinalizerCommand::Attach {
            key: super::FinalizerKey::GuestStopped,
        },
    )?;
    let (mut state, _) = super::step_finalizers(
        &s2,
        super::FinalizerCommand::RequestFinish {
            target: super::TargetOutcome::Cancelled,
            now_ms: 1_000,
        },
    )?;
    for i in 0..super::MAX_FINALIZER_ATTEMPTS {
        let (next, _) = fail_step(
            &state,
            super::FinalizerKey::GuestStopped,
            "vm unresponsive",
            2_000 + u64::from(i) * 10_000,
        )?;
        state = next;
    }
    let (after_clear, eff_clear) = super::step_finalizers(
        &state,
        super::FinalizerCommand::OperatorForceClear {
            key: super::FinalizerKey::GuestStopped,
            operator: "britton".to_string(),
            reason: "host rebooted".to_string(),
            now_ms: 40_000,
        },
    )?;
    assert_eq!(
        eff_clear,
        alloc::vec![super::FinalizerEffect::RecordForceClear {
            key: super::FinalizerKey::GuestStopped,
            operator: "britton".to_string(),
            reason: "host rebooted".to_string()
        }]
    );
    assert!(
        after_clear
            .pending
            .contains(&super::FinalizerKey::WorktreePruned)
    );
    assert!(after_clear.force_clear_audit.is_some());

    let (terminal, eff_done) = super::step_finalizers(
        &after_clear,
        super::FinalizerCommand::Complete {
            key: super::FinalizerKey::WorktreePruned,
            now_ms: 41_000,
        },
    )?;
    assert!(eff_done.is_empty());
    assert_eq!(
        terminal.phase,
        super::AttemptLifecyclePhase::Terminal {
            outcome: super::TargetOutcome::Cancelled,
            completed_ms: 41_000,
            force_cleared: true,
        }
    );
    Ok(())
}
