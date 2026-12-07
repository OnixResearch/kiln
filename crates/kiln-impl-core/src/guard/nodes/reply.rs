//! Host-owner reservation decision and occupancy accounting helpers.

impl super::schema::HostOwnerProfile {
    /// The owner's reply to a request persisted in `ledger`. Every other
    /// retained, unreleased reservation of this owner occupies capacity.
    pub fn decide(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        request: &kiln_ci_core::fair_admission::OwnerReservation,
        now_ms: u64,
    ) -> crate::types::CoreResult<super::schema::HostOwnerDecision> {
        if request.version != kiln_ci_core::fair_admission::ADMISSION_VERSION
            || request.provider != self.owner.provider
            || request.generation != self.owner.generation
            || request.kind != kiln_ci_core::fair_admission::ChargeKind::Execution
            || request.accounting_basis != self.accounting_basis()?
            || request.account != self.account_identity()?
            || request.amounts != self.per_work
            || request.subject != self.subject_identity(&request.claim)?
            || request.serving_bounds.is_some()
            || ledger
                .items
                .get(&request.work_version)
                .is_none_or(|item| item.claim.as_ref() != Some(&request.claim))
        {
            return Ok(super::schema::HostOwnerDecision::Mismatch);
        }
        if request.expires_at_ms <= now_ms {
            return Ok(super::schema::HostOwnerDecision::Expired);
        }
        let others = self.occupied(ledger, Some(&request.operation))?;
        if !self.fits(&kiln_ci_core::fair_admission::add(
            &others,
            &request.amounts,
        )?) {
            return Ok(super::schema::HostOwnerDecision::OverCapacity);
        }
        Ok(super::schema::HostOwnerDecision::Committed(
            kiln_ci_core::fair_admission::OwnerReply {
                version: kiln_ci_core::fair_admission::ADMISSION_VERSION,
                operation: request.operation.clone(),
                provider: self.owner.provider.clone(),
                generation: self.owner.generation,
                receipt: super::schema::tagged(
                    "kiln.host-owner.receipt.v1",
                    &[
                        request.operation.as_str(),
                        self.owner.provider.as_str(),
                        self.owner.host.as_str(),
                    ],
                    &[self.owner.generation],
                )?,
                state: kiln_ci_core::fair_admission::ReservationState::Committed,
                retry_at_ms: None,
                serving_bounds: None,
            },
        ))
    }

    /// Deterministic per-claim operation. A safely refused earlier operation of
    /// the same claim advances the ordinal, so replay retains, never duplicates.
    pub(super) fn operation_identity(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        work_version: &crate::types::ContentId,
        claim: &kiln_ci_core::fair_admission::ClaimRef,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        let refused = ledger
            .reservations
            .values()
            .filter(|reservation| {
                reservation.provider == self.owner.provider
                    && &reservation.work_version == work_version
                    && &reservation.claim == claim
                    && matches!(
                        reservation.state,
                        kiln_ci_core::fair_admission::ReservationState::Rejected
                            | kiln_ci_core::fair_admission::ReservationState::Expired
                    )
            })
            .count() as u64;
        super::schema::tagged(
            "kiln.host-owner.operation.v1",
            &[
                self.owner.provider.as_str(),
                work_version.as_str(),
                claim.attempt.as_str(),
            ],
            &[self.owner.generation, claim.fence, refused],
        )
    }

    pub(super) fn subject_identity(
        &self,
        claim: &kiln_ci_core::fair_admission::ClaimRef,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        super::schema::tagged(
            "kiln.host-owner.subject.v1",
            &[
                self.owner.provider.as_str(),
                self.owner.host.as_str(),
                claim.attempt.as_str(),
            ],
            &[claim.fence],
        )
    }

    /// The retained, unreleased reservation of this owner for one work.
    pub(super) fn holder<'a>(
        &self,
        ledger: &'a kiln_ci_core::fair_admission::AdmissionLedger,
        work_version: &crate::types::ContentId,
    ) -> Option<&'a kiln_ci_core::fair_admission::OwnerReservation> {
        ledger.reservations.values().find(|reservation| {
            reservation.provider == self.owner.provider
                && &reservation.work_version == work_version
                && !matches!(
                    reservation.state,
                    kiln_ci_core::fair_admission::ReservationState::Rejected
                        | kiln_ci_core::fair_admission::ReservationState::Expired
                        | kiln_ci_core::fair_admission::ReservationState::Released
                )
        })
    }

    /// Amounts held by this owner's tentative, committed and unknown operations.
    pub(super) fn occupied(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        except: Option<&crate::types::ContentId>,
    ) -> crate::types::CoreResult<kiln_ci_core::fair_admission::Amounts> {
        let mut held = kiln_ci_core::fair_admission::Amounts::new();
        for reservation in ledger.reservations.values().filter(|reservation| {
            reservation.provider == self.owner.provider
                && Some(&reservation.operation) != except
                && matches!(
                    reservation.state,
                    kiln_ci_core::fair_admission::ReservationState::Tentative
                        | kiln_ci_core::fair_admission::ReservationState::Committed
                        | kiln_ci_core::fair_admission::ReservationState::Unknown
                )
        }) {
            for (dimension, amount) in &reservation.amounts {
                let total = held.entry(dimension.clone()).or_insert(0);
                *total = total.checked_add(*amount).ok_or_else(|| {
                    super::schema::err("admission_arithmetic", "host occupancy overflow")
                })?;
            }
        }
        Ok(held)
    }

    /// Take one work's amounts from `free` when they fit.
    pub(super) fn take(&self, free: &mut kiln_ci_core::fair_admission::Amounts) -> bool {
        if !self
            .per_work
            .iter()
            .all(|(dimension, amount)| free.get(dimension).is_some_and(|left| left >= amount))
        {
            return false;
        }
        for (dimension, amount) in &self.per_work {
            if let Some(left) = free.get_mut(dimension) {
                *left = left.saturating_sub(*amount);
            }
        }
        true
    }

    pub(super) fn fits(&self, demand: &kiln_ci_core::fair_admission::Amounts) -> bool {
        demand.iter().all(|(dimension, amount)| {
            self.owner
                .capacity
                .get(dimension)
                .is_some_and(|capacity| amount <= capacity)
        })
    }
}
