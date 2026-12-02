use alloc::string::ToString;

#[test]
fn replays_of_attach_request_finish_and_complete_are_idempotent()
-> Result<(), super::super::FinalizerError> {
    let s0 = super::super::FinalizerState::new();
    let (s1, _) = super::super::step_finalizers(
        &s0,
        super::super::FinalizerCommand::Attach {
            key: super::super::FinalizerKey::HerdrPaneClosed,
        },
    )?;
    let (s1_replay, eff_attach) = super::super::step_finalizers(
        &s1,
        super::super::FinalizerCommand::Attach {
            key: super::super::FinalizerKey::HerdrPaneClosed,
        },
    )?;
    assert_eq!(s1_replay, s1);
    assert!(eff_attach.is_empty());

    let (s2, _) = super::super::step_finalizers(
        &s1,
        super::super::FinalizerCommand::RequestFinish {
            target: super::super::TargetOutcome::Succeeded,
            now_ms: 500,
        },
    )?;
    let (s2_replay, eff_finish) = super::super::step_finalizers(
        &s2,
        super::super::FinalizerCommand::RequestFinish {
            target: super::super::TargetOutcome::Cancelled,
            now_ms: 999,
        },
    )?;
    assert_eq!(s2_replay, s2);
    assert!(eff_finish.is_empty());

    let (s3, _) = super::super::step_finalizers(
        &s2,
        super::super::FinalizerCommand::Complete {
            key: super::super::FinalizerKey::HerdrPaneClosed,
            now_ms: 600,
        },
    )?;
    let (s3_replay, eff_complete) = super::super::step_finalizers(
        &s3,
        super::super::FinalizerCommand::Complete {
            key: super::super::FinalizerKey::HerdrPaneClosed,
            now_ms: 700,
        },
    )?;
    assert_eq!(s3_replay, s3);
    assert!(eff_complete.is_empty());
    Ok(())
}

fn force_clear_cmd(
    key: super::super::FinalizerKey,
    operator: &str,
    reason: &str,
    now_ms: u64,
) -> super::super::FinalizerCommand {
    super::super::FinalizerCommand::OperatorForceClear {
        key,
        operator: operator.to_string(),
        reason: reason.to_string(),
        now_ms,
    }
}

#[test]
fn rejects_invalid_phases_in_running_and_terminating() -> Result<(), super::super::FinalizerError> {
    let running = super::super::FinalizerState::new();
    let key = super::super::FinalizerKey::ClaimReleased;
    assert_eq!(
        super::super::step_finalizers(
            &running,
            super::super::FinalizerCommand::Complete { key, now_ms: 100 }
        ),
        Err(super::super::FinalizerError::InvalidPhaseForComplete)
    );
    assert_eq!(
        super::super::step_finalizers(
            &running,
            super::super::FinalizerCommand::FailAttempt {
                key,
                error: "err".to_string(),
                now_ms: 100
            }
        ),
        Err(super::super::FinalizerError::InvalidPhaseForFailAttempt)
    );
    assert_eq!(
        super::super::step_finalizers(&running, force_clear_cmd(key, "op", "why", 100)),
        Err(super::super::FinalizerError::InvalidPhaseForForceClear)
    );
    let (s1, _) =
        super::super::step_finalizers(&running, super::super::FinalizerCommand::Attach { key })?;
    let (terminating, _) = super::super::step_finalizers(
        &s1,
        super::super::FinalizerCommand::RequestFinish {
            target: super::super::TargetOutcome::Succeeded,
            now_ms: 200,
        },
    )?;
    assert_eq!(
        super::super::step_finalizers(
            &terminating,
            super::super::FinalizerCommand::Attach {
                key: super::super::FinalizerKey::WorktreePruned
            }
        ),
        Err(super::super::FinalizerError::InvalidPhaseForAttach)
    );
    assert_eq!(
        super::super::step_finalizers(
            &terminating,
            super::super::FinalizerCommand::FailAttempt {
                key: super::super::FinalizerKey::WorktreePruned,
                error: "not attached".to_string(),
                now_ms: 300
            }
        ),
        Err(super::super::FinalizerError::FinalizerNotPending {
            key: super::super::FinalizerKey::WorktreePruned
        })
    );
    assert_eq!(
        super::super::step_finalizers(
            &terminating,
            super::super::FinalizerCommand::FailAttempt {
                key,
                error: "bad\nline".to_string(),
                now_ms: 300
            }
        ),
        Err(super::super::FinalizerError::InvalidErrorMessage)
    );
    Ok(())
}

fn assert_bad_force_clear_inputs(
    terminating: &super::super::FinalizerState,
    key: super::super::FinalizerKey,
) {
    let long_reason = "x".repeat(super::super::MAX_FORCE_CLEAR_REASON_BYTES + 1);
    for (op, reason, expected) in [
        (
            "",
            "valid reason",
            super::super::FinalizerError::InvalidForceClearOperator,
        ),
        (
            "op\t1",
            "valid reason",
            super::super::FinalizerError::InvalidForceClearOperator,
        ),
        (
            "alice",
            "   ",
            super::super::FinalizerError::InvalidForceClearReason,
        ),
        (
            "alice",
            long_reason.as_str(),
            super::super::FinalizerError::InvalidForceClearReason,
        ),
    ] {
        assert_eq!(
            super::super::step_finalizers(terminating, force_clear_cmd(key, op, reason, 300)),
            Err(expected)
        );
    }
}

#[test]
fn rejects_invalid_force_clear_inputs_and_terminal_mutations()
-> Result<(), super::super::FinalizerError> {
    let key = super::super::FinalizerKey::ClaimReleased;
    let (s1, _) = super::super::step_finalizers(
        &super::super::FinalizerState::new(),
        super::super::FinalizerCommand::Attach { key },
    )?;
    let (terminating, _) = super::super::step_finalizers(
        &s1,
        super::super::FinalizerCommand::RequestFinish {
            target: super::super::TargetOutcome::Succeeded,
            now_ms: 200,
        },
    )?;
    assert_bad_force_clear_inputs(&terminating, key);
    assert_eq!(
        super::super::step_finalizers(
            &terminating,
            force_clear_cmd(
                super::super::FinalizerKey::ArtifactFlushed,
                "alice",
                "not pending",
                300
            )
        ),
        Err(super::super::FinalizerError::FinalizerNotPending {
            key: super::super::FinalizerKey::ArtifactFlushed
        })
    );
    let (terminal, _) = super::super::step_finalizers(
        &terminating,
        force_clear_cmd(key, "alice", "manual release", 400),
    )?;
    assert_eq!(
        super::super::step_finalizers(
            &terminal,
            super::super::FinalizerCommand::Attach {
                key: super::super::FinalizerKey::WorktreePruned
            }
        ),
        Err(super::super::FinalizerError::InvalidPhaseForAttach)
    );
    assert_eq!(
        super::super::step_finalizers(
            &terminal,
            force_clear_cmd(key, "alice", "already done", 500)
        ),
        Err(super::super::FinalizerError::InvalidPhaseForForceClear)
    );
    Ok(())
}

#[test]
fn serde_roundtrip_preserves_state() -> Result<(), serde_json::Error> {
    let mut state = super::super::FinalizerState::new();
    state
        .pending
        .insert(super::super::FinalizerKey::WorktreePruned);
    state
        .attempts
        .insert(super::super::FinalizerKey::WorktreePruned, 2);
    state.phase = super::super::AttemptLifecyclePhase::FinalizerStuck {
        target: super::super::TargetOutcome::Failed,
        stuck_key: super::super::FinalizerKey::WorktreePruned,
        last_error: "disk full".to_string(),
    };
    state.force_clear_audit = Some(super::super::ForceClearAudit {
        key: super::super::FinalizerKey::ClaimReleased,
        operator: "britton".to_string(),
        reason: "lease expired".to_string(),
        cleared_ms: 9_999,
    });

    let encoded = serde_json::to_string(&state)?;
    let decoded: super::super::FinalizerState = serde_json::from_str(&encoded)?;
    assert_eq!(decoded, state);
    Ok(())
}
