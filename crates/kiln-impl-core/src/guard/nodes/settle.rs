//! Host-owner release planning and campaign root account predicates.

impl super::schema::HostOwnerProfile {
    /// Settle one claim's reservation after the attempt ledger records the
    /// holding attempt terminal and resolved. Whether the worker may still run
    /// comes only from the attempt ledger's transport facts (a recorded
    /// transport start or workflow; Lattice's no-effect witness clears the
    /// start). While it may run, release also needs an observed stop: a
    /// reconciled termination, a retained candidate, or the worker observation
    /// Kiln records from Lattice's complete native result. The admission
    /// ledger's dispatch intent only decides whether the slot is consumed; a
    /// reservation with neither intent nor transport returns unconsumed.
    pub fn plan_release(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        attempts: &crate::AttemptLedger,
        claim: &kiln_ci_core::fair_admission::ClaimRef,
    ) -> crate::types::CoreResult<super::schema::HostReleasePlan> {
        let reservation = self.active_reservation_for_claim(ledger, claim)?;
        if reservation.state == kiln_ci_core::fair_admission::ReservationState::Settled {
            return Ok(super::schema::HostReleasePlan::Settled(reservation.clone()));
        }
        let attempt = attempts
            .get(&claim.attempt)
            .filter(|attempt| attempt.fence == claim.fence);
        let can_run = attempts.dispatch_requires_recovery(&claim.attempt)
            || attempt.is_none_or(|attempt| attempt.workflow.is_some());
        let is_consumed = is_release_consumed(ledger, reservation, can_run);
        let Some(ended_at_ms) = observed_terminal_end_ms(attempts, attempt, reservation, can_run)
        else {
            return Err(super::schema::err(
                "host_owner_release_unobserved",
                "release needs a granted reservation whose attempt is observed terminal, resolved and, after possible transport, observed stopped",
            ));
        };
        Ok(super::schema::HostReleasePlan::Settle {
            operation: reservation.operation.clone(),
            provider: reservation.provider.clone(),
            generation: reservation.generation,
            receipt: super::schema::tagged(
                "kiln.host-owner.release.v1",
                &[reservation.operation.as_str(), claim.attempt.as_str()],
                &[claim.fence, ended_at_ms, u64::from(is_consumed)],
            )?,
            consumed: if is_consumed {
                reservation.amounts.clone()
            } else {
                kiln_ci_core::fair_admission::Amounts::new()
            },
        })
    }

    fn active_reservation_for_claim<'a>(
        &self,
        ledger: &'a kiln_ci_core::fair_admission::AdmissionLedger,
        claim: &kiln_ci_core::fair_admission::ClaimRef,
    ) -> crate::types::CoreResult<&'a kiln_ci_core::fair_admission::OwnerReservation> {
        ledger
            .reservations
            .values()
            .find(|reservation| {
                reservation.provider == self.owner.provider
                    && &reservation.claim == claim
                    && !matches!(
                        reservation.state,
                        kiln_ci_core::fair_admission::ReservationState::Rejected
                            | kiln_ci_core::fair_admission::ReservationState::Expired
                            | kiln_ci_core::fair_admission::ReservationState::Released
                    )
            })
            .ok_or_else(|| {
                super::schema::err(
                    "host_owner_release_missing",
                    "claim holds no reservation of this host owner",
                )
            })
    }
}

fn is_release_consumed(
    ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
    reservation: &kiln_ci_core::fair_admission::OwnerReservation,
    can_run: bool,
) -> bool {
    can_run
        || reservation.state == kiln_ci_core::fair_admission::ReservationState::Unknown
        || ledger
            .items
            .get(&reservation.work_version)
            .is_some_and(|item| {
                matches!(
                    item.phase,
                    kiln_ci_core::fair_admission::AdmissionPhase::DispatchIntent
                        | kiln_ci_core::fair_admission::AdmissionPhase::Executing
                )
            })
}

fn observed_terminal_end_ms(
    attempts: &crate::AttemptLedger,
    attempt: Option<&crate::ImplementationAttempt>,
    reservation: &kiln_ci_core::fair_admission::OwnerReservation,
    can_run: bool,
) -> Option<u64> {
    attempt.and_then(|attempt| {
        let is_stopped = !can_run
            || attempts.termination_observed(&attempt.identity)
            || attempt.handoff.is_some()
            || attempt.candidate.is_some()
            || attempt.worker_observation.is_some();
        (reservation.state != kiln_ci_core::fair_admission::ReservationState::Tentative
            && attempt.phase.is_terminal()
            && is_stopped
            && !attempts
                .unresolved()
                .any(|unresolved| unresolved.identity == attempt.identity))
        .then_some(attempt.ended_at_ms)
        .flatten()
    })
}

/// Domain-tagged identity of a host-owner campaign root account.
pub fn host_owner_account_identity(
    campaign: &crate::types::Alias,
    tenant: &crate::types::Alias,
) -> crate::types::CoreResult<crate::types::ContentId> {
    super::schema::tagged(
        "kiln.host-owner.account.v1",
        &[campaign.as_str(), tenant.as_str()],
        &[],
    )
}

/// Whether `account` is a host-owner campaign root account, recognised by its
/// domain-tagged identity. A claim bound to such a queue row is bound in the
/// attempt ledger to a recorded transport start before any workflow.
pub fn is_host_owner_account(
    ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
    account: &crate::types::ContentId,
) -> crate::types::CoreResult<bool> {
    let Some(root) = ledger.accounts.get(account) else {
        return Ok(false);
    };
    if root.parent.is_some() {
        return Ok(false);
    }
    Ok(host_owner_account_identity(&root.campaign, &root.tenant)? == root.identity)
}

/// Whether this store's admission policy roots a host-owner campaign. Every
/// claim must then go through admission so the owner counts it; a claim that
/// would bypass admission is refused with `host_owner_admission_required`.
pub fn host_owner_governed(
    ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
) -> crate::types::CoreResult<bool> {
    if ledger.policy.is_none() {
        return Ok(false);
    }
    for account in ledger.accounts.keys() {
        if is_host_owner_account(ledger, account)? {
            return Ok(true);
        }
    }
    Ok(false)
}
