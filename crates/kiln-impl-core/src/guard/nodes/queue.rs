//! Host-owner eligibility observation and reservation planning.

impl super::schema::HostOwnerProfile {
    /// One fresh eligibility observation per open queued work that needs this
    /// owner. Holders stay eligible. Only rows the selection could pick compete
    /// for the free registered slots: enrolled ready live claims first, then enrolled
    /// ready unclaimed work the attempt ledger would accept, each ordered as the
    /// selection orders them (priority descending, then enqueue order). A dead
    /// claim, de-enrolled or unclaimable work waits without taking a slot, so it
    /// never blocks usable work and no claim is invited the owner would refuse.
    pub fn eligibility(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        work: &crate::WorkLedger,
        attempts: &crate::AttemptLedger,
        enrollment: &crate::Enrollment,
        now_ms: u64,
    ) -> crate::types::CoreResult<alloc::vec::Vec<kiln_ci_core::fair_admission::EligibilityInput>>
    {
        let occupied = self.occupied(ledger, None)?;
        let mut free: kiln_ci_core::fair_admission::Amounts = self
            .owner
            .capacity
            .iter()
            .map(|(dimension, capacity)| {
                let held = occupied.get(dimension).copied().unwrap_or(0);
                (dimension.clone(), capacity.saturating_sub(held))
            })
            .collect();
        let (held, mut usable, idle) =
            self.partition_open_items(ledger, work, attempts, enrollment, now_ms);
        usable.sort_by_key(|item| {
            (
                item.claim.is_none(),
                core::cmp::Reverse(item.priority),
                item.order,
            )
        });
        let mut rows = alloc::vec::Vec::with_capacity(
            held.len()
                .saturating_add(usable.len())
                .saturating_add(idle.len()),
        );
        rows.extend(held.into_iter().map(|item| (item, true)));
        for item in usable {
            let is_eligible = self.take(&mut free);
            rows.push((item, is_eligible));
        }
        rows.extend(idle.into_iter().map(|item| (item, false)));
        let mut inputs = alloc::vec::Vec::with_capacity(rows.len());
        for (item, is_eligible) in rows {
            inputs.push(kiln_ci_core::fair_admission::EligibilityInput {
                work_version: item.work_version.clone(),
                reason: if is_eligible {
                    kiln_ci_core::fair_admission::AdmissionReason::Eligible
                } else {
                    kiln_ci_core::fair_admission::AdmissionReason::Waiting
                },
                provider: self.owner.provider.clone(),
                generation: self.owner.generation,
                observed_at_ms: now_ms,
                valid_until_ms: now_ms
                    .saturating_add(self.owner.observation_ttl_ms)
                    .min(item.deadline_ms),
            });
        }
        Ok(inputs)
    }

    fn partition_open_items<'a>(
        &self,
        ledger: &'a kiln_ci_core::fair_admission::AdmissionLedger,
        work: &crate::WorkLedger,
        attempts: &crate::AttemptLedger,
        enrollment: &crate::Enrollment,
        now_ms: u64,
    ) -> (
        alloc::vec::Vec<&'a kiln_ci_core::fair_admission::QueueItem>,
        alloc::vec::Vec<&'a kiln_ci_core::fair_admission::QueueItem>,
        alloc::vec::Vec<&'a kiln_ci_core::fair_admission::QueueItem>,
    ) {
        let ready: alloc::collections::BTreeSet<crate::types::ContentId> =
            work.ranked().into_iter().map(|row| row.identity).collect();
        let bound = ledger.items.len();
        let mut held = alloc::vec::Vec::with_capacity(bound);
        let mut usable = alloc::vec::Vec::with_capacity(bound);
        let mut idle = alloc::vec::Vec::with_capacity(bound);
        for item in ledger.items.values().filter(|item| {
            item.required_owners.get(&self.owner.provider)
                == Some(&kiln_ci_core::fair_admission::ChargeKind::Execution)
                && matches!(
                    item.phase,
                    kiln_ci_core::fair_admission::AdmissionPhase::PreClaim
                        | kiln_ci_core::fair_admission::AdmissionPhase::PostClaim
                        | kiln_ci_core::fair_admission::AdmissionPhase::Reserved
                )
                && now_ms < item.deadline_ms
        }) {
            if self.holder(ledger, &item.work_version).is_some() {
                held.push(item);
                continue;
            }
            let current = work
                .current()
                .find(|current| current.identity().is_ok_and(|id| id == item.work_version));
            // The selection denies work outside enrollment or no longer ready,
            // claimed or not.
            let is_selectable = ready.contains(&item.work_version)
                && current.is_some_and(|current| {
                    enrollment.actors.contains(&current.actor)
                        && enrollment.repositories.contains(&current.repository)
                });
            let can_use = is_selectable
                && match &item.claim {
                    Some(claim) => attempts.is_current(&claim.attempt, claim.fence, now_ms),
                    None => current
                        .is_some_and(|current| attempts.clone().claim(current, now_ms, 1).is_ok()),
                };
            if can_use {
                usable.push(item);
            } else {
                idle.push(item);
            }
        }
        (held, usable, idle)
    }

    /// Plan the reservation for one exact claim. Refuses unregistered work, a
    /// queue/claim mismatch, a stale observation, a second reservation for the
    /// same work and a request beyond the registered capacity.
    pub fn plan_reservation(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        work: &crate::ImplementationWork,
        claim: &kiln_ci_core::fair_admission::ClaimRef,
        lease_until_ms: u64,
        now_ms: u64,
    ) -> crate::types::CoreResult<super::schema::HostReservationPlan> {
        self.validate()?;
        self.work_class(work)?;
        let work_version = work.identity()?;
        let item = self.queued_item_for_claim(ledger, &work_version, claim)?;
        let operation = self.operation_identity(ledger, &work_version, claim)?;
        if let Some(holder) = self.holder(ledger, &work_version) {
            return if holder.operation == operation {
                Ok(super::schema::HostReservationPlan::Retained(holder.clone()))
            } else {
                Err(super::schema::err(
                    "host_owner_duplicate",
                    "work already holds a host reservation under another operation",
                ))
            };
        }
        self.ensure_fresh_and_available(ledger, &work_version, now_ms)?;
        let expires_at_ms = item
            .deadline_ms
            .min(lease_until_ms)
            .min(now_ms.saturating_add(self.owner.reservation_ttl_ms));
        if expires_at_ms <= now_ms {
            return Err(super::schema::err(
                "host_owner_expired",
                "claim lease or work deadline leaves no reservation window",
            ));
        }
        Ok(super::schema::HostReservationPlan::Request(
            kiln_ci_core::fair_admission::OwnerReservation {
                version: kiln_ci_core::fair_admission::ADMISSION_VERSION,
                operation,
                provider: self.owner.provider.clone(),
                generation: self.owner.generation,
                work_version,
                claim: claim.clone(),
                account: item.account.clone(),
                kind: kiln_ci_core::fair_admission::ChargeKind::Execution,
                subject: self.subject_identity(claim)?,
                accounting_basis: self.accounting_basis()?,
                serving_bounds: None,
                amounts: self.per_work.clone(),
                expires_at_ms,
                state: kiln_ci_core::fair_admission::ReservationState::Tentative,
                receipt: None,
            },
        ))
    }

    fn queued_item_for_claim<'a>(
        &self,
        ledger: &'a kiln_ci_core::fair_admission::AdmissionLedger,
        work_version: &crate::types::ContentId,
        claim: &kiln_ci_core::fair_admission::ClaimRef,
    ) -> crate::types::CoreResult<&'a kiln_ci_core::fair_admission::QueueItem> {
        let item = ledger.items.get(work_version).ok_or_else(|| {
            super::schema::err(
                "host_owner_unqueued",
                "work is not queued under this host owner",
            )
        })?;
        if item.required_owners.get(&self.owner.provider)
            != Some(&kiln_ci_core::fair_admission::ChargeKind::Execution)
            || item.account != self.account_identity()?
        {
            return Err(super::schema::err(
                "host_owner_unqueued",
                "queued work does not require this host owner",
            ));
        }
        if item.claim.as_ref() != Some(claim) {
            return Err(super::schema::err(
                "host_owner_claim",
                "queue claim differs from the reserving attempt/fence",
            ));
        }
        Ok(item)
    }

    fn ensure_fresh_and_available(
        &self,
        ledger: &kiln_ci_core::fair_admission::AdmissionLedger,
        work_version: &crate::types::ContentId,
        now_ms: u64,
    ) -> crate::types::CoreResult<()> {
        let is_fresh = ledger.eligibility.get(work_version).is_some_and(|input| {
            input.provider == self.owner.provider
                && input.generation == self.owner.generation
                && input.reason == kiln_ci_core::fair_admission::AdmissionReason::Eligible
                && input.observed_at_ms <= now_ms
                && now_ms.saturating_sub(input.observed_at_ms) <= self.limits.max_observation_age_ms
                && input.valid_until_ms > now_ms
        });
        if !is_fresh {
            return Err(super::schema::err(
                "host_owner_stale",
                "no fresh eligible observation of this owner generation for the work",
            ));
        }
        let projected =
            kiln_ci_core::fair_admission::add(&self.occupied(ledger, None)?, &self.per_work)?;
        if !self.fits(&projected) {
            return Err(super::schema::err(
                "host_owner_capacity",
                "registered host capacity is held by other reservations",
            ));
        }
        Ok(())
    }
}
