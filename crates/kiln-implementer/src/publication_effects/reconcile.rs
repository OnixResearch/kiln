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

use kiln_fleet_core::reconciler::{
    RolloutReconcileError, RolloutReservationState, RolloutReserveInput, RolloutReservePlan,
    plan_reserve_before_deploy,
};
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
    let reservation_state = if existing.is_some() {
        RolloutReservationState::ConfirmedCurrent
    } else {
        RolloutReservationState::Missing
    };
    let _transactional_plan = plan_publication_transactional_gate(
        binding,
        binding.work_revision,
        binding.work_revision,
        reservation_state,
    )
    .map_err(|err| format!("transactional publication gate rejected reservation: {err}"))?;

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

/// Bridge one publication effect reservation through `transactional-reconciliation-core`
/// (via `kiln-fleet-core::reconciler::plan_reserve_before_deploy`), verifying
/// monotonic revision CAS, reserve-before-effect ordering, and foreign-attempt refusal.
///
/// # Errors
/// Returns [`RolloutReconcileError`] when revision CAS drifted, inputs violate bounds,
/// or a foreign attempt already holds the reservation.
// r[impl kiln.eco.core.reconciliation]
// r[impl kiln.eco.core.reconciliation.recover]
pub(super) fn plan_publication_transactional_gate(
    binding: &CanonicalBinding<'_>,
    observed_revision: u64,
    current_revision: u64,
    reservation_state: RolloutReservationState,
) -> Result<RolloutReservePlan, RolloutReconcileError> {
    let input = RolloutReserveInput {
        machine: format!("pub:{}", binding.kind.key()),
        target_rev: binding.plan.candidate.native_id.as_str().to_owned(),
        target_flake_ref: format!("kiln-work:{}", binding.work_id.as_str()),
        spec_generation: binding.fence.max(1),
        observed_revision,
        current_revision,
        prior_rev: binding.plan.base.native_id.as_str().to_owned(),
        attempt_key: format!("{}:{}", binding.attempt.as_str(), binding.fence),
        reservation_state,
    };
    plan_reserve_before_deploy(&input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_fleet_core::reconciler::RolloutDispatchGate;
    use kiln_impl_core::{
        PUBLICATION_SCHEMA, PublicationPhase, PublicationPlan, PublicationRecord,
    };
    use kiln_types::ExternalRef;

    fn sample_cid(byte: u8) -> ContentId {
        ContentId::from_blake3_hex(format!("{byte:02x}").repeat(32))
            .unwrap_or_else(|e| unreachable!("{e:?}"))
    }

    fn sample_git(kind: &str, ch: char) -> ExternalRef {
        ExternalRef::new("git", kind, &ch.to_string().repeat(40))
            .unwrap_or_else(|e| unreachable!("{e:?}"))
    }

    fn sample_plan(work_id: &ContentId, attempt: &ContentId) -> PublicationPlan {
        PublicationPlan {
            schema: PUBLICATION_SCHEMA.to_owned(),
            work_identity: work_id.clone(),
            work_revision: 3,
            attempt: attempt.clone(),
            fence: 7,
            handoff: sample_cid(0x33),
            verification: sample_cid(0x44),
            repository: "OnixResearch/kiln".to_owned(),
            base: sample_git("commit", 'b'),
            base_branch: "main".to_owned(),
            candidate: sample_git("commit", 'a'),
            tree: sample_git("tree", 'e'),
            branch: "kiln/eco-adopt".to_owned(),
            title: "Advance shared core engines".to_owned(),
            body: "Wired transactional-reconciliation-core gate".to_owned(),
        }
    }

    // r[verify kiln.eco.core.reconciliation]
    // r[verify kiln.eco.core.reconciliation.recover]
    #[test]
    fn transactional_publication_gate_enforces_reserve_recovery_and_cas_drift() {
        let work_id = sample_cid(0x11);
        let attempt = sample_cid(0x22);
        let kind = PublicationEffectKind::PullRequest;
        let plan = sample_plan(&work_id, &attempt);
        let binding = CanonicalBinding {
            work_id: &work_id,
            work_revision: 3,
            attempt: &attempt,
            fence: 7,
            kind: &kind,
            plan: &plan,
        };

        // Missing durable reservation MUST stay at ReserveBeforeEffect (never dispatch blind).
        let fresh =
            plan_publication_transactional_gate(&binding, 3, 3, RolloutReservationState::Missing)
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            fresh.dispatch_gate,
            RolloutDispatchGate::ReserveBeforeEffect
        );

        // Confirmed current durable reservation admits dispatch.
        let confirmed = plan_publication_transactional_gate(
            &binding,
            3,
            3,
            RolloutReservationState::ConfirmedCurrent,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(matches!(
            confirmed.dispatch_gate,
            RolloutDispatchGate::Admitted(_)
        ));

        // Stale observed revision (CAS drift: observed 3 != current 4) fails closed.
        assert!(
            plan_publication_transactional_gate(
                &binding,
                3,
                4,
                RolloutReservationState::ConfirmedCurrent,
            )
            .is_err()
        );

        // Foreign attempt holding the reservation fails closed.
        assert!(
            plan_publication_transactional_gate(
                &binding,
                3,
                3,
                RolloutReservationState::ForeignAttempt {
                    foreign_attempt_key: "foreign-attempt:99".to_owned(),
                },
            )
            .is_err()
        );

        // Existing publication reservation always yields ReconcileOnly, never FirstDispatch.
        let pub_record = PublicationRecord {
            schema: PUBLICATION_SCHEMA.to_owned(),
            phase: PublicationPhase::Prepared,
            plan: plan.clone(),
            remote_head: Some(sample_git("commit", 'b')),
            pull_request: None,
            integration: None,
            source_status: None,
        };
        let (first_tx, first_dispatch) = classify_reservation(None, &binding, &pub_record)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(first_dispatch, EffectDispatch::FirstDispatch);
        let ReservationTransition::CreateFresh(res) = first_tx else {
            unreachable!("missing reservation must create fresh");
        };
        let (recover_tx, recover_dispatch) =
            classify_reservation(Some(res.clone()), &binding, &pub_record)
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(recover_dispatch, EffectDispatch::ReconcileOnly);
        assert!(matches!(
            recover_tx,
            ReservationTransition::RecoverExisting(_)
        ));

        // Conflicting settlement observation fails closed; equal replay is idempotent.
        let obs_a = PublicationEffectResult::Branch(sample_git("branch", 'c'));
        let obs_b = PublicationEffectResult::Branch(sample_git("branch", 'd'));
        let mut settled = res.clone();
        settled.observed = Some(obs_a.clone());
        assert_eq!(
            classify_acknowledgement(&settled, &res, &work_id, 3, &obs_a),
            Ok(AcknowledgementTransition::IdempotentReplay)
        );
        assert!(classify_acknowledgement(&settled, &res, &work_id, 3, &obs_b).is_err());
    }
}
