//! Metrics observation enums, worker telemetry metadata, and usage types.

pub const METRICS_SCHEMA: &str = "kiln.implementation-metrics.v1";
pub const MAX_METRIC_TRACES: usize = 8;
/// Maximum UTF-8 byte length for retained harness and model names.
pub const MAX_WORKER_METADATA_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbsenceReason {
    NotReported,
    NotInstrumented,
    ProviderUnavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TokenObservation {
    Absent { reason: AbsenceReason },
    Observed { tokens: u64 },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AuxiliaryCallObservation {
    Absent { reason: AbsenceReason },
    Observed { calls: u32 },
}

/// Complete counts and incomplete lower bounds remain distinct from missing data.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ModelTurnObservation {
    Absent { reason: AbsenceReason },
    Observed { turns: u64 },
    Incomplete { turns: u64, reason: AbsenceReason },
}

impl Default for ModelTurnObservation {
    fn default() -> Self {
        Self::Absent {
            reason: AbsenceReason::NotReported,
        }
    }
}

const fn absent_model_turns() -> ModelTurnObservation {
    ModelTurnObservation::Absent {
        reason: AbsenceReason::NotReported,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerTerminalState {
    Completed,
    Failed,
    Aborted,
    Deadline,
}

/// Non-authoritative worker facts; never candidate or verification evidence.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerObservation {
    pub terminal: WorkerTerminalState,
    pub worker_profile: Option<crate::types::ContentId>,
    pub harness: Option<alloc::string::String>,
    pub model: Option<alloc::string::String>,
    pub usage: AttemptUsage,
}

impl WorkerObservation {
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if let Some(profile) = &self.worker_profile {
            profile.validate()?;
        }
        for name in [self.harness.as_deref(), self.model.as_deref()]
            .into_iter()
            .flatten()
        {
            if name.trim().is_empty()
                || name.len() > MAX_WORKER_METADATA_BYTES
                || name.chars().any(char::is_control)
            {
                return Err(crate::hopper::backlog::refusal(
                    "implementation_worker_metadata",
                    "attempt.worker_observation",
                    "worker metadata names must be bounded, nonempty and control-free",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcome {
    Verified,
    Rejected,
    Unknown,
    Incomplete,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptUsage {
    pub tokens: TokenObservation,
    pub auxiliary_calls: AuxiliaryCallObservation,
    #[serde(default = "absent_model_turns")]
    pub model_turns: ModelTurnObservation,
}

impl Default for AttemptUsage {
    fn default() -> Self {
        Self {
            tokens: TokenObservation::Absent {
                reason: AbsenceReason::NotReported,
            },
            auxiliary_calls: AuxiliaryCallObservation::Absent {
                reason: AbsenceReason::NotReported,
            },
            model_turns: absent_model_turns(),
        }
    }
}

impl AttemptUsage {
    /// Fill only absent caller telemetry; explicit counts and lower bounds win.
    pub(super) fn with_worker_fallback(mut self, worker: &Self) -> Self {
        if matches!(self.tokens, TokenObservation::Absent { .. }) {
            self.tokens = worker.tokens.clone();
        }
        if matches!(
            self.auxiliary_calls,
            AuxiliaryCallObservation::Absent { .. }
        ) {
            self.auxiliary_calls = worker.auxiliary_calls.clone();
        }
        if matches!(self.model_turns, ModelTurnObservation::Absent { .. }) {
            self.model_turns = worker.model_turns.clone();
        }
        self
    }
}
