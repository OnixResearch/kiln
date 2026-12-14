impl super::super::AttemptLedger {
    /// Whether a result for this attempt may still be admitted.
    #[must_use]
    pub fn is_current(&self, identity: &crate::types::ContentId, fence: u64, now_ms: u64) -> bool {
        self.get(identity).is_some_and(|attempt| {
            attempt.fence == fence
                && attempt.phase.is_active()
                && attempt.lease_until_ms > now_ms
                && self
                    .current
                    .get(attempt.canonical_key.as_str())
                    .is_some_and(|current| current == identity.as_str())
        })
    }

    /// Verify terminal candidate authority independently of the worker lease.
    /// A superseded/replaced attempt cannot publish a previously valid result.
    pub fn authorize_publication(
        &self,
        identity: &crate::types::ContentId,
        fence: u64,
    ) -> crate::types::CoreResult<&super::super::ImplementationAttempt> {
        let attempt = self.authorized_fence(identity, fence)?;
        if attempt.phase != super::super::AttemptPhase::Verified {
            return Err(super::refusal(
                "implementation_attempt_unverified",
                "attempt.phase",
                "publication requires an independently verified attempt",
            ));
        }
        Ok(attempt)
    }

    pub(in super::super) fn authorized_fence(
        &self,
        identity: &crate::types::ContentId,
        fence: u64,
    ) -> crate::types::CoreResult<&super::super::ImplementationAttempt> {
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
        if attempt.superseded_by.is_some()
            || self.attempts.values().any(|other| {
                other.canonical_key == attempt.canonical_key && other.fence > attempt.fence
            })
        {
            return Err(super::refusal(
                "implementation_fence_stale",
                "attempt.fence",
                "attempt was superseded or replaced and cannot publish",
            ));
        }
        Ok(attempt)
    }

    pub(in super::super) fn authorized(
        &self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
    ) -> crate::types::CoreResult<&super::super::ImplementationAttempt> {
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
        if attempt.lease_until_ms <= now_ms {
            return Err(super::refusal(
                "implementation_lease_expired",
                "attempt.lease",
                "attempt lease has expired",
            ));
        }
        if !self.is_current(identity, fence, now_ms) {
            return Err(super::refusal(
                "implementation_fence_stale",
                "attempt.fence",
                "attempt no longer owns the current active claim",
            ));
        }
        Ok(attempt)
    }

    fn require_phase_predicate(
        &self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        matches_phase: impl FnOnce(super::super::AttemptPhase) -> bool,
        code: &'static str,
        message: &'static str,
    ) -> crate::types::CoreResult<()> {
        let attempt = self.authorized(identity, fence, now_ms)?;
        if !matches_phase(attempt.phase) {
            return Err(super::refusal(code, "attempt.phase", message));
        }
        Ok(())
    }

    pub(in super::super) fn require_active(
        &self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
    ) -> crate::types::CoreResult<()> {
        self.require_phase_predicate(
            identity,
            fence,
            now_ms,
            super::super::AttemptPhase::is_active,
            "implementation_attempt_terminal",
            "attempt is not active",
        )
    }

    pub(in super::super) fn require_phase(
        &self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        allowed: &[super::super::AttemptPhase],
    ) -> crate::types::CoreResult<()> {
        self.require_phase_predicate(
            identity,
            fence,
            now_ms,
            |phase| allowed.contains(&phase),
            "implementation_attempt_phase",
            "attempt phase does not admit this transition",
        )
    }

    pub(in super::super) fn attempt_mut(
        &mut self,
        identity: &crate::types::ContentId,
    ) -> crate::types::CoreResult<&mut super::super::ImplementationAttempt> {
        self.attempts.get_mut(identity.as_str()).ok_or_else(|| {
            super::refusal(
                "implementation_attempt_missing",
                "attempt.identity",
                "attempt identity is not retained",
            )
        })
    }

    pub(in super::super) fn clear_current(&mut self, canonical_key: &crate::types::ContentId) {
        self.current.remove(canonical_key.as_str());
    }

    /// Refuse an out-of-band workflow acknowledgement for a bound attempt.
    pub(super) fn require_bound_transport_start(
        &self,
        identity: &crate::types::ContentId,
    ) -> crate::types::CoreResult<()> {
        if self.transport_bound.contains(identity.as_str())
            && !self.dispatch_started.contains(identity.as_str())
        {
            return Err(super::refusal(
                "implementation_transport_start_required",
                "attempt.dispatch",
                "this attempt's owner admits only a dispatch route that records the transport start before any spawn or delivery",
            ));
        }
        Ok(())
    }

    /// A provider workflow execution identity binds at most one attempt.
    // r[impl kiln.implementation.execution_identity]
    pub(super) fn refuse_crossed_run(
        &self,
        identity: &crate::types::ContentId,
        run: &crate::types::ExternalRef,
    ) -> crate::types::CoreResult<()> {
        if self
            .attempts
            .values()
            .any(|attempt| attempt.identity != *identity && attempt.workflow.as_ref() == Some(run))
        {
            return Err(super::refusal(
                "implementation_dispatch_crossed",
                "attempt.workflow",
                "the workflow run is already recorded on another attempt",
            ));
        }
        Ok(())
    }
}
