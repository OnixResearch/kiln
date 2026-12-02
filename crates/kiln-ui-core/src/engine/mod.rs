//! Pure `#![no_std]` + `alloc` Elm-style deterministic runtime (`weft` core contract).
//!
//! All user inputs, watch deltas, snapshot hydrations, and control-plane refresh requests
//! enter as pure [`RuntimeAction`] values into [`reduce_with_effects`], which returns
//! typed [`UiEffect`] plans for the thin shell (`iced`, Rats WASM, or Ratatui) and records
//! a bounded, deterministic [`ReplayLog`] of `(seq, action_digest, resulting_effects)`.

mod fnv;
mod journal;
mod step;
#[cfg(test)]
mod tests;

pub use self::journal::{
    ReplayDeterminismError, ReplayLog, RuntimeState, verify_replay_determinism,
    verify_replay_logs_equal,
};
pub use self::step::reduce_with_effects;

/// Default maximum replay trace entries retained in memory.
pub const MAX_REPLAY_ENTRIES: usize = 512;
/// Hard ceiling on configured [`ReplayLog`] capacity.
pub const MAX_REPLAY_CAPACITY_CAP: usize = 4_096;
/// Maximum UTF-8 byte length accepted for bounded remediation request fields.
pub const MAX_REMEDIATION_FIELD_BYTES: usize = 256;
/// Maximum UTF-8 byte length emitted for a runtime notice message.
pub const MAX_NOTICE_MESSAGE_BYTES: usize = 512;

/// Severity level for user-visible notices emitted by the pure runtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeSeverity {
    Info,
    Warning,
    Error,
}

impl NoticeSeverity {
    pub(super) const fn tag(self) -> u8 {
        match self {
            Self::Info => 1,
            Self::Warning => 2,
            Self::Error => 3,
        }
    }
}

/// Requested side effects returned by pure reducers for the thin shell to execute.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum UiEffect {
    SyncUrl {
        query: alloc::string::String,
    },
    MoveCursor {
        delta: i8,
    },
    InspectTarget {
        target: crate::pick::TypedRef,
        new_split: bool,
    },
    GraphCrossJump {
        from: Option<crate::pick::TypedRef>,
        target: crate::bindings::GraphTarget,
    },
    SemanticNavigate {
        direction: i8,
        target: crate::bindings::SemanticJump,
    },
    YankToClipboard {
        verb: crate::policy::Verb,
        targets: alloc::vec::Vec<crate::pick::TypedRef>,
    },
    DispatchMutation {
        request_id: alloc::string::String,
        verb: crate::policy::Verb,
        targets: alloc::vec::Vec<crate::pick::TypedRef>,
        payload: Option<alloc::string::String>,
    },
    ShowBlockedNotice {
        reason: crate::policy::MutationBlockReason,
    },
    AdvanceCursorAfterSuccess {
        target_id: alloc::string::String,
    },
    FetchSnapshot,
    StartWatch {
        since_rv: u64,
    },
    ResyncFullSnapshot,
    RequestReconcilePlan,
    FetchTokens,
    FetchApprovals,
    RequestRemediationPlan {
        repository: alloc::string::String,
        branch: alloc::string::String,
        revision: alloc::string::String,
        candidate_id: alloc::string::String,
    },
    EmitNotice {
        severity: NoticeSeverity,
        message: alloc::string::String,
    },
}

/// Pure Elm input action fed into [`reduce_with_effects`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuntimeAction {
    /// Forward a workspace interaction event into [`crate::desk::WorkspaceState::reduce`].
    Workspace(crate::desk::UiEvent),
    /// Initial connect / full refresh sequence.
    Bootstrap,
    /// Unified `/v1/snapshot` response hydrated at `head_rv`.
    SnapshotHydrated { head_rv: u64, observed_at_ms: u64 },
    /// Incremental `/v1/watch?since=<rv>` delta batch or `410` resync marker.
    WatchBatchReceived(crate::radar::WatchBatch),
    /// Request dry-run `GET /v1/reconcile/plan`.
    RefreshReconcilePlan,
    /// Request read-only `GET /v1/tokens`.
    RefreshTokens,
    /// Request pending `GET /v1/approvals/pending`.
    RefreshApprovals,
    /// Request dry-run `POST /v1/remediate/plan`.
    PlanRemediation {
        repository: alloc::string::String,
        branch: alloc::string::String,
        revision: alloc::string::String,
        candidate_id: alloc::string::String,
    },
    /// Store freshly parsed read-only control-plane projections.
    ControlPlaneUpdated(crate::admin::ControlPlaneProjection),
    /// Change focused dock panel in the responsive tiling layout.
    FocusPanel(crate::geom::DockPanelId),
}

/// One deterministic step recorded in [`ReplayLog`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UiReplayEntry {
    pub seq: u64,
    pub now_ms: u64,
    pub action_digest: alloc::string::String,
    pub state_digest: alloc::string::String,
    pub resulting_effects: alloc::vec::Vec<UiEffect>,
}
