use alloc::string::ToString;

impl super::super::AttemptLedger {
    /// Require a recorded transport start before any workflow is recorded for
    /// this attempt. Idempotent.
    pub fn bind_transport_start(
        &mut self,
        identity: &crate::types::ContentId,
    ) -> crate::types::CoreResult<()> {
        self.attempt_mut(identity)?;
        self.transport_bound.insert(identity.as_str().to_string());
        Ok(())
    }

    /// Whether this attempt may record a workflow only after a transport start.
    #[must_use]
    pub fn transport_start_bound(&self, identity: &crate::types::ContentId) -> bool {
        self.transport_bound.contains(identity.as_str())
    }

    pub fn dispatch_requires_recovery(&self, identity: &crate::types::ContentId) -> bool {
        self.dispatch_started.contains(identity.as_str())
    }

    /// Mark dispatch executed and record the provider workflow run.
    ///
    /// A reservation MUST exist first. Repeating the exact same observation is
    /// idempotent. A conflicting run identity is refused rather than silently
    /// replaced.
    // r[impl kiln.implementation.dispatch] r[impl kiln.implementation.dispatch_reservation]
    pub fn start_execution(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        workflow: &crate::types::ExternalRef,
    ) -> crate::types::CoreResult<()> {
        self.require_phase(
            identity,
            fence,
            now_ms,
            &[
                super::super::AttemptPhase::Claimed,
                super::super::AttemptPhase::Executing,
            ],
        )?;
        workflow.validate()?;
        self.refuse_crossed_run(identity, workflow)?;
        self.require_bound_transport_start(identity)?;
        let attempt = self.attempt_mut(identity)?;
        if attempt.dispatch.is_none() {
            return Err(super::refusal(
                "implementation_dispatch_reservation_missing",
                "attempt.dispatch",
                "dispatch requires a durable reservation before transport",
            ));
        }
        match &attempt.workflow {
            Some(existing) if existing == workflow => return Ok(()),
            Some(_) => {
                return Err(super::refusal(
                    "implementation_dispatch_conflict",
                    "attempt.workflow",
                    "attempt already records a different workflow execution",
                ));
            }
            None => {}
        }
        attempt.workflow = Some(workflow.clone());
        attempt.phase = super::super::AttemptPhase::Executing;
        Ok(())
    }

    /// Reconcile an ambiguous dispatch without a blind duplicate.
    ///
    /// If no run was recorded, the observed run becomes the single execution.
    /// An equal observation is a no-op; a different one is refused.
    // r[impl kiln.implementation.dispatch]
    pub fn reconcile_dispatch(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        observed: &crate::types::ExternalRef,
    ) -> crate::types::CoreResult<()> {
        self.require_phase(
            identity,
            fence,
            now_ms,
            &[
                super::super::AttemptPhase::Claimed,
                super::super::AttemptPhase::Executing,
            ],
        )?;
        observed.validate()?;
        self.refuse_crossed_run(identity, observed)?;
        self.require_bound_transport_start(identity)?;
        let attempt = self.attempt_mut(identity)?;
        if attempt.dispatch.is_none() {
            return Err(super::refusal(
                "implementation_dispatch_reservation_missing",
                "attempt.dispatch",
                "dispatch reconciliation requires a durable reservation",
            ));
        }
        match &attempt.workflow {
            None => {
                attempt.workflow = Some(observed.clone());
                attempt.phase = super::super::AttemptPhase::Executing;
                Ok(())
            }
            Some(existing) if existing == observed => Ok(()),
            Some(_) => Err(super::refusal(
                "implementation_dispatch_conflict",
                "attempt.workflow",
                "reconciliation observed a different workflow execution",
            )),
        }
    }

    /// Reserve transport before dispatch. True means recovery is mandatory.
    // r[impl kiln.implementation.unknown_barrier]
    pub fn begin_dispatch_transport(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        plan: &crate::types::ContentId,
    ) -> crate::types::CoreResult<bool> {
        let attempt = self.authorized(identity, fence, now_ms)?;
        if attempt.dispatch.as_ref().map(|reserved| &reserved.plan) != Some(plan) {
            return Err(super::refusal(
                "implementation_dispatch_reservation_missing",
                "attempt.dispatch",
                "transport requires the exact durable dispatch reservation",
            ));
        }
        let binding = attempt.dispatch_request_binding.as_ref().ok_or_else(|| {
            super::refusal(
                "implementation_request_binding_missing",
                "dispatch.request",
                "dispatch requires a durable exact-request seal before any effect",
            )
        })?;
        binding.validate_for(identity, fence, plan, &binding.request_digest)?;
        Ok(!self.dispatch_started.insert(identity.as_str().to_string()))
    }

    /// End an attempt whose provider states that no worker effect of it can
    /// have started, such as a typed before-effect refusal or a recovery that
    /// closed the attempt before execution.
    ///
    /// Only a current claimed attempt with its reservation, a persisted
    /// transport intent and no recorded workflow qualifies. The attempt fails
    /// as infrastructure, never unknown, and its transport intent is cleared,
    /// so nothing remains to reconcile and the attempt cannot dispatch again.
    // r[impl kiln.implementation.lattice_cli.scenario.refusal] r[impl kiln.implementation.lattice_cli.scenario.closed]
    pub fn settle_dispatch_without_execution(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> crate::types::CoreResult<()> {
        self.require_phase(
            identity,
            fence,
            now_ms,
            &[super::super::AttemptPhase::Claimed],
        )?;
        let cause = super::bounded_cause(cause)?;
        let is_started = self.dispatch_started.contains(identity.as_str());
        let canonical_key = {
            let attempt = self.attempt_mut(identity)?;
            if attempt.dispatch.is_none() || attempt.workflow.is_some() || !is_started {
                return Err(super::refusal(
                    "implementation_settlement_binding",
                    "attempt.dispatch",
                    "only a reserved, started transport with no recorded execution settles without execution",
                ));
            }
            attempt.phase = super::super::AttemptPhase::Failed;
            attempt.ended_at_ms = Some(now_ms);
            attempt.failure = Some(super::super::FailureClass::Infrastructure);
            attempt.cause = Some(cause);
            attempt.canonical_key.clone()
        };
        self.dispatch_started.remove(identity.as_str());
        self.clear_current(&canonical_key);
        Ok(())
    }
}
