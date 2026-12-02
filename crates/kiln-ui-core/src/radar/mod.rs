//! Pure `no_std + alloc` fleet cockpit snapshot models, JSON parsers, and filter predicates.
//!
//! Shared across `kiln-ui-core`, `kiln cockpit` (`kiln-cli`), and WASM/web shells so
//! `/v1/{machines,claims,work,machines/*/windows}` parsing and filtering live in one place.

mod ingest;
mod leases;
mod models;
mod queue;
mod slots;
#[cfg(test)]
mod tests;

pub use self::ingest::{
    parse_finalizers_json, parse_machines_json, parse_unified_snapshot_json, parse_watch_json,
};
pub use self::leases::parse_claims_json;
pub use self::models::{
    ClaimSnapshot, CockpitSnapshot, FinalizerSnapshot, MachineSnapshot, WatchBatch, WatchDelta,
    WorkSnapshot,
};
pub use self::queue::{
    parse_dispatch_state_json, parse_windows_json, parse_work_json, parse_work_summary_json,
};
pub use self::slots::{PaneSnapshot, herdr_attention_rank, herdr_state_dot_and_label};
pub use crate::doc::MAX_JSON_DEPTH;

/// Divisor converting permille (`0..=1000`) telemetry into whole percentages.
pub const PERMILLE_DIVISOR: u64 = 10;
/// Upper bound applied when clamping percentage telemetry.
pub const MAX_PRESSURE_PCT: u64 = 100;
/// Herdr sidebar attention rank for a blocked pane (highest urgency).
pub const HERDR_ATTENTION_RANK_BLOCKED: u8 = 0;
/// Herdr sidebar attention rank for an actively working pane.
pub const HERDR_ATTENTION_RANK_WORKING: u8 = 1;
/// Herdr sidebar attention rank for a finished/unseen idle pane.
pub const HERDR_ATTENTION_RANK_DONE: u8 = 2;
/// Herdr sidebar attention rank for a seen idle pane.
pub const HERDR_ATTENTION_RANK_IDLE: u8 = 3;
/// Herdr sidebar attention rank for an unknown or shell pane (lowest urgency).
pub const HERDR_ATTENTION_RANK_SHELL: u8 = 4;

/// Active section / view inside the Kiln Steering Cockpit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CockpitSection {
    Machines,
    Claims,
    Work,
    Panes,
    Egglog,
}

impl CockpitSection {
    /// Canonical lowercase CLI/wire identifier for this section.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Machines => "machines",
            Self::Claims => "claims",
            Self::Work => "work",
            Self::Panes => "panes",
            Self::Egglog => "egglog",
        }
    }

    /// Parse a CLI or query view name into a [`CockpitSection`].
    ///
    /// # Errors
    /// Returns a diagnostic describing the expected section names if `raw` is unknown.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        match raw {
            "machines" => Ok(Self::Machines),
            "claims" => Ok(Self::Claims),
            "work" => Ok(Self::Work),
            "panes" => Ok(Self::Panes),
            "egglog" => Ok(Self::Egglog),
            other => Err(alloc::format!(
                "unknown view '{other}' (expected machines, claims, work, panes, or egglog)"
            )),
        }
    }

    /// Advance to the next section in tab order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Machines => Self::Claims,
            Self::Claims => Self::Work,
            Self::Work => Self::Panes,
            Self::Panes => Self::Egglog,
            Self::Egglog => Self::Machines,
        }
    }
}

/// Case-insensitive ASCII substring filter predicate (empty filter matches everything).
#[must_use]
pub fn matches_filter(haystack: &str, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let needle = filter.as_bytes();
    let hay = haystack.as_bytes();
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}
