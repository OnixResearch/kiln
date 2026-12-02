//! Attempt metrics receipt construction and binding validation.

use alloc::string::ToString;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptMetrics {
    pub schema: alloc::string::String,
    pub attempt_identity: crate::types::ContentId,
    pub fence: u64,
    pub work_identity: crate::types::ContentId,
    pub work_revision: u64,
    pub phase: crate::AttemptPhase,
    pub claimed_at_ms: u64,
    pub observed_at_ms: u64,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub ended_at_ms: Option<u64>,
    pub elapsed_ms: u64,
    pub open: bool,
    pub usage: super::types::AttemptUsage,
    pub traces: alloc::vec::Vec<crate::types::ExternalRef>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub worker_terminal: Option<super::types::WorkerTerminalState>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub verification_outcome: Option<super::types::VerificationOutcome>,
}

impl AttemptMetrics {
    /// Observe one attempt at `now_ms`. No ledger mutation and no admission.
    ///
    /// A terminal attempt uses its recorded end; an active attempt reports
    /// `open` and elapsed time through the observation instant. Absent caller
    /// usage falls back to retained worker usage, otherwise remains absent.
    // r[impl kiln.implementation.metrics]
    pub fn observe(
        attempt: &crate::ImplementationAttempt,
        now_ms: u64,
        usage: super::types::AttemptUsage,
        traces: alloc::vec::Vec<crate::types::ExternalRef>,
    ) -> crate::types::CoreResult<Self> {
        attempt.identity.validate()?;
        attempt.work_identity.validate()?;
        if traces.len() > super::types::MAX_METRIC_TRACES {
            return Err(crate::hopper::backlog::refusal(
                "implementation_metrics_traces",
                "metrics.traces",
                "metrics receipt has too many trace references",
            ));
        }
        let mut seen = alloc::collections::BTreeSet::new();
        for trace in &traces {
            trace.validate()?;
            if !seen.insert(trace) {
                return Err(crate::hopper::backlog::refusal(
                    "implementation_metrics_traces",
                    "metrics.traces",
                    "metrics receipt repeats a trace reference",
                ));
            }
        }
        let ended_at_ms = attempt.ended_at_ms;
        let end = ended_at_ms.unwrap_or(now_ms);
        if end < attempt.claimed_at_ms {
            return Err(crate::hopper::backlog::refusal(
                "implementation_metrics_time",
                "metrics.elapsed_ms",
                "metrics observation precedes the attempt claim",
            ));
        }
        let usage = match &attempt.worker_observation {
            Some(worker) => usage.with_worker_fallback(&worker.usage),
            None => usage,
        };
        Ok(Self {
            schema: super::types::METRICS_SCHEMA.to_string(),
            attempt_identity: attempt.identity.clone(),
            fence: attempt.fence,
            work_identity: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            phase: attempt.phase,
            claimed_at_ms: attempt.claimed_at_ms,
            observed_at_ms: now_ms,
            ended_at_ms,
            elapsed_ms: end.saturating_sub(attempt.claimed_at_ms),
            open: ended_at_ms.is_none() && !attempt.phase.is_terminal(),
            usage,
            traces,
            worker_terminal: attempt
                .worker_observation
                .as_ref()
                .map(|worker| worker.terminal),
            verification_outcome: attempt.verification_outcome,
        })
    }

    /// Check a receipt against the attempt it claims to describe.
    // r[impl kiln.implementation.metrics]
    pub fn validate_for(
        &self,
        attempt: &crate::ImplementationAttempt,
    ) -> crate::types::CoreResult<()> {
        if self.schema != super::types::METRICS_SCHEMA
            || self.attempt_identity.validate().is_err()
            || self.work_identity.validate().is_err()
            || self.traces.iter().any(|trace| trace.validate().is_err())
            || self.attempt_identity != attempt.identity
            || self.fence != attempt.fence
            || self.work_identity != attempt.work_identity
            || self.work_revision != attempt.work_revision
            || self.phase != attempt.phase
            || self.claimed_at_ms != attempt.claimed_at_ms
            || self.ended_at_ms != attempt.ended_at_ms
            || self.open != (attempt.ended_at_ms.is_none() && !attempt.phase.is_terminal())
            || self.observed_at_ms < self.claimed_at_ms
            || self.elapsed_ms
                != self
                    .ended_at_ms
                    .unwrap_or(self.observed_at_ms)
                    .saturating_sub(self.claimed_at_ms)
            || self.traces.len() > super::types::MAX_METRIC_TRACES
        {
            return Err(crate::hopper::backlog::refusal(
                "implementation_metrics_binding",
                "metrics.receipt",
                "metrics receipt does not bind the exact attempt",
            ));
        }
        Ok(())
    }
}
