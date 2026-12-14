impl super::super::AttemptLedger {
    /// Admit one complete candidate handoff and freeze it on the attempt.
    ///
    /// The exact work/version, attempt/fence, base, candidate/tree, paths,
    /// acceptance digest, verification profile and evidence are checked before
    /// the attempt becomes `candidate-produces`. Repeating the same handoff is
    /// idempotent; a different handoff is refused.
    // r[impl kiln.implementation.candidate_handoff]
    pub fn admit_candidate_handoff(
        &mut self,
        work: &crate::ImplementationWork,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        handoff: &crate::CandidateHandoff,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        let existing = self.authorized(identity, fence, now_ms)?;
        if let Some(existing) = &existing.handoff {
            if existing == handoff {
                let attempt = self.authorized(identity, fence, now_ms)?;
                return crate::admit_candidate_handoff(work, attempt, handoff);
            }
            return Err(super::refusal(
                "implementation_candidate_handoff",
                "attempt.handoff",
                "attempt already retains a different candidate handoff",
            ));
        }
        if existing.phase != super::super::AttemptPhase::Executing {
            return Err(super::refusal(
                "implementation_attempt_phase",
                "attempt.phase",
                "attempt phase does not admit this transition",
            ));
        }
        let digest = {
            let attempt = self.authorized(identity, fence, now_ms)?;
            crate::admit_candidate_handoff(work, attempt, handoff)?
        };
        let attempt = self.attempt_mut(identity)?;
        attempt.candidate = Some(handoff.candidate.clone());
        attempt.handoff = Some(handoff.clone());
        attempt.phase = super::super::AttemptPhase::CandidateProduced;
        Ok(digest)
    }

    /// Read the retained candidate handoff for one attempt.
    #[must_use]
    pub fn candidate_handoff(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::CandidateHandoff> {
        self.get(identity)
            .and_then(|attempt| attempt.handoff.as_ref())
    }

    fn transition_single_phase(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        from: super::super::AttemptPhase,
        to: super::super::AttemptPhase,
        candidate: Option<&crate::types::ExternalRef>,
    ) -> crate::types::CoreResult<()> {
        self.require_phase(identity, fence, now_ms, &[from])?;
        if let Some(candidate_ref) = candidate {
            candidate_ref.validate()?;
        }
        let attempt = self.attempt_mut(identity)?;
        if let Some(candidate_ref) = candidate {
            attempt.candidate = Some(candidate_ref.clone());
        }
        attempt.phase = to;
        Ok(())
    }

    /// Record exactly one produced candidate.
    // r[impl kiln.implementation.attempt_states]
    pub fn produce_candidate(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
        candidate: &crate::types::ExternalRef,
    ) -> crate::types::CoreResult<()> {
        self.transition_single_phase(
            identity,
            fence,
            now_ms,
            super::super::AttemptPhase::Executing,
            super::super::AttemptPhase::CandidateProduced,
            Some(candidate),
        )
    }

    /// Begin independent verification of the produced candidate.
    // r[impl kiln.implementation.attempt_states]
    pub fn begin_verification(
        &mut self,
        identity: &crate::types::ContentId,
        fence: u64,
        now_ms: u64,
    ) -> crate::types::CoreResult<()> {
        self.transition_single_phase(
            identity,
            fence,
            now_ms,
            super::super::AttemptPhase::CandidateProduced,
            super::super::AttemptPhase::Verifying,
            None,
        )
    }

    /// Record independent verification evidence and complete the attempt.
    ///
    /// The receipt must bind the retained handoff and exact canonical CI run.
    /// Repeating an equal receipt is idempotent; a different receipt is refused.
    // r[impl kiln.implementation.verification]
    pub fn record_verification(
        &mut self,
        input: super::super::RecordVerificationInput<'_>,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        let existing = self.get(input.identity).ok_or_else(|| {
            super::refusal(
                "implementation_attempt_missing",
                "attempt.identity",
                "attempt is not retained",
            )
        })?;
        if existing.fence != input.fence {
            return Err(super::refusal(
                "implementation_fence_stale",
                "attempt.fence",
                "attempt fence is stale",
            ));
        }
        if let Some(retained) = &existing.verification {
            if retained == input.verification {
                let digest = crate::admit_candidate_verification(
                    input.work,
                    existing,
                    input.handoff,
                    input.verification,
                )?;
                self.attempt_mut(input.identity)?.verification_outcome =
                    Some(crate::VerificationOutcome::Verified);
                return Ok(digest);
            }
            return Err(super::refusal(
                "implementation_verification_conflict",
                "attempt.verification",
                "attempt already retains different verification evidence",
            ));
        }
        self.require_phase(
            input.identity,
            input.fence,
            input.now_ms,
            &[super::super::AttemptPhase::Verifying],
        )?;
        let stored = self.candidate_handoff(input.identity).ok_or_else(|| {
            super::refusal(
                "implementation_candidate_handoff_missing",
                "attempt.handoff",
                "verification requires the retained candidate handoff",
            )
        })?;
        if stored != input.handoff {
            return Err(super::refusal(
                "implementation_candidate_handoff",
                "attempt.handoff",
                "verification handoff differs from the retained handoff",
            ));
        }
        let digest = {
            let attempt = self.authorized(input.identity, input.fence, input.now_ms)?;
            crate::admit_candidate_verification(
                input.work,
                attempt,
                input.handoff,
                input.verification,
            )?
        };
        let canonical_key = {
            let attempt = self.attempt_mut(input.identity)?;
            attempt.verification = Some(input.verification.clone());
            attempt.verification_outcome = Some(crate::VerificationOutcome::Verified);
            attempt.phase = super::super::AttemptPhase::Verified;
            attempt.ended_at_ms = Some(input.now_ms);
            attempt.canonical_key.clone()
        };
        self.clear_current(&canonical_key);
        Ok(digest)
    }

    /// Read the retained verification evidence for one attempt.
    #[must_use]
    pub fn verification_receipt(
        &self,
        identity: &crate::types::ContentId,
    ) -> Option<&crate::CandidateVerification> {
        self.get(identity)
            .and_then(|attempt| attempt.verification.as_ref())
    }
}
