struct RolloutIdentities {
    desired: transactional_reconciliation_core::Identity,
    policy: transactional_reconciliation_core::Identity,
    subject: transactional_reconciliation_core::Identity,
    op_input: transactional_reconciliation_core::Identity,
    effect_scope: transactional_reconciliation_core::Identity,
    attempt: transactional_reconciliation_core::Identity,
    predecessor: transactional_reconciliation_core::Identity,
    successor: transactional_reconciliation_core::Identity,
}

fn validate_reserve_input(
    input: &super::one::RolloutReserveInput,
) -> Result<(), super::one::RolloutReconcileError> {
    for (value, field) in [
        (input.machine.as_str(), "machine"),
        (input.target_rev.as_str(), "target_rev"),
        (input.target_flake_ref.as_str(), "target_flake_ref"),
        (input.attempt_key.as_str(), "attempt_key"),
    ] {
        if !crate::support::bounded_line(value, super::one::MAX_ROLLOUT_TEXT_BYTES) {
            return Err(super::one::RolloutReconcileError::InvalidInput(field));
        }
    }
    Ok(())
}

fn derive_reserve_identities(
    input: &super::one::RolloutReserveInput,
) -> Result<RolloutIdentities, super::one::RolloutReconcileError> {
    let spec_gen_bytes = input.spec_generation.to_le_bytes();
    Ok(RolloutIdentities {
        desired: super::one::derive_rollout_identity(
            super::one::ROLLOUT_DESIRED_DOMAIN,
            &[
                input.machine.as_bytes(),
                input.target_rev.as_bytes(),
                input.target_flake_ref.as_bytes(),
            ],
        )?,
        policy: super::one::derive_rollout_identity(
            super::one::ROLLOUT_POLICY_DOMAIN,
            &[&spec_gen_bytes],
        )?,
        subject: super::one::derive_rollout_identity(
            super::one::ROLLOUT_IDENTITY_DOMAIN,
            &[input.machine.as_bytes()],
        )?,
        op_input: super::one::derive_rollout_identity(
            super::one::ROLLOUT_IDENTITY_DOMAIN,
            &[
                input.target_rev.as_bytes(),
                input.target_flake_ref.as_bytes(),
            ],
        )?,
        effect_scope: super::one::derive_rollout_identity(
            super::one::ROLLOUT_SCOPE_DOMAIN,
            &[b"deploy", input.machine.as_bytes()],
        )?,
        attempt: super::one::derive_rollout_identity(
            super::one::ROLLOUT_ATTEMPT_DOMAIN,
            &[input.machine.as_bytes(), input.attempt_key.as_bytes()],
        )?,
        predecessor: super::one::derive_rollout_identity(
            super::one::ROLLOUT_CONTENT_DOMAIN,
            &[input.machine.as_bytes(), input.prior_rev.as_bytes()],
        )?,
        successor: super::one::derive_rollout_identity(
            super::one::ROLLOUT_CONTENT_DOMAIN,
            &[
                input.machine.as_bytes(),
                input.target_rev.as_bytes(),
                input.target_flake_ref.as_bytes(),
                &spec_gen_bytes,
            ],
        )?,
    })
}

fn evaluate_dispatch_gate(
    input: &super::one::RolloutReserveInput,
    plan: &transactional_reconciliation_core::ImmutablePlan,
    current_facts: &transactional_reconciliation_core::CurrentFacts,
    operation_id: transactional_reconciliation_core::Identity,
    reservation: transactional_reconciliation_core::AttemptReservation,
) -> Result<super::one::RolloutDispatchGate, super::one::RolloutReconcileError> {
    match &input.reservation_state {
        super::one::RolloutReservationState::Missing => {
            match transactional_reconciliation_core::admit_dispatch(
                plan,
                current_facts,
                reservation,
                transactional_reconciliation_core::ReservationObservation::Missing,
            ) {
                Ok(intent) => Ok(super::one::RolloutDispatchGate::Admitted(intent)),
                Err(_) => Ok(super::one::RolloutDispatchGate::ReserveBeforeEffect),
            }
        }
        super::one::RolloutReservationState::ConfirmedCurrent => {
            let intent = transactional_reconciliation_core::admit_dispatch(
                plan,
                current_facts,
                reservation,
                transactional_reconciliation_core::ReservationObservation::Durable(reservation),
            )?;
            Ok(super::one::RolloutDispatchGate::Admitted(intent))
        }
        super::one::RolloutReservationState::ForeignAttempt {
            foreign_attempt_key,
        } => {
            if !crate::support::bounded_line(
                foreign_attempt_key,
                super::one::MAX_ROLLOUT_TEXT_BYTES,
            ) {
                return Err(super::one::RolloutReconcileError::InvalidInput(
                    "foreign_attempt_key",
                ));
            }
            let foreign_attempt_id = super::one::derive_rollout_identity(
                super::one::ROLLOUT_ATTEMPT_DOMAIN,
                &[input.machine.as_bytes(), foreign_attempt_key.as_bytes()],
            )?;
            let foreign_reservation = transactional_reconciliation_core::reserve_attempt(
                plan,
                operation_id,
                foreign_attempt_id,
            )?;
            let intent = transactional_reconciliation_core::admit_dispatch(
                plan,
                current_facts,
                reservation,
                transactional_reconciliation_core::ReservationObservation::Foreign(
                    foreign_reservation,
                ),
            )?;
            Ok(super::one::RolloutDispatchGate::Admitted(intent))
        }
    }
}

// r[impl kiln.eco.core.reconciliation]
/// Plan an immutable CAS publication intent and reserve-before-effect deploy attempt.
pub fn plan_reserve_before_deploy(
    input: &super::one::RolloutReserveInput,
) -> Result<super::one::RolloutReservePlan, super::one::RolloutReconcileError> {
    validate_reserve_input(input)?;
    let ids = derive_reserve_identities(input)?;
    let one = transactional_reconciliation_core::Bound::new(1)?;
    let limits = transactional_reconciliation_core::Limits::new(one, one);
    let draft = transactional_reconciliation_core::OperationDraft::new(
        ids.subject,
        ids.op_input,
        transactional_reconciliation_core::Generation::observed(input.spec_generation),
        ids.effect_scope,
    );
    let planning_input = transactional_reconciliation_core::PlanningInput::new(
        transactional_reconciliation_core::Revision::observed(input.observed_revision),
        ids.desired,
        ids.policy,
        alloc::vec::Vec::new(),
        alloc::vec![draft],
    );
    let plan = transactional_reconciliation_core::build_plan(
        &super::one::KilnBlake3Deriver,
        limits,
        planning_input,
    )?;
    let current_facts = transactional_reconciliation_core::CurrentFacts::new(
        transactional_reconciliation_core::Revision::observed(input.current_revision),
        ids.desired,
        ids.policy,
        alloc::vec::Vec::new(),
    );
    let publication_intent =
        transactional_reconciliation_core::plan_publication(&plan, &current_facts, ids.successor)?;
    let operation = plan
        .operations()
        .first()
        .ok_or(super::one::RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::EmptyPlan,
        ))?;
    let reservation = transactional_reconciliation_core::reserve_attempt(
        &plan,
        operation.idempotency_identity(),
        ids.attempt,
    )?;
    let binding = transactional_reconciliation_core::PersistenceBinding::new(
        publication_intent,
        reservation,
        ids.predecessor,
    )?;
    let dispatch_gate = evaluate_dispatch_gate(
        input,
        &plan,
        &current_facts,
        operation.idempotency_identity(),
        reservation,
    )?;

    Ok(super::one::RolloutReservePlan {
        plan,
        desired_state_identity: ids.desired,
        policy_identity: ids.policy,
        publication_intent,
        reservation,
        binding,
        dispatch_gate,
    })
}
