use alloc::string::ToString;

const REPLAY_ATTEMPT_DOMAIN: &[u8] = b"kiln.fleet.replay.attempt.v1";

/// Restart recovery evidence for an in-flight replay reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MutationRecoveryOutcome {
    /// Shell proved the protected mutation never started.
    NotStarted,
    /// Shell observed the exact terminal outcome bytes.
    Completed { outcome_bytes: alloc::vec::Vec<u8> },
    /// Shell cannot prove whether the mutation ran or completed.
    Unknown,
}

// r[impl kiln.eco.core.authority.replay]
/// Convert explicit restart evidence for a reserved replay slot into a terminal
/// compare-and-swap transition command via `replay_ledger_core::plan_recovery`.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] if `attempt_id` is invalid (`400`), does not own
/// the reservation (`403`), the record is no longer reserved (`409`), or the version
/// counter is exhausted (`409`).
pub fn plan_mutation_replay_recovery(
    record: replay_ledger_core::ReplayRecord,
    attempt_id: &str,
    outcome: &MutationRecoveryOutcome,
    current_rv: u64,
) -> Result<replay_ledger_core::CompareAndSwapCommand, super::AdmissionRejection> {
    if !crate::support::bounded_line(attempt_id, super::MAX_REPLAY_FIELD_BYTES) {
        return Err(super::reject_bad_input("attempt_id", current_rv));
    }
    let attempt = replay_ledger_core::AttemptIdentity::new(super::framed_blake3_digest(
        REPLAY_ATTEMPT_DOMAIN,
        &[attempt_id.as_bytes()],
        current_rv,
    )?)
    .map_err(|err| super::ledger::map_replay_admission_error(err, current_rv))?;

    let effect_obs = match outcome {
        MutationRecoveryOutcome::NotStarted => replay_ledger_core::EffectObservation::NotStarted,
        MutationRecoveryOutcome::Completed { outcome_bytes } => {
            let digest = super::ledger::derive_mutation_outcome_digest(outcome_bytes, current_rv)?;
            replay_ledger_core::EffectObservation::Completed(digest)
        }
        MutationRecoveryOutcome::Unknown => replay_ledger_core::EffectObservation::Unknown,
    };

    replay_ledger_core::plan_recovery(record, attempt, effect_obs).map_err(|err| match err {
        replay_ledger_core::TransitionError::ForeignAttempt => super::AdmissionRejection {
            code: "fleet_replay_foreign_attempt".to_string(),
            http_status: 403,
            message: alloc::format!("attempt {attempt_id} does not own the replay reservation"),
            current_resource_version: current_rv,
        },
        replay_ledger_core::TransitionError::NotReserved => super::AdmissionRejection {
            code: "fleet_replay_not_reserved".to_string(),
            http_status: 409,
            message: "replay record is no longer in Reserved state".to_string(),
            current_resource_version: current_rv,
        },
        replay_ledger_core::TransitionError::VersionExhausted => super::AdmissionRejection {
            code: "fleet_replay_version_exhausted".to_string(),
            http_status: 409,
            message: "replay record version counter exhausted".to_string(),
            current_resource_version: current_rv,
        },
    })
}
