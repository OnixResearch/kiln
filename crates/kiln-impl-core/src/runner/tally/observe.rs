impl super::AttemptEffortCoverage {
    fn add(&mut self, value: &crate::ModelTurnObservation) -> crate::types::CoreResult<()> {
        match value {
            crate::ModelTurnObservation::Observed { turns } => {
                add(&mut self.complete_samples, 1)?;
                add(&mut self.complete_total, *turns)?;
            }
            crate::ModelTurnObservation::Absent { .. } => add(&mut self.absent_samples, 1)?,
            crate::ModelTurnObservation::Incomplete { turns, .. } => {
                add(&mut self.incomplete_samples, 1)?;
                add(&mut self.incomplete_lower_bound, *turns)?;
            }
        }
        Ok(())
    }

    fn complete(&self) -> bool {
        self.absent_samples == 0 && self.incomplete_samples == 0
    }
}

impl super::AttemptEffortSummary {
    fn add(
        &mut self,
        value: &crate::ModelTurnObservation,
        is_pass: bool,
    ) -> crate::types::CoreResult<()> {
        self.all.add(value)?;
        if is_pass {
            self.verified_pass.add(value)?;
        } else {
            self.nonpass.add(value)?;
        }
        Ok(())
    }

    fn finish(&mut self, verified_passes: u64) {
        self.full_window_complete = self.all.complete();
        self.complete_cohort_per_verified_pass =
            super::AttemptRatio::new(self.all.complete_total, self.verified_pass.complete_samples);
        self.complete_cohort_failed_share =
            super::AttemptRatio::new(self.nonpass.complete_total, self.all.complete_total);
        self.complete_cohort_verified_pass_mean = super::AttemptRatio::new(
            self.verified_pass.complete_total,
            self.verified_pass.complete_samples,
        );
        if self.full_window_complete {
            self.per_verified_pass =
                super::AttemptRatio::new(self.all.complete_total, verified_passes);
            self.failed_share =
                super::AttemptRatio::new(self.nonpass.complete_total, self.all.complete_total);
        }
        if self.verified_pass.complete() {
            self.verified_pass_mean =
                super::AttemptRatio::new(self.verified_pass.complete_total, verified_passes);
        }
    }
}

impl super::AttemptReportSummary {
    fn add(&mut self, attempt: &crate::ImplementationAttempt) -> crate::types::CoreResult<()> {
        add(&mut self.attempts, 1)?;
        let Some(end) = attempt.ended_at_ms else {
            if attempt.phase.is_terminal() {
                add(&mut self.terminal_without_end, 1)?;
            } else {
                add(&mut self.open, 1)?;
            }
            return Ok(());
        };
        let elapsed = end.checked_sub(attempt.claimed_at_ms).ok_or_else(|| {
            crate::types::Diagnostic::new(
                "implementation_report_time",
                "report.elapsed_ms",
                "attempt end precedes its claim",
            )
        })?;
        add(&mut self.finished, 1)?;
        // An admitted receipt and the canonical verified phase are both needed.
        // Worker completion and even Verified metadata are not verification.
        let is_pass =
            attempt.phase == crate::AttemptPhase::Verified && attempt.verification.is_some();
        if is_pass {
            add(&mut self.verified_passes, 1)?;
        } else {
            add(&mut self.nonpasses, 1)?;
        }
        self.record_observations(attempt, is_pass)?;
        self.turns.add(turns(attempt), is_pass)?;
        self.elapsed_ms.add(
            &crate::ModelTurnObservation::Observed { turns: elapsed },
            is_pass,
        )?;
        Ok(())
    }

    fn record_observations(
        &mut self,
        attempt: &crate::ImplementationAttempt,
        is_pass: bool,
    ) -> crate::types::CoreResult<()> {
        let terminal = attempt
            .worker_observation
            .as_ref()
            .map(|worker| worker.terminal);
        match terminal {
            Some(crate::WorkerTerminalState::Completed) => {
                add(&mut self.worker_terminals.completed, 1)?;
            }
            Some(crate::WorkerTerminalState::Failed) => {
                add(&mut self.worker_terminals.failed, 1)?;
            }
            Some(crate::WorkerTerminalState::Aborted) => {
                add(&mut self.worker_terminals.aborted, 1)?;
            }
            Some(crate::WorkerTerminalState::Deadline) => {
                add(&mut self.worker_terminals.deadline, 1)?;
            }
            None => add(&mut self.worker_terminals.unknown, 1)?,
        }
        match attempt.verification_outcome {
            Some(crate::VerificationOutcome::Verified) => {
                add(&mut self.verification_outcomes.verified, 1)?;
            }
            Some(crate::VerificationOutcome::Rejected) => {
                add(&mut self.verification_outcomes.rejected, 1)?;
            }
            Some(crate::VerificationOutcome::Unknown) => {
                add(&mut self.verification_outcomes.unknown, 1)?;
            }
            Some(crate::VerificationOutcome::Incomplete) => {
                add(&mut self.verification_outcomes.incomplete, 1)?;
            }
            None => add(&mut self.verification_outcomes.absent, 1)?,
        }
        let is_completed_rejected = !is_pass
            && terminal == Some(crate::WorkerTerminalState::Completed)
            && attempt.verification_outcome == Some(crate::VerificationOutcome::Rejected);
        if is_completed_rejected {
            add(&mut self.completed_rejected, 1)?;
        }
        if !is_pass {
            self.record_nonpass_failure(attempt, terminal, is_completed_rejected)?;
        }
        Ok(())
    }

    fn record_nonpass_failure(
        &mut self,
        attempt: &crate::ImplementationAttempt,
        terminal: Option<crate::WorkerTerminalState>,
        is_completed_rejected: bool,
    ) -> crate::types::CoreResult<()> {
        if terminal == Some(crate::WorkerTerminalState::Deadline)
            || attempt.cause.as_deref() == Some("lease_expired")
        {
            add(&mut self.failures.deadline, 1)
        } else if is_completed_rejected {
            add(&mut self.failures.completed_rejected, 1)
        } else if terminal == Some(crate::WorkerTerminalState::Failed) {
            add(&mut self.failures.worker_failed, 1)
        } else if terminal == Some(crate::WorkerTerminalState::Aborted)
            || attempt.phase == crate::AttemptPhase::Cancelled
        {
            add(&mut self.failures.aborted_cancelled, 1)
        } else {
            add(&mut self.failures.other_unknown, 1)
        }
    }

    fn finish(&mut self) {
        self.rejected_completed_of_nonpasses =
            super::AttemptRatio::new(self.completed_rejected, self.nonpasses);
        self.rejected_completed_of_completed =
            super::AttemptRatio::new(self.completed_rejected, self.worker_terminals.completed);
        self.turns.finish(self.verified_passes);
        self.elapsed_ms.finish(self.verified_passes);
    }
}

// Borrow dimensions while aggregating; allocate each output label only once
// per distinct group rather than once per historical attempt.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct GroupRef<'a> {
    worker_profile: Option<&'a crate::types::ContentId>,
    provider_profile: Option<&'a crate::types::ProviderProfileId>,
    harness: Option<&'a str>,
    model: Option<&'a str>,
}

impl<'a> GroupRef<'a> {
    fn for_attempt(attempt: &'a crate::ImplementationAttempt) -> Self {
        let worker = attempt.worker_observation.as_ref();
        Self {
            worker_profile: worker.and_then(|worker| worker.worker_profile.as_ref()),
            provider_profile: attempt
                .dispatch
                .as_ref()
                .map(|dispatch| &dispatch.provider_profile),
            harness: worker.and_then(|worker| worker.harness.as_deref()),
            model: worker.and_then(|worker| worker.model.as_deref()),
        }
    }

    fn into_owned(self) -> super::AttemptReportGroupKey {
        super::AttemptReportGroupKey {
            worker_profile: self.worker_profile.cloned(),
            provider_profile: self.provider_profile.cloned(),
            harness: self.harness.map(alloc::string::String::from),
            model: self.model.map(alloc::string::String::from),
        }
    }
}

impl super::AttemptReport {
    /// Observe claims in `[from_ms, to_ms)`. Completion may occur after the
    /// window: this is a claim cohort, not a completion-time or as-of query.
    /// Reads only retained state and never records metrics or changes authority.
    // r[impl kiln.implementation.outcome_metrics]
    // r[impl kiln.implementation.outcome_metrics.scenario.report]
    pub fn observe(
        ledger: &crate::AttemptLedger,
        from_ms: u64,
        to_ms: u64,
    ) -> crate::types::CoreResult<Self> {
        if from_ms >= to_ms {
            return Err(crate::types::Diagnostic::new(
                "implementation_report_window",
                "report.window",
                "report requires a nonempty half-open claim-time window",
            ));
        }
        let mut totals = super::AttemptReportSummary::default();
        let mut groups =
            alloc::collections::BTreeMap::<GroupRef<'_>, super::AttemptReportSummary>::new();
        for attempt in ledger
            .attempts()
            .filter(|attempt| attempt.claimed_at_ms >= from_ms && attempt.claimed_at_ms < to_ms)
        {
            totals.add(attempt)?;
            groups
                .entry(GroupRef::for_attempt(attempt))
                .or_default()
                .add(attempt)?;
        }
        totals.finish();
        let groups = groups
            .into_iter()
            .map(|(key, mut summary)| {
                summary.finish();
                super::AttemptReportGroup {
                    key: key.into_owned(),
                    summary,
                }
            })
            .collect();
        Ok(Self {
            schema: super::ATTEMPT_REPORT_SCHEMA.into(),
            from_ms,
            to_ms,
            totals,
            groups,
        })
    }
}

fn turns(attempt: &crate::ImplementationAttempt) -> &crate::ModelTurnObservation {
    if let Some(metrics) = &attempt.metrics
        && !matches!(
            metrics.usage.model_turns,
            crate::ModelTurnObservation::Absent { .. }
        )
    {
        return &metrics.usage.model_turns;
    }
    if let Some(worker) = &attempt.worker_observation {
        return &worker.usage.model_turns;
    }
    // Default absence is a static value, not an allocated synthetic sample.
    static ABSENT: crate::ModelTurnObservation = crate::ModelTurnObservation::Absent {
        reason: crate::AbsenceReason::NotReported,
    };
    &ABSENT
}

pub(super) fn add(total: &mut u64, value: u64) -> crate::types::CoreResult<()> {
    *total = total.checked_add(value).ok_or_else(|| {
        crate::types::Diagnostic::new(
            "implementation_report_overflow",
            "report.counts",
            "attempt report arithmetic overflow",
        )
    })?;
    Ok(())
}
