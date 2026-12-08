//! Lock-free readiness and health state of the unified control plane.
//!
//! Every field is an atomic so the dispatch thread, the trigger actor and the
//! Tokio tasks publish liveness without sharing a `Mutex`, and the
//! `/v1/health` handler reads a consistent-enough snapshot without blocking
//! any of them.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// Lifecycle phase of the whole control plane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlanePhase {
    /// Components are still being started; not ready to serve.
    Starting,
    /// Every required component is running.
    Ready,
    /// Shutdown was requested; components are draining.
    Draining,
    /// Every component has stopped.
    Stopped,
}

impl PlanePhase {
    const fn encode(self) -> u8 {
        match self {
            Self::Starting => 0,
            Self::Ready => 1,
            Self::Draining => 2,
            Self::Stopped => 3,
        }
    }

    const fn decode(raw: u8) -> Self {
        match raw {
            1 => Self::Ready,
            2 => Self::Draining,
            3 => Self::Stopped,
            _ => Self::Starting,
        }
    }

    /// Stable label used in health output and logs.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Draining => "draining",
            Self::Stopped => "stopped",
        }
    }
}

/// State of one supervised component.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentState {
    /// Not started yet.
    Pending,
    /// Started and healthy.
    Running,
    /// Intentionally not configured (for example no CI scheduler file).
    Disabled,
    /// Exited unexpectedly or failed to start.
    Failed,
    /// Stopped by an orderly shutdown.
    Stopped,
}

impl ComponentState {
    const fn encode(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Running => 1,
            Self::Disabled => 2,
            Self::Failed => 3,
            Self::Stopped => 4,
        }
    }

    const fn decode(raw: u8) -> Self {
        match raw {
            1 => Self::Running,
            2 => Self::Disabled,
            3 => Self::Failed,
            4 => Self::Stopped,
            _ => Self::Pending,
        }
    }

    /// Stable label used in health output and logs.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Disabled => "disabled",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    /// Whether this state is compatible with a ready control plane.
    const fn is_servable(self) -> bool {
        matches!(self, Self::Running | Self::Disabled)
    }
}

#[derive(Debug, Default)]
struct Component {
    state: AtomicU8,
    last_beat_ms: AtomicU64,
}

impl Component {
    fn set(&self, state: ComponentState, now_ms: u64) {
        self.state.store(state.encode(), Ordering::Release);
        self.last_beat_ms.store(now_ms, Ordering::Release);
    }

    fn beat(&self, now_ms: u64) {
        self.last_beat_ms.store(now_ms, Ordering::Release);
    }

    fn state(&self) -> ComponentState {
        ComponentState::decode(self.state.load(Ordering::Acquire))
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "state": self.state().label(),
            "last_beat_ms": self.last_beat_ms.load(Ordering::Acquire),
        })
    }
}

/// The supervised components of the unified control plane.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaneComponent {
    /// Async HTTP/SSE API listeners.
    Api,
    /// Dispatch thread (claim authority and herdr dispatch).
    Dispatcher,
    /// In-process watch observer: mirrors the live watch epoch and subscriber
    /// count into `/v1/health` without polling `/v1/watch` over localhost.
    /// Event fanout itself belongs to the shared `WatchHub`, not to this component.
    WatchObserver,
    /// CI trigger scheduling actor.
    CiTriggers,
    /// Molten Raft cluster voter (`--cluster-*`); disabled in single-node mode.
    Cluster,
}

impl PlaneComponent {
    /// Every supervised component; all must be servable for readiness.
    const ALL: [Self; 5] = [
        Self::Api,
        Self::Dispatcher,
        Self::WatchObserver,
        Self::CiTriggers,
        Self::Cluster,
    ];
}

/// Shared status cell published through `/v1/health` as `control_plane`.
#[derive(Debug)]
pub struct ControlPlaneStatus {
    started_ms: u64,
    phase: AtomicU8,
    ready_ms: AtomicU64,
    bound: std::sync::OnceLock<Vec<String>>,
    api: Component,
    dispatcher: Component,
    watch_observer: Component,
    ci_triggers: Component,
    cluster: Component,
    cluster_node: std::sync::OnceLock<std::sync::Arc<super::cluster::ClusterCoordinator>>,
    watch_epoch: AtomicU64,
    watch_subscribers: AtomicU64,
    ci_admitted: AtomicU64,
    ci_deduplicated: AtomicU64,
    ci_blocked: AtomicU64,
    ci_rejected: AtomicU64,
    ci_poll_errors: AtomicU64,
}

impl ControlPlaneStatus {
    /// New status in [`PlanePhase::Starting`] at `now_ms`.
    #[must_use]
    pub fn new(now_ms: u64) -> Self {
        Self {
            started_ms: now_ms,
            phase: AtomicU8::new(PlanePhase::Starting.encode()),
            ready_ms: AtomicU64::new(0),
            bound: std::sync::OnceLock::new(),
            api: Component::default(),
            dispatcher: Component::default(),
            watch_observer: Component::default(),
            ci_triggers: Component::default(),
            cluster: Component::default(),
            cluster_node: std::sync::OnceLock::new(),
            watch_epoch: AtomicU64::new(0),
            watch_subscribers: AtomicU64::new(0),
            ci_admitted: AtomicU64::new(0),
            ci_deduplicated: AtomicU64::new(0),
            ci_blocked: AtomicU64::new(0),
            ci_rejected: AtomicU64::new(0),
            ci_poll_errors: AtomicU64::new(0),
        }
    }

    const fn component(&self, which: PlaneComponent) -> &Component {
        match which {
            PlaneComponent::Api => &self.api,
            PlaneComponent::Dispatcher => &self.dispatcher,
            PlaneComponent::WatchObserver => &self.watch_observer,
            PlaneComponent::CiTriggers => &self.ci_triggers,
            PlaneComponent::Cluster => &self.cluster,
        }
    }

    /// Record the addresses the API listeners bound (first call wins).
    pub fn record_bound(&self, addresses: Vec<String>) {
        if self.bound.set(addresses).is_err() {
            // Listeners were already recorded by an earlier start-up.
        }
    }

    /// Record a component state transition.
    pub fn set_component(&self, which: PlaneComponent, state: ComponentState, now_ms: u64) {
        self.component(which).set(state, now_ms);
    }

    /// Record a liveness beat without changing the component state.
    pub fn beat(&self, which: PlaneComponent, now_ms: u64) {
        self.component(which).beat(now_ms);
    }

    /// Current state of `which`.
    #[must_use]
    pub fn component_state(&self, which: PlaneComponent) -> ComponentState {
        self.component(which).state()
    }

    /// Current lifecycle phase.
    #[must_use]
    pub fn phase(&self) -> PlanePhase {
        PlanePhase::decode(self.phase.load(Ordering::Acquire))
    }

    /// Enter [`PlanePhase::Ready`] iff every required component is servable.
    /// Returns whether the plane is now ready.
    pub fn mark_ready_if_servable(&self, now_ms: u64) -> bool {
        let all_servable = PlaneComponent::ALL
            .into_iter()
            .all(|which| self.component(which).state().is_servable());
        if !all_servable {
            return false;
        }
        let moved = self.phase.compare_exchange(
            PlanePhase::Starting.encode(),
            PlanePhase::Ready.encode(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        if moved.is_ok() {
            self.ready_ms.store(now_ms, Ordering::Release);
        }
        self.phase() == PlanePhase::Ready
    }

    /// Enter [`PlanePhase::Draining`] unless already stopped.
    pub fn mark_draining(&self) {
        let current = self.phase.load(Ordering::Acquire);
        if PlanePhase::decode(current) != PlanePhase::Stopped {
            self.phase
                .store(PlanePhase::Draining.encode(), Ordering::Release);
        }
    }

    /// Enter [`PlanePhase::Stopped`].
    pub fn mark_stopped(&self) {
        self.phase
            .store(PlanePhase::Stopped.encode(), Ordering::Release);
    }

    /// A ready plane whose required components all still serve.
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.phase() == PlanePhase::Ready
            && PlaneComponent::ALL
                .into_iter()
                .all(|which| self.component(which).state().is_servable())
    }

    /// Publish the running cluster voter's telemetry (first call wins).
    pub fn attach_cluster(&self, node: std::sync::Arc<super::cluster::ClusterCoordinator>) {
        if self.cluster_node.set(node).is_err() {
            crate::log::warn("cluster.status_already_attached", serde_json::json!({}));
        }
    }

    /// Live cluster telemetry, or `{"enabled": false}` in single-node mode.
    #[must_use]
    pub fn cluster_json(&self) -> serde_json::Value {
        self.cluster_node.get().map_or_else(
            || serde_json::json!({ "enabled": false }),
            |node| node.telemetry_json(),
        )
    }

    /// Publish the watch epoch and live subscriber count seen by the watch observer task.
    pub fn record_watch(&self, epoch: u64, subscribers: usize) {
        self.watch_epoch.store(epoch, Ordering::Release);
        self.watch_subscribers.store(
            u64::try_from(subscribers).unwrap_or(u64::MAX),
            Ordering::Release,
        );
    }

    /// Count one trigger admission outcome.
    pub fn record_trigger(&self, outcome: TriggerCounter) {
        let counter = match outcome {
            TriggerCounter::Admitted => &self.ci_admitted,
            TriggerCounter::Deduplicated => &self.ci_deduplicated,
            TriggerCounter::Blocked => &self.ci_blocked,
            TriggerCounter::Rejected => &self.ci_rejected,
            TriggerCounter::PollError => &self.ci_poll_errors,
        };
        counter.fetch_add(1, Ordering::AcqRel);
    }

    /// Structured readiness/health document for `/v1/health`.
    #[must_use]
    pub fn snapshot(&self, now_ms: u64) -> serde_json::Value {
        serde_json::json!({
            "mode": "unified",
            "phase": self.phase().label(),
            "ready": self.phase() == PlanePhase::Ready,
            "healthy": self.is_healthy(),
            "started_ms": self.started_ms,
            "ready_ms": match self.ready_ms.load(Ordering::Acquire) {
                0 => serde_json::Value::Null,
                value => serde_json::json!(value),
            },
            "uptime_ms": now_ms.saturating_sub(self.started_ms),
            "bound": self.bound.get(),
            "components": {
                "api": self.api.json(),
                "dispatcher": self.dispatcher.json(),
                "watch_observer": self.watch_observer.json(),
                "ci_triggers": self.ci_triggers.json(),
                "cluster": self.cluster.json(),
            },
            "cluster": self.cluster_json(),
            "watch": {
                "epoch": self.watch_epoch.load(Ordering::Acquire),
                "subscribers": self.watch_subscribers.load(Ordering::Acquire),
            },
            "ci_triggers": {
                "admitted": self.ci_admitted.load(Ordering::Acquire),
                "deduplicated": self.ci_deduplicated.load(Ordering::Acquire),
                "blocked": self.ci_blocked.load(Ordering::Acquire),
                "rejected": self.ci_rejected.load(Ordering::Acquire),
                "poll_errors": self.ci_poll_errors.load(Ordering::Acquire),
            },
        })
    }
}

/// Which trigger counter to advance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TriggerCounter {
    /// A new logical start was admitted.
    Admitted,
    /// A delivery converged onto an existing logical start.
    Deduplicated,
    /// A dependent trigger was blocked by its parent result.
    Blocked,
    /// A delivery was rejected fail-closed.
    Rejected,
    /// A change poller could not observe its ref.
    PollError,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
        value
            .pointer(pointer)
            .cloned()
            .unwrap_or(serde_json::Value::Null)
    }

    fn all_running(status: &ControlPlaneStatus) {
        status.set_component(PlaneComponent::Api, ComponentState::Running, 1);
        status.set_component(PlaneComponent::Dispatcher, ComponentState::Running, 1);
        status.set_component(PlaneComponent::WatchObserver, ComponentState::Running, 1);
        status.set_component(PlaneComponent::CiTriggers, ComponentState::Disabled, 1);
        status.set_component(PlaneComponent::Cluster, ComponentState::Disabled, 1);
    }

    #[test]
    fn stays_starting_until_every_component_is_servable() {
        let status = ControlPlaneStatus::new(10);
        status.set_component(PlaneComponent::Api, ComponentState::Running, 11);
        assert!(!status.mark_ready_if_servable(12));
        assert_eq!(status.phase(), PlanePhase::Starting);
        all_running(&status);
        assert!(status.mark_ready_if_servable(13));
        assert_eq!(status.phase(), PlanePhase::Ready);
        assert!(status.is_healthy());
    }

    #[test]
    fn failed_component_makes_ready_plane_unhealthy_and_draining_is_sticky() {
        let status = ControlPlaneStatus::new(0);
        all_running(&status);
        assert!(status.mark_ready_if_servable(1));
        status.set_component(PlaneComponent::Dispatcher, ComponentState::Failed, 2);
        assert!(!status.is_healthy());
        status.mark_draining();
        assert!(!status.mark_ready_if_servable(3));
        assert_eq!(status.phase(), PlanePhase::Draining);
        status.mark_stopped();
        status.mark_draining();
        assert_eq!(status.phase(), PlanePhase::Stopped);
    }

    #[test]
    fn snapshot_reports_counters_and_uptime() {
        let status = ControlPlaneStatus::new(100);
        all_running(&status);
        assert!(status.mark_ready_if_servable(150));
        status.record_trigger(TriggerCounter::Admitted);
        status.record_trigger(TriggerCounter::Deduplicated);
        status.record_trigger(TriggerCounter::Deduplicated);
        status.record_watch(7, 3);
        let snapshot = status.snapshot(400);
        assert_eq!(at(&snapshot, "/mode"), "unified");
        assert_eq!(at(&snapshot, "/phase"), "ready");
        assert_eq!(at(&snapshot, "/uptime_ms"), 300);
        assert_eq!(at(&snapshot, "/ready_ms"), 150);
        assert_eq!(at(&snapshot, "/ci_triggers/admitted"), 1);
        assert_eq!(at(&snapshot, "/ci_triggers/deduplicated"), 2);
        assert_eq!(at(&snapshot, "/watch/epoch"), 7);
        assert_eq!(at(&snapshot, "/watch/subscribers"), 3);
        assert_eq!(at(&snapshot, "/components/ci_triggers/state"), "disabled");
    }
}
