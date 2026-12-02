use alloc::string::ToString;

impl super::super::AttemptLedger {
    pub fn attempts(&self) -> impl Iterator<Item = &super::super::ImplementationAttempt> {
        self.attempts.values()
    }

    pub fn get(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&super::super::ImplementationAttempt> {
        self.attempts.get(identity.as_str())
    }

    /// Canonical work key currently holding the claim, if any.
    pub fn current(
        &self,
        canonical_key: &crate::types::ContentId,
    ) -> Option<&super::super::ImplementationAttempt> {
        let identity = self.current.get(canonical_key.as_str())?;
        self.attempts.get(identity)
    }

    /// Number of attempts already consumed against `canonical_key`'s budget.
    #[must_use]
    pub fn consumed_attempts(&self, canonical_key: &crate::types::ContentId) -> u8 {
        self.consumed
            .get(canonical_key.as_str())
            .copied()
            .unwrap_or(0)
    }

    /// Claim eligible work exactly once. A second scheduler receives no claim.
    ///
    /// A claim is admitted only when the work is complete, no lease is active,
    /// and the lineage still has attempt budget. The caller freezes the base
    /// revision in provider reservation; this ledger freezes the work revision
    /// and identity.
    // r[impl kiln.implementation.claim] r[impl kiln.implementation.fencing]
    pub fn claim(
        &mut self,
        work: &crate::ImplementationWork,
        now_ms: u64,
        lease_ms: u64,
    ) -> crate::types::CoreResult<super::super::ImplementationAttempt> {
        if lease_ms == 0 || lease_ms > super::super::MAX_LEASE_MS {
            return Err(refusal(
                "implementation_lease_bound",
                "attempt.lease_ms",
                "attempt lease is zero or exceeds its bound",
            ));
        }
        let canonical_key = work.canonical_key()?;
        let work_identity = work.identity()?;
        let ordinal =
            self.validate_claim_preconditions(work, &canonical_key, &work_identity, now_ms)?;
        self.fence_counter = self.fence_counter.checked_add(1).ok_or_else(|| {
            refusal(
                "implementation_fence_exhausted",
                "attempt.fence",
                "the fence counter is exhausted",
            )
        })?;
        let fence = self.fence_counter;
        let identity = derive_identity(&canonical_key, ordinal, fence)?;
        let attempt = super::super::ImplementationAttempt {
            schema: super::super::ATTEMPT_SCHEMA.to_string(),
            identity: identity.clone(),
            canonical_key: canonical_key.clone(),
            work_identity,
            work_revision: work.revision,
            base: work.base.clone(),
            ordinal,
            fence,
            lease_until_ms: now_ms.saturating_add(lease_ms),
            claimed_at_ms: now_ms,
            ended_at_ms: None,
            phase: super::super::AttemptPhase::Claimed,
            dispatch: None,
            dispatch_request_binding: None,
            workflow: None,
            candidate: None,
            handoff: None,
            verification: None,
            publication: None,
            metrics: None,
            worker_observation: None,
            verification_outcome: None,
            failure: None,
            cause: None,
            superseded_by: None,
            authority: None,
        };
        self.consumed
            .insert(canonical_key.as_str().to_string(), ordinal);
        self.current.insert(
            canonical_key.as_str().to_string(),
            identity.as_str().to_string(),
        );
        self.attempts
            .insert(identity.as_str().to_string(), attempt.clone());
        Ok(attempt)
    }

    fn validate_claim_preconditions(
        &self,
        work: &crate::ImplementationWork,
        canonical_key: &crate::types::ContentId,
        work_identity: &crate::types::ContentId,
        now_ms: u64,
    ) -> crate::types::CoreResult<u8> {
        if self.attempts.values().any(|attempt| {
            attempt.canonical_key == *canonical_key
                && attempt.failure == Some(super::super::FailureClass::Unknown)
                && !self
                    .resolved_unknown
                    .contains_key(attempt.identity.as_str())
        }) {
            return Err(refusal(
                "implementation_reconciliation_required",
                "attempt.workflow",
                "an unknown provider outcome must be reconciled before another attempt",
            ));
        }
        if let Some(active) = self.current(canonical_key)
            && active.phase.is_active()
            && active.lease_until_ms > now_ms
        {
            return Err(refusal(
                "implementation_already_claimed",
                "attempt.claim",
                "work already has a current implementation claim",
            ));
        }
        if self.attempts.values().any(|attempt| {
            attempt.canonical_key == *canonical_key
                && attempt.work_identity == *work_identity
                && attempt.phase == super::super::AttemptPhase::Verified
        }) {
            return Err(refusal(
                "implementation_already_verified",
                "attempt.claim",
                "work version already has a verified implementation attempt",
            ));
        }
        let consumed = self
            .consumed
            .get(canonical_key.as_str())
            .copied()
            .unwrap_or(0);
        if consumed >= work.budget.attempts {
            return Err(refusal(
                "implementation_budget_exhausted",
                "attempt.budget",
                "the work lineage exhausted its reviewed attempt budget",
            ));
        }
        consumed.checked_add(1).ok_or_else(|| {
            refusal(
                "implementation_attempt_ordinal",
                "attempt.ordinal",
                "attempt ordinal is exhausted",
            )
        })
    }

    /// Extend a live claim. An expired or stale fence is refused.
    // r[impl kiln.implementation.fencing]
    pub fn renew(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        lease_ms: u64,
    ) -> crate::types::CoreResult<u64> {
        if lease_ms == 0 || lease_ms > super::super::MAX_LEASE_MS {
            return Err(refusal(
                "implementation_lease_bound",
                "attempt.lease_ms",
                "attempt lease is zero or exceeds its bound",
            ));
        }
        let attempt = self.authorized(identity, fence, now_ms)?;
        if !attempt.phase.is_active() {
            return Err(refusal(
                "implementation_attempt_terminal",
                "attempt.phase",
                "a terminal attempt cannot renew its lease",
            ));
        }
        let lease_until_ms = now_ms.saturating_add(lease_ms);
        let attempt = self.attempt_mut(identity)?;
        attempt.lease_until_ms = lease_until_ms;
        Ok(lease_until_ms)
    }
}

pub(super) fn derive_identity(
    canonical_key: &crate::types::ContentId,
    ordinal: u8,
    fence: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    push(&mut bytes, super::super::ATTEMPT_SCHEMA)?;
    push(&mut bytes, canonical_key.as_str())?;
    bytes.push(ordinal);
    bytes.extend_from_slice(&fence.to_be_bytes());
    crate::types::ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
}

pub(super) fn push(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
) -> crate::types::CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        refusal(
            "implementation_attempt_encoding",
            "attempt.identity",
            "attempt identity input is over its bound",
        )
    })?;
    bytes.extend(length.to_be_bytes());
    bytes.extend(value.as_bytes().iter().copied());
    Ok(())
}

pub(super) fn bounded_cause(cause: &str) -> crate::types::CoreResult<alloc::string::String> {
    if cause.is_empty() || cause.len() > 512 || cause.contains('\0') {
        return Err(refusal(
            "implementation_attempt_cause",
            "attempt.cause",
            "attempt cause is empty, oversized or malformed",
        ));
    }
    Ok(cause.to_string())
}

pub(super) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
