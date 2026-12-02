//! Attempt telemetry projection for the fair-admission governance view.

#[derive(serde::Serialize)]
pub(super) struct AdmissionAttemptMetricsView {
    pub(super) attempt_id: kiln_core::types::ContentId,
    pub(super) fence: u64,
    pub(super) work_id: kiln_core::types::ContentId,
    pub(super) work_revision: u64,
    pub(super) phase: kiln_core::implementation::AttemptPhase,
    #[serde(rename = "open")]
    pub(super) is_open: bool,
    #[serde(rename = "recorded")]
    pub(super) is_recorded: bool,
    pub(super) telemetry_source: &'static str,
    pub(super) claimed_at_ms: u64,
    pub(super) observed_at_ms: Option<u64>,
    pub(super) ended_at_ms: Option<u64>,
    pub(super) wall_time_ms: Option<u64>,
    pub(super) tokens: Option<u64>,
    pub(super) tokens_status: &'static str,
    pub(super) tokens_absence_reason: Option<kiln_core::implementation::AbsenceReason>,
    pub(super) model_turns: Option<u64>,
    pub(super) model_turns_status: &'static str,
    pub(super) model_turns_absence_reason: Option<kiln_core::implementation::AbsenceReason>,
    pub(super) auxiliary_calls: Option<u32>,
    pub(super) auxiliary_calls_status: &'static str,
    pub(super) auxiliary_calls_absence_reason: Option<kiln_core::implementation::AbsenceReason>,
    pub(super) harness: Option<String>,
    pub(super) model: Option<String>,
    pub(super) worker_terminal: Option<kiln_core::implementation::WorkerTerminalState>,
    pub(super) verification_outcome: Option<kiln_core::implementation::VerificationOutcome>,
}

struct UsageMeta {
    telemetry_source: &'static str,
    is_recorded: bool,
    observed_at_ms: Option<u64>,
    wall_time_ms: Option<u64>,
    is_open: bool,
}

struct UsageBreakdown {
    tokens: Option<u64>,
    tokens_status: &'static str,
    tokens_absence_reason: Option<kiln_core::implementation::AbsenceReason>,
    model_turns: Option<u64>,
    model_turns_status: &'static str,
    model_turns_absence_reason: Option<kiln_core::implementation::AbsenceReason>,
    auxiliary_calls: Option<u32>,
    auxiliary_calls_status: &'static str,
    auxiliary_calls_absence_reason: Option<kiln_core::implementation::AbsenceReason>,
    meta: UsageMeta,
}

fn breakdown_from_usage(
    usage: &kiln_core::implementation::AttemptUsage,
    meta: UsageMeta,
) -> UsageBreakdown {
    let (tokens, tokens_status, tokens_absence_reason) = match usage.tokens {
        kiln_core::implementation::TokenObservation::Observed { tokens } => {
            (Some(tokens), "observed", None)
        }
        kiln_core::implementation::TokenObservation::Absent { reason } => {
            (None, "absent", Some(reason))
        }
    };
    let (model_turns, model_turns_status, model_turns_absence_reason) = match usage.model_turns {
        kiln_core::implementation::ModelTurnObservation::Observed { turns } => {
            (Some(turns), "observed", None)
        }
        kiln_core::implementation::ModelTurnObservation::Incomplete { turns, reason } => {
            (Some(turns), "incomplete", Some(reason))
        }
        kiln_core::implementation::ModelTurnObservation::Absent { reason } => {
            (None, "absent", Some(reason))
        }
    };
    let (auxiliary_calls, auxiliary_calls_status, auxiliary_calls_absence_reason) =
        match usage.auxiliary_calls {
            kiln_core::implementation::AuxiliaryCallObservation::Observed { calls } => {
                (Some(calls), "observed", None)
            }
            kiln_core::implementation::AuxiliaryCallObservation::Absent { reason } => {
                (None, "absent", Some(reason))
            }
        };
    UsageBreakdown {
        tokens,
        tokens_status,
        tokens_absence_reason,
        model_turns,
        model_turns_status,
        model_turns_absence_reason,
        auxiliary_calls,
        auxiliary_calls_status,
        auxiliary_calls_absence_reason,
        meta,
    }
}

fn resolve_usage_breakdown(
    attempt: &kiln_core::implementation::ImplementationAttempt,
) -> UsageBreakdown {
    if let Some(metrics) = attempt.metrics.as_ref() {
        return breakdown_from_usage(
            &metrics.usage,
            UsageMeta {
                telemetry_source: "metrics_receipt",
                is_recorded: true,
                observed_at_ms: Some(metrics.observed_at_ms),
                wall_time_ms: Some(metrics.elapsed_ms),
                is_open: metrics.open,
            },
        );
    }
    let is_open = attempt.ended_at_ms.is_none() && !attempt.phase.is_terminal();
    if let Some(worker) = attempt.worker_observation.as_ref() {
        return breakdown_from_usage(
            &worker.usage,
            UsageMeta {
                telemetry_source: "worker_observation",
                is_recorded: false,
                observed_at_ms: None,
                wall_time_ms: attempt
                    .ended_at_ms
                    .map(|end| end.saturating_sub(attempt.claimed_at_ms)),
                is_open,
            },
        );
    }
    UsageBreakdown {
        tokens: None,
        tokens_status: "absent",
        tokens_absence_reason: Some(kiln_core::implementation::AbsenceReason::NotReported),
        model_turns: None,
        model_turns_status: "absent",
        model_turns_absence_reason: Some(kiln_core::implementation::AbsenceReason::NotReported),
        auxiliary_calls: None,
        auxiliary_calls_status: "absent",
        auxiliary_calls_absence_reason: Some(kiln_core::implementation::AbsenceReason::NotReported),
        meta: UsageMeta {
            telemetry_source: "not_recorded",
            is_recorded: false,
            observed_at_ms: None,
            wall_time_ms: None,
            is_open,
        },
    }
}

pub(super) fn project_attempt_metrics(
    attempt: &kiln_core::implementation::ImplementationAttempt,
) -> AdmissionAttemptMetricsView {
    let breakdown = resolve_usage_breakdown(attempt);
    AdmissionAttemptMetricsView {
        attempt_id: attempt.identity.clone(),
        fence: attempt.fence,
        work_id: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        phase: attempt.phase,
        is_open: breakdown.meta.is_open,
        is_recorded: breakdown.meta.is_recorded,
        telemetry_source: breakdown.meta.telemetry_source,
        claimed_at_ms: attempt.claimed_at_ms,
        observed_at_ms: breakdown.meta.observed_at_ms,
        ended_at_ms: attempt.ended_at_ms,
        wall_time_ms: breakdown.meta.wall_time_ms,
        tokens: breakdown.tokens,
        tokens_status: breakdown.tokens_status,
        tokens_absence_reason: breakdown.tokens_absence_reason,
        model_turns: breakdown.model_turns,
        model_turns_status: breakdown.model_turns_status,
        model_turns_absence_reason: breakdown.model_turns_absence_reason,
        auxiliary_calls: breakdown.auxiliary_calls,
        auxiliary_calls_status: breakdown.auxiliary_calls_status,
        auxiliary_calls_absence_reason: breakdown.auxiliary_calls_absence_reason,
        harness: attempt
            .worker_observation
            .as_ref()
            .and_then(|obs| obs.harness.clone()),
        model: attempt
            .worker_observation
            .as_ref()
            .and_then(|obs| obs.model.clone()),
        worker_terminal: attempt.worker_observation.as_ref().map(|obs| obs.terminal),
        verification_outcome: attempt.verification_outcome,
    }
}
