//! Pure persistence classification and admission transitions.

/// Classify one shell-supplied commit observation.
#[must_use]
pub fn classify_commit(
    binding: super::PersistenceBinding,
    observation: super::CommitObservation,
) -> super::PersistenceDecision {
    match observation {
        super::CommitObservation::Applied(observed) if binding == observed => {
            clear(binding, super::PersistenceState::Published)
        }
        super::CommitObservation::Applied(_) | super::CommitObservation::Inconsistent => {
            quarantined(
                binding,
                super::PersistenceState::Conflicting,
                super::QuarantineReason::Inconsistent,
            )
        }
        super::CommitObservation::NotApplied {
            current_revision,
            current_content_identity,
        } if current_revision == binding.expected_predecessor()
            && current_content_identity == binding.predecessor_content_identity() =>
        {
            clear(binding, super::PersistenceState::NotPublished)
        }
        super::CommitObservation::NotApplied { .. } => quarantined(
            binding,
            super::PersistenceState::Conflicting,
            super::QuarantineReason::Inconsistent,
        ),
        super::CommitObservation::OutcomeUnknown => quarantined(
            binding,
            super::PersistenceState::PublicationUnknown,
            super::QuarantineReason::CommitOutcomeUnknown,
        ),
        super::CommitObservation::RepairReported => quarantined(
            binding,
            super::PersistenceState::PublicationUnknown,
            super::QuarantineReason::RepairReported,
        ),
        super::CommitObservation::Corrupt => quarantined(
            binding,
            super::PersistenceState::PublicationUnknown,
            super::QuarantineReason::Corrupt,
        ),
    }
}

/// Reconcile one quarantined decision against reopened storage facts.
pub fn reconcile_read_back(
    decision: super::PersistenceDecision,
    observation: super::ReadBackObservation,
) -> Result<super::PersistenceDecision, crate::issue::CoreError> {
    if decision.quarantine() == super::QuarantineStatus::Clear {
        return Err(crate::issue::CoreError::PersistenceNotQuarantined);
    }
    debug_assert!(decision.reopen_intent().is_some());
    debug_assert_ne!(decision.quarantine(), super::QuarantineStatus::Clear);
    let binding = decision.binding();
    Ok(match observation {
        super::ReadBackObservation::Reservation(observed) if binding == observed => {
            clear(binding, super::PersistenceState::Published)
        }
        super::ReadBackObservation::Reservation(_) => quarantined(
            binding,
            super::PersistenceState::Conflicting,
            super::QuarantineReason::Inconsistent,
        ),
        super::ReadBackObservation::Prior {
            revision,
            content_identity,
        } if revision == binding.expected_predecessor()
            && content_identity == binding.predecessor_content_identity() =>
        {
            clear(binding, super::PersistenceState::NotPublished)
        }
        super::ReadBackObservation::Prior { .. } => quarantined(
            binding,
            super::PersistenceState::Conflicting,
            super::QuarantineReason::Inconsistent,
        ),
        super::ReadBackObservation::Missing => quarantined(
            binding,
            super::PersistenceState::PublicationUnknown,
            super::QuarantineReason::Missing,
        ),
        super::ReadBackObservation::Corrupt => quarantined(
            binding,
            super::PersistenceState::PublicationUnknown,
            super::QuarantineReason::Corrupt,
        ),
    })
}

/// Admit only the exact active attempt with clear published persistence state.
pub fn admit_published(
    decision: super::PersistenceDecision,
    active: crate::execution::AttemptReservation,
) -> Result<super::PublishedReservation, crate::issue::CoreError> {
    if decision.quarantine() != super::QuarantineStatus::Clear {
        return Err(crate::issue::CoreError::PersistenceQuarantined);
    }
    if decision.state() != super::PersistenceState::Published {
        return Err(crate::issue::CoreError::PersistenceNotPublished);
    }
    let binding = decision.binding();
    let is_exact = binding.plan_identity() == active.plan_identity()
        && binding.operation_identity() == active.operation_identity()
        && binding.attempt_identity() == active.attempt_identity();
    if !is_exact {
        return Err(crate::issue::CoreError::PersistenceBindingMismatch);
    }
    Ok(super::PublishedReservation::new(binding))
}

const fn clear(
    binding: super::PersistenceBinding,
    state: super::PersistenceState,
) -> super::PersistenceDecision {
    super::PersistenceDecision::new(binding, state, super::QuarantineStatus::Clear, None)
}

const fn quarantined(
    binding: super::PersistenceBinding,
    state: super::PersistenceState,
    reason: super::QuarantineReason,
) -> super::PersistenceDecision {
    super::PersistenceDecision::new(
        binding,
        state,
        super::QuarantineStatus::Quarantined(reason),
        Some(super::ReopenIntent::new(binding)),
    )
}
