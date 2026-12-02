//! Structured execution outcomes, batches, and tick reports.

/// Outcome recorded for one planned drift or finalizer action.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ActionExecutionOutcome {
    Executed {
        detail: String,
    },
    Deferred {
        reason: String,
    },
    Halted {
        reason: String,
    },
    ConflictFailClosed {
        reason: String,
    },
    Escalated {
        reason: String,
    },
    Failed {
        error: String,
        consecutive_failures: u32,
    },
}

/// Execution record for one [`kiln_fleet_core::reconciler::DriftReconcileAction`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DriftActionResult {
    pub action: kiln_fleet_core::reconciler::DriftReconcileAction,
    pub outcome: ActionExecutionOutcome,
}

/// Execution record for one [`kiln_fleet_core::reconciler::FinalizerReconcileAction`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FinalizerActionResult {
    pub action: kiln_fleet_core::reconciler::FinalizerReconcileAction,
    pub outcome: ActionExecutionOutcome,
}

/// Input batch for [`super::apply::ReconcileExecutor::execute_plans`].
#[derive(Clone, Copy, Debug)]
pub struct ReconcilePlanBatch<'a> {
    pub expected_rv: u64,
    pub drift_plan: &'a kiln_fleet_core::reconciler::DriftReconcilePlan,
    pub finalizer_plan: &'a kiln_fleet_core::reconciler::FinalizerReconcilePlan,
    pub foreign_claims: &'a [kiln_fleet_core::ForeignClaim],
    pub now_ms: u64,
}

/// Structured report emitted by [`super::apply::ReconcileExecutor::execute_plans`].
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReconcileExecutionReport {
    pub observed_ms: u64,
    pub expected_rv: u64,
    pub final_rv: u64,
    pub drift_results: Vec<DriftActionResult>,
    pub finalizer_results: Vec<FinalizerActionResult>,
    pub aborted_on_conflict: bool,
}

impl ReconcileExecutionReport {
    /// Returns `true` if any store mutation succeeded during this tick.
    #[must_use]
    pub fn performed_mutation(&self) -> bool {
        self.drift_results.iter().any(|item| {
            matches!(item.outcome, ActionExecutionOutcome::Executed { .. })
                && !matches!(
                    item.action,
                    kiln_fleet_core::reconciler::DriftReconcileAction::WaitDrain { .. }
                )
        }) || self.finalizer_results.iter().any(|item| {
            matches!(
                item.outcome,
                ActionExecutionOutcome::Executed { .. }
                    | ActionExecutionOutcome::Failed { .. }
                    | ActionExecutionOutcome::Escalated { .. }
            )
        })
    }
}
