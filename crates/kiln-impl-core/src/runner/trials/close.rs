use alloc::string::ToString;

impl super::AttemptLedger {
    fn close_with_cause(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        phase: super::AttemptPhase,
        failure: Option<super::FailureClass>,
        cause: &str,
    ) -> crate::types::CoreResult<()> {
        self.require_active(identity, fence, now_ms)?;
        let canonical_key = {
            let attempt = self.attempt_mut(identity)?;
            attempt.phase = phase;
            attempt.ended_at_ms = Some(now_ms);
            if let Some(class) = failure {
                attempt.failure = Some(class);
            }
            attempt.cause = Some(super::ops::bounded_cause(cause)?);
            attempt.canonical_key.clone()
        };
        self.clear_current(&canonical_key);
        Ok(())
    }

    /// Record a structured implementation or infrastructure failure.
    // r[impl kiln.implementation.attempt_states]
    pub fn fail(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        class: super::FailureClass,
        cause: &str,
    ) -> crate::types::CoreResult<()> {
        self.close_with_cause(
            identity,
            fence,
            now_ms,
            super::AttemptPhase::Failed,
            Some(class),
            cause,
        )
    }

    /// Record a blocked disposition with a structured cause. A blocked attempt
    /// consumes its budget and never produces a candidate.
    // r[impl kiln.implementation.attempt_states]
    pub fn block(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> crate::types::CoreResult<()> {
        self.close_with_cause(
            identity,
            fence,
            now_ms,
            super::AttemptPhase::Blocked,
            None,
            cause,
        )
    }

    /// Cancel the active attempt. The fence is revoked immediately.
    // r[impl kiln.implementation.attempt_states]
    pub fn cancel(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        cause: &str,
    ) -> crate::types::CoreResult<()> {
        self.require_active(identity, fence, now_ms)?;
        let needs_reconciliation = self.dispatch_started.contains(identity.as_str())
            || self
                .get(identity)
                .is_some_and(|attempt| attempt.workflow.is_some());
        let canonical_key = {
            let attempt = self.attempt_mut(identity)?;
            attempt.phase = super::AttemptPhase::Cancelled;
            attempt.ended_at_ms = Some(now_ms);
            attempt.cause = Some(super::ops::bounded_cause(cause)?);
            if needs_reconciliation {
                // Revoking the claim does not prove that provider resources stopped.
                attempt.failure = Some(super::FailureClass::Unknown);
            }
            attempt.canonical_key.clone()
        };
        self.clear_current(&canonical_key);
        Ok(())
    }

    /// Expire every lease that ended at or before `now_ms`.
    ///
    /// Expired attempts are blocked with a lease-expired cause, their fence is
    /// revoked, and a replacement may claim the work. An old worker returning
    /// afterwards fails [`Self::authorized`] because the current fence differs.
    // r[impl kiln.implementation.lease]
    pub fn expire(
        &mut self,
        now_ms: u64,
    ) -> crate::types::CoreResult<alloc::vec::Vec<crate::types::ContentId>> {
        let identities: alloc::vec::Vec<crate::types::ContentId> = self
            .attempts
            .values()
            .filter(|attempt| attempt.phase.is_active() && attempt.lease_until_ms <= now_ms)
            .map(|attempt| attempt.identity.clone())
            .collect();
        let mut expired = alloc::vec::Vec::with_capacity(identities.len());
        for identity in identities {
            let is_unacknowledged = self.dispatch_started.contains(identity.as_str())
                && self.get(&identity).is_some_and(|attempt| {
                    attempt.workflow.is_none()
                        || attempt.dispatch.as_ref().is_some_and(|reservation| {
                            reservation.provider_profile.as_str()
                                == crate::INTERACTIVE_PROVIDER_PROFILE
                        })
                });
            let canonical_key = {
                let attempt = self.attempt_mut(&identity)?;
                attempt.phase = super::AttemptPhase::Blocked;
                attempt.ended_at_ms = Some(now_ms);
                attempt.cause = Some("lease_expired".to_string());
                if is_unacknowledged {
                    attempt.failure = Some(super::FailureClass::Unknown);
                    attempt.cause = Some("dispatch_outcome_unknown".to_string());
                }
                attempt.canonical_key.clone()
            };
            self.clear_current(&canonical_key);
            expired.push(identity);
        }
        Ok(expired)
    }

    /// Apply the configured supersession rule to one newer work revision.
    ///
    /// The active attempt's frozen work revision is never mutated. With
    /// `AbortActive` the old fence is revoked; with `FinishActive` the attempt
    /// may finish but records the superseding revision.
    // r[impl kiln.implementation.supersession]
    pub fn supersede(
        &mut self,
        canonical_key: &crate::types::ContentId,
        new_revision: u64,
        rule: super::SupersessionRule,
        now_ms: u64,
    ) -> crate::types::CoreResult<Option<crate::types::ContentId>> {
        let Some(active) = self.current(canonical_key).cloned() else {
            return Ok(None);
        };
        if active.work_revision >= new_revision {
            return Ok(None);
        }
        match rule {
            super::SupersessionRule::AbortActive => {
                // Revoking the fence does not observe a started worker stop.
                let is_started = self.dispatch_started.contains(active.identity.as_str())
                    || active.workflow.is_some();
                let attempt = self.attempt_mut(&active.identity)?;
                attempt.phase = super::AttemptPhase::Superseded;
                attempt.ended_at_ms = Some(now_ms);
                attempt.superseded_by = Some(new_revision);
                if is_started
                    && attempt.failure.is_none()
                    && attempt.candidate.is_none()
                    && attempt.handoff.is_none()
                    && attempt.worker_observation.is_none()
                {
                    attempt.failure = Some(super::FailureClass::Unknown);
                }
                self.clear_current(canonical_key);
            }
            super::SupersessionRule::FinishActive => {
                let attempt = self.attempt_mut(&active.identity)?;
                attempt.superseded_by = Some(new_revision);
            }
        }
        Ok(Some(active.identity))
    }

    /// Retain an independently observed provider termination after an unknown
    /// outcome. This does not accept a candidate or refund consumed budget.
    // r[impl kiln.implementation.unknown_barrier]
    pub fn reconcile_unknown(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        termination: &crate::types::ExternalRef,
    ) -> crate::types::CoreResult<()> {
        termination.validate()?;
        let attempt = self.get(identity).ok_or_else(|| {
            super::ops::refusal(
                "implementation_attempt_missing",
                "attempt.identity",
                "attempt is not retained",
            )
        })?;
        if attempt.fence != fence || attempt.failure != Some(super::FailureClass::Unknown) {
            return Err(super::ops::refusal(
                "implementation_reconciliation_binding",
                "attempt.fence",
                "termination observation does not bind an unknown attempt and fence",
            ));
        }
        if let Some(existing) = self.resolved_unknown.get(identity.as_str()) {
            if existing == termination {
                return Ok(());
            }
            return Err(super::ops::refusal(
                "implementation_reconciliation_conflict",
                "attempt.workflow",
                "a different termination observation is already retained",
            ));
        }
        self.resolved_unknown
            .insert(identity.as_str().to_string(), termination.clone());
        Ok(())
    }

    /// Unknown provider outcomes requiring independent termination observation.
    pub fn unresolved(&self) -> impl Iterator<Item = &super::ImplementationAttempt> {
        self.attempts.values().filter(|attempt| {
            attempt.failure == Some(super::FailureClass::Unknown)
                && !self
                    .resolved_unknown
                    .contains_key(attempt.identity.as_str())
        })
    }

    /// Whether an independent termination observation was reconciled for this
    /// unknown attempt.
    #[must_use]
    pub fn termination_observed(&self, identity: &crate::types::ContentId) -> bool {
        self.resolved_unknown.contains_key(identity.as_str())
    }
}
