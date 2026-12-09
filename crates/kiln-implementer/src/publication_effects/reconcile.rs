//! Pure reserve-before-effect and uncertain-outcome recovery transitions for
//! durable publication effects.
//!
//! Mirrors the `transactional-reconciliation-core` protocol:
//! - Missing reservation -> `CreateFresh` (`EffectDispatch::FirstDispatch`).
//! - Existing reservation -> `RecoverExisting` (`EffectDispatch::ReconcileOnly`),
//!   never another blind mutation, after verifying exact canonical binding.
//! - Pending reservation with no terminal observation remains `PendingUnobserved`.
//! - Settled reservation accepts only equal replay (`IdempotentReplay`) and
//!   rejects conflicting observations fail-closed.
// r[impl kiln.publication.exact]
// r[impl kiln.publication.recovery]

use kiln_impl_core::{PublicationPlan, PublicationRecord};
use kiln_types::ContentId;

use super::{
    EffectDispatch, PublicationEffectKind, PublicationEffectReservation, PublicationEffectResult,
    diagnostic, text,
};

/// Canonical work, attempt, fence, kind, and plan facts a reservation must bind.
pub(super) struct CanonicalBinding<'a> {
    pub(super) work_id: &'a ContentId,
    pub(super) work_revision: u64,
    pub(super) attempt: &'a ContentId,
    pub(super) fence: u64,
    pub(super) kind: &'a PublicationEffectKind,
    pub(super) plan: &'a PublicationPlan,
}

/// Pure lifecycle state of a durable publication effect reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PublicationEffectState {
    /// Reserved durably, but external effect truth is not yet observed.
    PendingUnobserved,
    /// Settled with a verified terminal observation; never contacts transport again.
    Settled,
}

/// Pure reserve-before-effect transition decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ReservationTransition {
    /// No prior reservation existed; persist the fresh reservation and admit first mutation.
    CreateFresh(PublicationEffectReservation),
    /// A matching reservation already exists; admit read-only reconciliation only.
    RecoverExisting(PublicationEffectReservation),
}

/// Pure acknowledgement transition decision for an observed external outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AcknowledgementTransition {
    /// Equal replay of an already settled observation; commit without re-mutating attempt state.
    IdempotentReplay,
    /// Pending reservation receives its first verified terminal observation.
    SettlePending,
}

impl CanonicalBinding<'_> {
    pub(super) fn matches_reservation(&self, reservation: &PublicationEffectReservation) -> bool {
        reservation.work == *self.work_id
            && reservation.revision == self.work_revision
            && reservation.attempt == *self.attempt
            && reservation.fence == self.fence
            && reservation.kind == *self.kind
            && reservation.candidate == self.plan.candidate
            && reservation.publication.plan == *self.plan
    }
}

/// Classify whether a durable reservation is settled or still pending observation.
pub(super) const fn classify_recovery_state(
    reservation: &PublicationEffectReservation,
) -> PublicationEffectState {
    if reservation.observed.is_some() {
        PublicationEffectState::Settled
    } else {
        PublicationEffectState::PendingUnobserved
    }
}

/// Pure reserve-before-effect transition: a recovered reservation ALWAYS grants
/// [`EffectDispatch::ReconcileOnly`], never another blind mutation.
pub(super) fn classify_reservation(
    existing: Option<PublicationEffectReservation>,
    binding: &CanonicalBinding<'_>,
    publication: &PublicationRecord,
) -> Result<(ReservationTransition, EffectDispatch), String> {
    if let Some(retained) = existing {
        if !binding.matches_reservation(&retained) {
            return Err("publication reservation conflicts with retained exact operation".into());
        }
        return Ok((
            ReservationTransition::RecoverExisting(retained),
            EffectDispatch::ReconcileOnly,
        ));
    }

    let mut reservation = PublicationEffectReservation {
        operation: binding.work_id.clone(),
        work: binding.work_id.clone(),
        revision: binding.work_revision,
        attempt: binding.attempt.clone(),
        fence: binding.fence,
        candidate: binding.plan.candidate.clone(),
        expected_remote_head: if matches!(binding.kind, PublicationEffectKind::Branch) {
            None
        } else {
            publication.remote_head.clone()
        },
        kind: binding.kind.clone(),
        publication: publication.clone(),
        observed: None,
    };
    reservation.operation = operation_identity(&reservation)?;
    Ok((
        ReservationTransition::CreateFresh(reservation),
        EffectDispatch::FirstDispatch,
    ))
}

/// Verify canonical binding and deterministic operation digest for read-only readback.
pub(super) fn verify_readback_binding(
    reservation: &PublicationEffectReservation,
    binding: &CanonicalBinding<'_>,
    conflict_message: &'static str,
) -> Result<(), String> {
    let mut identity_input = reservation.clone();
    identity_input.operation = binding.work_id.clone();
    identity_input.observed = None;
    if reservation.operation != operation_identity(&identity_input)?
        || !binding.matches_reservation(reservation)
    {
        return Err(conflict_message.into());
    }
    Ok(())
}

/// Pure settlement transition for an observed publication outcome.
pub(super) fn classify_acknowledgement(
    retained: &PublicationEffectReservation,
    reservation: &PublicationEffectReservation,
    work_id: &ContentId,
    work_revision: u64,
    observed: &PublicationEffectResult,
) -> Result<AcknowledgementTransition, String> {
    if retained.operation != reservation.operation
        || retained.work != *work_id
        || retained.revision != work_revision
        || retained.fence != reservation.fence
    {
        return Err("publication acknowledgement does not bind retained operation".into());
    }
    match &retained.observed {
        Some(existing) if existing == observed => Ok(AcknowledgementTransition::IdempotentReplay),
        Some(_) => Err("publication effect has a different retained observation".into()),
        None => Ok(AcknowledgementTransition::SettlePending),
    }
}

pub(super) fn operation_identity(
    reservation: &PublicationEffectReservation,
) -> Result<ContentId, String> {
    let bytes = serde_json::to_vec(reservation).map_err(text)?;
    ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string()).map_err(diagnostic)
}
