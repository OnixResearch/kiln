use alloc::string::ToString;

impl super::super::AttemptLedger {
    /// Reserve one provider dispatch before transport.
    ///
    /// The same plan and profile are idempotent. A different plan or profile
    /// for the current attempt, a stale fence, or an expired lease is refused.
    // r[impl kiln.implementation.dispatch_reservation]
    pub fn reserve_dispatch(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        plan: &crate::types::ContentId,
        provider_profile: &crate::types::ProviderProfileId,
    ) -> crate::types::CoreResult<super::super::DispatchReservation> {
        self.require_phase(
            identity,
            fence,
            now_ms,
            &[
                super::super::AttemptPhase::Claimed,
                super::super::AttemptPhase::Executing,
            ],
        )?;
        let attempt = self.attempt_mut(identity)?;
        if let Some(existing) = &attempt.dispatch {
            if &existing.plan == plan && &existing.provider_profile == provider_profile {
                return Ok(existing.clone());
            }
            return Err(super::refusal(
                "implementation_dispatch_reserved",
                "attempt.dispatch",
                "attempt already reserved a different provider dispatch",
            ));
        }
        let reservation =
            super::super::DispatchReservation::new(attempt, plan, provider_profile, now_ms, None)?;
        attempt.dispatch = Some(reservation.clone());
        Ok(reservation)
    }

    /// Admit and reserve one bounded dispatch plan against this attempt.
    ///
    /// The plan identity is computed from the exact work/attempt bindings and
    /// the admitted path, effect, control and budget facts before reservation.
    // r[impl kiln.implementation.dispatch_plan] r[impl kiln.implementation.dispatch_reservation]
    pub fn reserve_dispatch_plan(
        &mut self,
        work: &crate::ImplementationWork,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        plan: &crate::ImplementationDispatchPlan,
    ) -> crate::types::CoreResult<super::super::DispatchReservation> {
        let digest = {
            let attempt = self.authorized(identity, fence, now_ms)?;
            crate::admit_dispatch_plan(work, attempt, plan)?
        };
        let reservation =
            self.reserve_dispatch(identity, fence, now_ms, &digest, &plan.provider_profile)?;
        self.dispatch_plans
            .insert(identity.as_str().to_string(), plan.clone());
        Ok(reservation)
    }

    /// Replace an unstarted interactive reservation, preserving the exact attempt and fence.
    /// The Fleet store additionally compares retained sessions and launch records atomically.
    pub fn rebind_queued_dispatch(
        &mut self,
        work: &crate::ImplementationWork,
        request: &crate::fleet_move::MoveRequest,
        now_ms: u64,
        workspace: crate::types::ContentId,
    ) -> crate::types::CoreResult<super::super::DispatchReservation> {
        let (attempt, old) = crate::fleet_move::queued_move_source(self, work, request, now_ms)?;
        if old.workspace.identity == workspace {
            return Err(super::refusal(
                "fleet_placement_source",
                "dispatch.plan",
                "queued move must change the native workspace identity",
            ));
        }
        // Preserve every other work, budget, authority and control field.
        let mut next = old.clone();
        next.workspace.identity = workspace;
        let digest = crate::admit_dispatch_plan(work, attempt, &next)?;
        let reservation = super::super::DispatchReservation::new(
            attempt,
            &digest,
            &next.provider_profile,
            now_ms,
            Some(&request.reservation),
        )?;
        self.attempt_mut(&request.attempt)?.dispatch = Some(reservation.clone());
        self.dispatch_plans
            .insert(request.attempt.as_str().to_string(), next);
        Ok(reservation)
    }

    pub fn dispatch_plan(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::ImplementationDispatchPlan> {
        self.dispatch_plan_by_identity(identity.as_str())
    }

    /// Read-only lookup for projections that already hold an exact canonical ID as text.
    pub fn dispatch_plan_by_identity(
        &self,
        identity: &str,
    ) -> Option<&crate::ImplementationDispatchPlan> {
        self.dispatch_plans.get(identity)
    }

    pub fn bind_dispatch_request(
        &mut self,
        work: &crate::ImplementationWork,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        request_digest: &crate::types::ContentId,
    ) -> crate::types::CoreResult<crate::DispatchRequestBinding> {
        let plan = self.dispatch_plans.get(identity.as_str()).ok_or_else(|| {
            super::refusal(
                "implementation_dispatch_plan_missing",
                "dispatch.plan",
                "request binding requires a retained dispatch plan",
            )
        })?;
        let attempt = self.authorized(identity, fence, now_ms)?;
        let plan_id = crate::admit_dispatch_plan(work, attempt, plan)?;
        if attempt.work_identity != work.identity()?
            || attempt.work_revision != work.revision
            || attempt
                .dispatch
                .as_ref()
                .map(|reservation| &reservation.plan)
                != Some(&plan_id)
        {
            return Err(super::refusal(
                "implementation_dispatch_binding",
                "dispatch.plan",
                "request seal does not match the exact reserved work, attempt, fence and plan",
            ));
        }
        let binding =
            crate::DispatchRequestBinding::new(identity, fence, &plan_id, request_digest)?;
        if let Some(retained) = self
            .get(identity)
            .and_then(|attempt| attempt.dispatch_request_binding.as_ref())
        {
            if retained != &binding {
                return Err(super::refusal(
                    "implementation_request_binding_conflict",
                    "dispatch.request",
                    "attempt already retains a different request byte binding",
                ));
            }
            return Ok(retained.clone());
        }
        if self.dispatch_started.contains(identity.as_str()) {
            return Err(super::refusal(
                "implementation_request_binding_late",
                "dispatch.request",
                "request binding must be persisted before transport intent",
            ));
        }
        self.attempt_mut(identity)?.dispatch_request_binding = Some(binding.clone());
        Ok(binding)
    }

    pub fn dispatch_request_binding(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::DispatchRequestBinding> {
        self.get(identity)?.dispatch_request_binding.as_ref()
    }

    /// Read the durable dispatch reservation for one attempt.
    #[must_use]
    pub fn dispatch_reservation(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&super::super::DispatchReservation> {
        self.get(identity)
            .and_then(|attempt| attempt.dispatch.as_ref())
    }
}
