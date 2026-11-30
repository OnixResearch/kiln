//! Pure revocation snapshot update decisions.

/// Closed snapshot update decision.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDecision {
    /// First snapshot for the source.
    Install(crate::CompareAndSwapCommand),
    /// A strictly newer source generation can replace the stored view.
    Advance(crate::CompareAndSwapCommand),
    /// Exact canonical snapshot already exists.
    ExactDuplicate,
    /// Candidate generation is older than stored state.
    StaleGeneration,
    /// Equal generation carries different canonical content.
    GenerationConflict,
    /// Persistence observation was unavailable.
    StateUnavailable,
    /// Stored version cannot advance.
    VersionExhausted,
}

/// Plan an exact source-bound snapshot update.
#[must_use]
pub fn plan_update(
    candidate: crate::RevocationSnapshot,
    observation: crate::SnapshotObservation,
) -> UpdateDecision {
    match observation {
        crate::SnapshotObservation::Empty => {
            UpdateDecision::Install(crate::CompareAndSwapCommand::create(candidate))
        }
        crate::SnapshotObservation::Unavailable => UpdateDecision::StateUnavailable,
        crate::SnapshotObservation::Present(current) => classify_present(candidate, &current),
    }
}

#[allow(
    unknown_lints,
    missing_const_fn,
    reason = "snapshot identity equality over an allocated canonical entry vector is not const"
)]
fn classify_present(
    candidate: crate::RevocationSnapshot,
    current: &crate::StoredSnapshot,
) -> UpdateDecision {
    if candidate.identity() == current.snapshot().identity() {
        return UpdateDecision::ExactDuplicate;
    }
    if candidate.generation() < current.snapshot().generation() {
        return UpdateDecision::StaleGeneration;
    }
    if candidate.generation() == current.snapshot().generation() {
        return UpdateDecision::GenerationConflict;
    }
    let expected = current.version();
    let Some(next) = expected.checked_next() else {
        return UpdateDecision::VersionExhausted;
    };
    let replacement = crate::StoredSnapshot::replacement(next, candidate);
    UpdateDecision::Advance(crate::CompareAndSwapCommand::replace(expected, replacement))
}
