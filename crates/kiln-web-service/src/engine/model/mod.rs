pub mod def;
pub mod disk;
pub(crate) mod life;
pub(crate) mod media;
pub(crate) mod metrics;
pub mod store;

#[cfg(test)]
pub use def::LogBounds;
pub use def::{
    ArtifactView, AuditRecord, DurableState, LogChunk, ReportRecord, RequestKind, RequestRecord,
    RunRecord, RunView, SummaryDeliveryRecord, duration, empty_durable_state, workflow_plan,
};

pub(crate) fn selected_plan(
    plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    selected: &[String],
) -> Result<kiln_ci_core::workflow::WorkflowEffectPlan, String> {
    def::graph::selected_plan(plan, selected)
}
