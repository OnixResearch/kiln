//! Engine entrypoints for executing and ingesting independent verification runs.

impl crate::engine::Engine {
    /// Execute the actual frozen profile in the controller-owned verifier and
    /// journal its real observation before admitting the current implementation.
    /// HTTP/CLI callers select only the current attempt; profile/authority must
    /// come from trusted service configuration, never from a worker request.
    // r[impl kiln.implementation.outcome_metrics.scenario.authority]
    pub fn verify_implementation_candidate(
        &mut self,
        ledger: &mut kiln_implementer::Implementer,
        attempt_id: &kiln_core::types::ContentId,
        fence: u64,
        profile: &kiln_implementer::verification::VerificationProfile,
        authority: &kiln_implementer::verification::VerifierAuthority,
    ) -> Result<kiln_core::implementation::CandidateVerification, String> {
        let profile_id = profile.identity()?;
        if let Some(retained) = self.retained_implementation(
            ledger,
            &super::replay::RetainedLookup {
                attempt_id,
                fence,
                profile: &profile_id,
                authority,
            },
        )? {
            return Ok(retained);
        }
        let attempt =
            ledger.authorize_current(attempt_id, fence, crate::engine::host_time_ms()?)?;
        let work = ledger.active_work(attempt_id, fence, crate::engine::host_time_ms()?)?;
        let handoff = ledger
            .candidate_handoff(attempt_id)?
            .ok_or("candidate handoff is not retained")?;
        ledger.begin_verification(attempt_id, fence, crate::engine::host_time_ms()?)?;
        let executed = match kiln_implementer::verification::verify_candidate(
            &work, &attempt, &handoff, profile, authority,
        ) {
            Ok(executed) => executed,
            Err(error) => {
                ledger.record_verification_outcome(
                    attempt_id,
                    fence,
                    kiln_core::implementation::VerificationOutcome::Incomplete,
                )?;
                return Err(error);
            }
        };
        self.record_implementation_verification(ledger, &executed, attempt_id, fence)
    }

    /// Ingest only the non-deserializable product of real trusted execution.
    /// Retained native SourceResolution remains untouched. Only the returned
    /// implementation envelope projects its explicitly enrolled repository alias.
    pub fn record_implementation_verification(
        &mut self,
        ledger: &mut kiln_implementer::Implementer,
        executed: &kiln_implementer::verification::VerificationRun,
        attempt_id: &kiln_core::types::ContentId,
        fence: u64,
    ) -> Result<kiln_core::implementation::CandidateVerification, String> {
        if self.storage_failed {
            return Err("durable canonical CI state is unavailable".into());
        }
        let ctx = super::ingest::load_context(self, ledger, executed, attempt_id, fence)?;
        let profile_id = executed.profile().identity()?;
        if let Some(retained) = self.retained_implementation(
            ledger,
            &super::replay::RetainedLookup {
                attempt_id,
                fence,
                profile: &profile_id,
                authority: executed.authority(),
            },
        )? {
            if retained.run.run_id != ctx.run_id {
                return Err("attempt already admitted another canonical run".into());
            }
            return Ok(retained);
        }
        ledger.authorize_current(attempt_id, fence, crate::engine::host_time_ms()?)?;
        let (admission, checks, native_unmet) =
            super::ingest::resolve_checks(executed, &ctx, self.profile.bounds.max_artifact_bytes)?;
        let (assembly, is_unknown) = assemble_run(&ctx, executed, &checks, &admission)?;
        super::retain::store_or_match_existing(
            self,
            &ctx,
            executed,
            assembly,
            (&checks, native_unmet),
        )?;
        finalize_admission(
            self,
            ledger,
            &ctx,
            (attempt_id, fence),
            (admission, is_unknown),
        )
    }
}

fn assemble_run(
    ctx: &super::ingest::ExecutionContext,
    executed: &kiln_implementer::verification::VerificationRun,
    checks: &[kiln_core::change_review::CiCheck],
    admission: &Result<kiln_core::implementation::CandidateVerification, String>,
) -> Result<(super::retain::RunAssembly, bool), String> {
    let (source, pipeline, plan) = super::ingest::wire::acquire_source_and_plan(
        &ctx.project,
        &ctx.handoff,
        &ctx.run_identity,
        executed,
        checks,
    )?;
    let observed = super::ingest::wire::build_observation(
        &plan,
        &ctx.run_identity,
        executed,
        checks,
        admission.is_ok(),
    )?;
    let is_unknown = observed.is_unknown;
    let independent_receipt = admission
        .as_ref()
        .ok()
        .map(|receipt| {
            kiln_core::implementation::admit_candidate_verification(
                &ctx.work,
                &ctx.attempt,
                &ctx.handoff,
                receipt,
            )
            .map_err(super::debug_text)
        })
        .transpose()?;
    let assembly = super::retain::RunAssembly {
        source,
        pipeline,
        plan,
        observed,
        error_code: admission
            .as_ref()
            .err()
            .map(|_| "implementation_verification_unmet".into()),
        independent_receipt,
    };
    Ok((assembly, is_unknown))
}

fn finalize_admission(
    service: &crate::engine::Engine,
    ledger: &mut kiln_implementer::Implementer,
    ctx: &super::ingest::ExecutionContext,
    lease: (&kiln_core::types::ContentId, u64),
    outcome: (
        Result<kiln_core::implementation::CandidateVerification, String>,
        bool,
    ),
) -> Result<kiln_core::implementation::CandidateVerification, String> {
    let (attempt_id, fence) = lease;
    let (admission, is_unknown) = outcome;
    let canonical = service
        .code_review_ci()
        .into_iter()
        .find(|fact| fact.run_id == ctx.run_id)
        .ok_or("canonical verification projection missing")?;
    if canonical.repository != ctx.work.repository {
        return Err(
            "native canonical source repository differs from enrolled verifier acquisition".into(),
        );
    }
    if admission.is_err() {
        ledger.record_verification_outcome(
            attempt_id,
            fence,
            if is_unknown {
                kiln_core::implementation::VerificationOutcome::Unknown
            } else {
                kiln_core::implementation::VerificationOutcome::Rejected
            },
        )?;
    }
    let mut receipt = admission.map_err(|error| {
        format!(
            "canonical run {} retained unmet verification: {error}",
            ctx.run_id
        )
    })?;
    receipt.run = canonical;
    kiln_core::implementation::admit_candidate_verification(
        &ctx.work,
        &ctx.attempt,
        &ctx.handoff,
        &receipt,
    )
    .map_err(super::debug_text)?;
    ledger.record_verification(
        &ctx.work,
        attempt_id,
        fence,
        crate::engine::host_time_ms()?,
        &ctx.handoff,
        &receipt,
    )?;
    Ok(receipt)
}
