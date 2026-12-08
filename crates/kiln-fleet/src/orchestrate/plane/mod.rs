//! Unified control-plane mode: fleet authority (dispatch thread), the async
//! API with a push-based watch observer (the `WatchHub` still fans events
//! out), CI trigger scheduling and its `POST /v1/triggers/*` ingress, and the
//! optional authenticated Molten Raft cluster voter that fences replicated
//! claim/work commits, supervised by one coordinated runtime with structured
//! readiness and graceful shutdown.

pub(crate) mod cluster;
mod runtime;
mod status;

#[cfg(test)]
mod cluster_plane_tests;
#[cfg(test)]
mod tests;

pub use cluster::{ClusterCoordinator, ClusterSettings};
#[cfg(test)]
pub(crate) use runtime::run_with_shutdown;
pub use runtime::{UnifiedPlan, run};
pub use status::{ComponentState, ControlPlaneStatus, PlaneComponent, PlanePhase, TriggerCounter};
