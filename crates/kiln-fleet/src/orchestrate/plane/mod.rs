//! Unified control-plane mode: fleet authority (dispatch thread), the async
//! API with a push-based watch observer (the `WatchHub` still fans events
//! out), CI trigger scheduling and its `POST /v1/triggers/*` ingress,
//! supervised by one coordinated runtime with structured readiness and
//! graceful shutdown.

mod runtime;
mod status;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use runtime::run_with_shutdown;
pub use runtime::{UnifiedPlan, run};
pub use status::{ComponentState, ControlPlaneStatus, PlaneComponent, PlanePhase, TriggerCounter};
