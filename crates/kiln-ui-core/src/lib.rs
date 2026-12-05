//! Pure `no_std + alloc` core state machine for Kiln's Helix/Emacs-grade AI Software Factory UI.
//!
//! Zero I/O, zero DOM, zero terminal coupling, zero provider imports.
//! Thin imperative shells (`#67`/`#68` Rats/Meteorite WASM, Ratatui `kiln tui`, or future GPUI)
//! feed [`UiEvent`] into [`WorkspaceState::reduce`], execute returned [`UiEffect`]s, and render
//! [`WorkspaceState::frame`].

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod admin;
mod bindings;
mod chroma;
mod defaults;
mod desk;
mod doc;
mod engine;
mod geom;
mod locator;
pub mod mantle_snapshot;
mod pick;
mod policy;
mod radar;
mod wire;

pub mod control_plane {
    pub use crate::admin::*;
}

pub mod fleet_snapshot {
    pub use crate::radar::*;
}

pub mod identity {
    pub use crate::chroma::*;
}

pub mod keymap {
    pub use crate::bindings::*;
}

pub mod layout {
    pub use crate::geom::*;
}

pub mod runtime {
    pub use crate::engine::*;
}

pub mod safety {
    pub use crate::policy::*;
}

pub mod selection {
    pub use crate::pick::*;
}

pub mod terminal_protocol {
    pub use crate::wire::*;
}

pub mod uri {
    pub use crate::locator::*;
}

pub use crate::admin::{
    ApiTokenSummary, ControlPlaneProjection, PrApprovalSummary, RemediationSummary,
    WorkloadIdentitySummary,
};
pub use crate::desk::{DEFAULT_NUDGE_TEMPLATE, MAX_JUMP_HISTORY, UiEvent, WorkspaceState};
pub use crate::engine::{
    NoticeSeverity, ReplayDeterminismError, ReplayLog, RuntimeAction, RuntimeState, UiEffect,
    UiReplayEntry, reduce_with_effects, verify_replay_determinism, verify_replay_logs_equal,
};
pub use crate::geom::{DockLayoutPlan, DockPanelId, DockTile, DockViewportTier, TileRect};
pub use crate::mantle_snapshot::{
    MANTLE_STATUS_SCHEMA_V1, MAX_DIFF_REASONS, MAX_RECENT_BUILDS, MantleBuilderNode,
    MantleCacheDiffSummary, MantleLastBuildSummary, MantleProvenanceChain,
    MantleReproducibilityState, MantleStatusSnapshot,
};
