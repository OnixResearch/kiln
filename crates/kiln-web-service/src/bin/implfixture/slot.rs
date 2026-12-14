use kiln_implementer::admission::AdmissionOwnerPortV1 as _;

struct LocalFixtureOwner;

impl LocalFixtureOwner {
    fn reply(
        request: &kiln_ci_core::fair_admission::OwnerReservation,
        state: kiln_ci_core::fair_admission::ReservationState,
    ) -> kiln_ci_core::fair_admission::OwnerReply {
        kiln_ci_core::fair_admission::OwnerReply {
            version: 1,
            operation: request.operation.clone(),
            provider: request.provider.clone(),
            generation: request.generation,
            receipt: request.operation.clone(),
            state,
            retry_at_ms: None,
            serving_bounds: request.serving_bounds.clone(),
        }
    }

    fn committed(
        request: &kiln_ci_core::fair_admission::OwnerReservation,
    ) -> Result<
        kiln_ci_core::fair_admission::OwnerReply,
        kiln_implementer::admission::OwnerPortFailure,
    > {
        Ok(Self::reply(
            request,
            kiln_ci_core::fair_admission::ReservationState::Committed,
        ))
    }
}

impl kiln_implementer::admission::AdmissionOwnerPortV1 for LocalFixtureOwner {
    fn reserve(
        &mut self,
        request: &kiln_ci_core::fair_admission::OwnerReservation,
    ) -> Result<
        kiln_ci_core::fair_admission::OwnerReply,
        kiln_implementer::admission::OwnerPortFailure,
    > {
        Self::committed(request)
    }

    fn reconcile(
        &mut self,
        request: &kiln_ci_core::fair_admission::OwnerReservation,
    ) -> Result<
        kiln_ci_core::fair_admission::OwnerReply,
        kiln_implementer::admission::OwnerPortFailure,
    > {
        Self::committed(request)
    }

    fn cancel(
        &mut self,
        _request: &kiln_ci_core::fair_admission::OwnerReservation,
    ) -> Result<
        kiln_ci_core::fair_admission::OwnerReply,
        kiln_implementer::admission::OwnerPortFailure,
    > {
        Err(kiln_implementer::admission::OwnerPortFailure::CancellationObserved)
    }
}

pub(super) fn reserve_local_fixture(
    owner: &mut kiln_implementer::Implementer,
    attempt: &kiln_impl_core::ImplementationAttempt,
    plan: &kiln_impl_core::ImplementationDispatchPlan,
    now: u64,
) -> Result<(), String> {
    let (reservation, input) = build_local_reservation(owner, attempt, plan, now)?;
    let operation = reservation.operation.clone();
    let outcome = owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Request {
            reservation: reservation.clone(),
            inputs: vec![input],
        },
        now,
    )?;
    let mut local = LocalFixtureOwner;
    let reply = match outcome {
        kiln_implementer::admission::AdmissionResult::Retained {
            reservation: retained,
        } if retained.state == kiln_ci_core::fair_admission::ReservationState::Committed => {
            return Ok(());
        }
        kiln_implementer::admission::AdmissionResult::Retained {
            reservation: retained,
        } => local
            .reconcile(&retained)
            .map_err(|_| "local fixture reservation reconciliation failed")?,
        kiln_implementer::admission::AdmissionResult::Updated => local
            .reserve(&reservation)
            .map_err(|_| "local fixture reservation failed")?,
        _ => {
            return Err(
                "local fixture admission did not request its bounded owner reservation".into(),
            );
        }
    };
    owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Reply { reply },
        now,
    )?;
    let ledger = owner.admission_snapshot()?;
    if !ledger
        .reservations
        .get(&operation)
        .is_some_and(|r| r.state == kiln_ci_core::fair_admission::ReservationState::Committed)
    {
        return Err("local fixture owner reservation was not retained as committed".into());
    }
    Ok(())
}

fn load_eligible_input<'a>(
    ledger: &'a kiln_ci_core::fair_admission::AdmissionLedger,
    attempt: &kiln_impl_core::ImplementationAttempt,
    now: u64,
) -> Result<
    (
        &'a kiln_ci_core::fair_admission::AdmissionPolicy,
        &'a kiln_ci_core::fair_admission::QueueItem,
        kiln_ci_core::fair_admission::EligibilityInput,
    ),
    String,
> {
    let policy = ledger
        .policy
        .as_ref()
        .ok_or("fixture admission policy missing")?;
    let item = ledger
        .items
        .get(&attempt.work_identity)
        .ok_or("fixture work is not queued")?;
    if item.claim.as_ref()
        != Some(&kiln_ci_core::fair_admission::ClaimRef {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
        })
    {
        return Err("fixture queue claim differs from actual attempt/fence".into());
    }
    let input = ledger
        .eligibility
        .get(&attempt.work_identity)
        .cloned()
        .ok_or("fixture eligibility observation missing")?;
    if input.provider != super::admit::local_provider()?
        || input.reason != kiln_ci_core::fair_admission::AdmissionReason::Eligible
        || input.valid_until_ms <= now
    {
        return Err("fixture eligibility is stale or belongs to another owner".into());
    }
    if item.required_owners.len() != 1
        || !item.required_owners.contains_key(&input.provider)
        || item.required_owners.get(&input.provider)
            != Some(&kiln_ci_core::fair_admission::ChargeKind::WorkerRequest)
    {
        return Err("fixture queue requires an unsupported owner grant".into());
    }
    Ok((policy, item, input))
}

fn build_local_reservation(
    owner: &mut kiln_implementer::Implementer,
    attempt: &kiln_impl_core::ImplementationAttempt,
    plan: &kiln_impl_core::ImplementationDispatchPlan,
    now: u64,
) -> Result<
    (
        kiln_ci_core::fair_admission::OwnerReservation,
        kiln_ci_core::fair_admission::EligibilityInput,
    ),
    String,
> {
    let ledger = owner.admission_snapshot()?;
    let (policy, item, input) = load_eligible_input(&ledger, attempt, now)?;
    let profile_revision = plan
        .execution
        .as_ref()
        .ok_or("execution bindings missing")?
        .requirements
        .needs
        .profile_revision
        .clone();
    let subject = kiln_types::ContentId::from_blake3_hex(profile_revision)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let scope = kiln_types::ContentId::from_blake3_hex(
        blake3::hash(b"kiln-scripted-local-serving-scope")
            .to_hex()
            .to_string(),
    )
    .map_err(|e| format!("{}: {}", e.code, e.message))?;
    Ok((
        kiln_ci_core::fair_admission::OwnerReservation {
            version: 1,
            operation: attempt.identity.clone(),
            provider: input.provider.clone(),
            generation: input.generation,
            work_version: attempt.work_identity.clone(),
            claim: kiln_ci_core::fair_admission::ClaimRef {
                attempt: attempt.identity.clone(),
                fence: attempt.fence,
            },
            account: item.account.clone(),
            kind: kiln_ci_core::fair_admission::ChargeKind::WorkerRequest,
            subject,
            accounting_basis: policy.accounting_basis.clone(),
            serving_bounds: Some(kiln_ci_core::fair_admission::ServingBounds {
                scope,
                max_ongoing: 1,
                max_queued: 0,
            }),
            amounts: super::admit::local_amounts()?,
            expires_at_ms: item.deadline_ms.min(attempt.lease_until_ms),
            state: kiln_ci_core::fair_admission::ReservationState::Tentative,
            receipt: None,
        },
        input,
    ))
}
