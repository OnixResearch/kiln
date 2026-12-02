impl super::super::AttemptLedger {
    /// Retain immutable facts for the exact historical attempt and fence.
    /// This deliberately does not require or establish a live claim.
    // r[impl kiln.implementation.outcome_metrics.scenario.binding]
    pub fn record_worker_observation(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        observation: &crate::WorkerObservation,
    ) -> crate::types::CoreResult<()> {
        let attempt = self.attempt_mut(identity)?;
        if attempt.fence != fence {
            return Err(super::refusal(
                "implementation_fence_stale",
                "attempt.fence",
                "attempt fence is stale",
            ));
        }
        observation.validate()?;
        if let Some(retained) = &attempt.worker_observation {
            if retained == observation {
                return Ok(());
            }
            return Err(super::refusal(
                "implementation_worker_observation_conflict",
                "attempt.worker_observation",
                "attempt already retains a different worker observation",
            ));
        }
        attempt.worker_observation = Some(observation.clone());
        Ok(())
    }

    /// Retain verifier metadata without changing phase or admitting evidence.
    /// Incomplete observations may progress to an unknown canonical run;
    /// uncertainty may refine to a definitive result, never the reverse.
    pub fn record_verification_outcome(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        outcome: crate::VerificationOutcome,
    ) -> crate::types::CoreResult<()> {
        let attempt = self.attempt_mut(identity)?;
        if attempt.fence != fence {
            return Err(super::refusal(
                "implementation_fence_stale",
                "attempt.fence",
                "attempt fence is stale",
            ));
        }
        if outcome == crate::VerificationOutcome::Verified && attempt.verification.is_none() {
            return Err(super::refusal(
                "implementation_verification_evidence_missing",
                "attempt.verification_outcome",
                "verified outcome requires already admitted verification evidence",
            ));
        }
        if let Some(retained) = attempt.verification_outcome {
            if retained == outcome {
                return Ok(());
            }
            if !matches!(
                (retained, outcome),
                (
                    crate::VerificationOutcome::Incomplete,
                    crate::VerificationOutcome::Unknown
                ) | (
                    crate::VerificationOutcome::Unknown | crate::VerificationOutcome::Incomplete,
                    crate::VerificationOutcome::Verified | crate::VerificationOutcome::Rejected
                )
            ) {
                return Err(super::refusal(
                    "implementation_verification_outcome_conflict",
                    "attempt.verification_outcome",
                    "attempt already retains a conflicting verifier outcome",
                ));
            }
        }
        attempt.verification_outcome = Some(outcome);
        Ok(())
    }

    /// Opt-in observation of one attempt without retaining it.
    ///
    /// The caller decides whether to record the receipt. Observation never
    /// gates admission, verification or publication.
    // r[impl kiln.implementation.metrics]
    pub fn observe_metrics(
        &self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        usage: crate::AttemptUsage,
        traces: alloc::vec::Vec<crate::types::ExternalRef>,
    ) -> crate::types::CoreResult<crate::AttemptMetrics> {
        let attempt = self.get(identity).ok_or_else(|| {
            super::refusal(
                "implementation_attempt_missing",
                "attempt.identity",
                "attempt identity is not retained",
            )
        })?;
        if attempt.fence != fence {
            return Err(super::refusal(
                "implementation_fence_stale",
                "attempt.fence",
                "attempt fence is stale",
            ));
        }
        crate::AttemptMetrics::observe(attempt, now_ms, usage, traces)
    }

    /// Record the first opt-in metrics receipt for an attempt.
    ///
    /// Repeating the call returns the retained receipt; it never overwrites
    /// history or changes attempt state.
    // r[impl kiln.implementation.metrics]
    pub fn record_metrics(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        usage: crate::AttemptUsage,
        traces: alloc::vec::Vec<crate::types::ExternalRef>,
    ) -> crate::types::CoreResult<crate::AttemptMetrics> {
        if let Some(existing) = self
            .get(identity)
            .and_then(|attempt| attempt.metrics.clone())
        {
            if existing.fence != fence {
                return Err(super::refusal(
                    "implementation_fence_stale",
                    "attempt.fence",
                    "attempt fence is stale",
                ));
            }
            return Ok(existing);
        }
        let metrics = self.observe_metrics(identity, fence, now_ms, usage, traces)?;
        let attempt = self.attempt_mut(identity)?;
        attempt.metrics = Some(metrics.clone());
        Ok(metrics)
    }

    /// Read the retained metrics receipt for one attempt.
    #[must_use]
    pub fn metrics(&self, identity: &crate::types::ContentId) -> Option<&crate::AttemptMetrics> {
        self.get(identity)
            .and_then(|attempt| attempt.metrics.as_ref())
    }

    /// Bind the admitted authority lineage of the current active attempt.
    ///
    /// The binding must recompute and name exactly this attempt's work,
    /// version, identity and fence. Repeating the same binding is idempotent; a
    /// different binding is refused, since a scope change needs a new grant and
    /// identity. A first binding requires the attempt to hold the current,
    /// unexpired claim, so a lease-expired or replaced attempt binds nothing.
    ///
    /// # Errors
    /// Returns the binding diagnostic, or a refusal for a missing, inactive,
    /// expired, replaced or different attempt, or an already different binding.
    // r[impl kiln.attempt.grant_lineage.attempt]
    pub fn bind_authority(
        &mut self,
        identity: &crate::types::ContentId,
        binding: crate::grant::AttemptAuthorityBinding,
        now_ms: u64,
    ) -> crate::types::CoreResult<()> {
        binding.validate()?;
        let attempt = self.get(identity).ok_or_else(|| {
            super::refusal(
                "implementation_attempt_missing",
                "attempt.identity",
                "attempt identity is not retained",
            )
        })?;
        if binding.attempt != attempt.identity
            || binding.work != attempt.work_identity
            || binding.work_version != attempt.work_revision
            || binding.fence != attempt.fence
        {
            return Err(super::refusal(
                "implementation_authority_lineage",
                "attempt.authority",
                "authority binding names another attempt, work version or fence",
            ));
        }
        match &attempt.authority {
            Some(existing) if *existing == binding => return Ok(()),
            Some(_) => {
                return Err(super::refusal(
                    "implementation_authority_rebind",
                    "attempt.authority",
                    "attempt authority is already bound to a different grant",
                ));
            }
            None if !attempt.phase.is_active() => {
                return Err(super::refusal(
                    "implementation_authority_inactive",
                    "attempt.authority",
                    "only an active attempt admits an authority binding",
                ));
            }
            None => {}
        }
        self.require_active(identity, binding.fence, now_ms)?;
        self.attempt_mut(identity)?.authority = Some(binding);
        Ok(())
    }

    /// Read the admitted authority binding of one attempt.
    #[must_use]
    pub fn authority(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::grant::AttemptAuthorityBinding> {
        self.get(identity)
            .and_then(|attempt| attempt.authority.as_ref())
    }
}
