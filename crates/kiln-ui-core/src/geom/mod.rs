//! Pure responsive tiling `SplitTree`, 3-layer spatial stack, and `WorkspaceFrame` visual IR.
//!
//! Shared verbatim by Browser WASM (`#67/#68` Rats/Meteorite), Ratatui (`kiln tui`),
//! and future GPUI desktop consumers via semantic `TokenRole` enums.

mod bsp;
mod cells;
mod chrome;
mod grid;
mod presets;
#[cfg(test)]
mod tests;

pub use self::bsp::{PaneNode, SplitTree};
pub use self::cells::{DockPanelId, TileRect, TokenRole};
pub use self::chrome::{Layer1Dock, Layer2Overlay, SteeringMode, WorkspaceFrame};
pub use self::grid::{DockLayoutPlan, DockTile};

/// Viewport breakpoint below which the workspace renders a scrollable single-column touch stack.
pub const PHONE_MAX_PX: u16 = 1023;
/// Viewport breakpoint at or above which the workspace auto-expands from 2-pane Master+Detail to 3–4 pane tiling.
pub const WIDE_MIN_PX: u16 = 1500;
/// Terminal column breakpoint below which the dock engine renders a single focused pane (`< 80 cols`).
pub const DOCK_COMPACT_MAX_COLS: u16 = 79;
/// Terminal column breakpoint at or above which the dock engine renders a 3-column workbench (`>= 140 cols`).
pub const DOCK_WIDE_MIN_COLS: u16 = 140;
/// Pixel viewport breakpoint below which the dock engine renders a single focused pane (`< 768px`).
pub const DOCK_COMPACT_MAX_PX: u16 = 767;
/// Pixel viewport breakpoint at or above which the dock engine renders a 3-column workbench (`>= 1280px`).
pub const DOCK_WIDE_MIN_PX: u16 = 1280;
/// Minimum width admitted by [`DockLayoutPlan`] before failing closed as `too_small`.
pub const MIN_DOCK_WIDTH: u16 = 16;
/// Minimum height admitted by [`DockLayoutPlan`] before failing closed as `too_small`.
pub const MIN_DOCK_HEIGHT: u16 = 4;
/// Height reserved for the bottom compact status bar in [`DockLayoutPlan`].
pub const DOCK_STATUS_BAR_HEIGHT: u16 = 1;
/// Percentage of viewport width allocated to the left column in `Standard` 2-column mode.
pub const DOCK_STANDARD_LEFT_PCT: u16 = 45;
/// Percentage of viewport width allocated to the left column in `Wide` 3-column mode.
pub const DOCK_WIDE_LEFT_PCT: u16 = 28;
/// Percentage of viewport width allocated to the center column in `Wide` 3-column mode.
pub const DOCK_WIDE_CENTER_PCT: u16 = 44;
/// Maximum simultaneous panes admitted in a single `SplitTree`.
pub const MAX_PANES: usize = 6;
/// Desktop top strip height in logical px (28px preserves clean trackpad hit targets).
pub const TOP_STRIP_PX: u16 = 28;
/// Desktop bottom modeline height in logical px.
pub const MODELINE_PX: u16 = 28;
/// Desktop pane header height in logical px (28px avoids misclicks on inline overflow tabs).
pub const PANE_HEADER_PX: u16 = 28;
/// Minimum phone touch target height in logical px.
pub const TOUCH_TARGET_PX: u16 = 44;

/// Stable identifier for a pane leaf in the `SplitTree`.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct PaneId(pub u16);

/// Split direction in a binary space partition.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// Responsive layout tier derived strictly from viewport width.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewportTier {
    /// `< 1024px`: single scrollable column, `44px` touch targets, no fixed-box trap.
    Phone,
    /// `1024..=1499px`: canonical 14" laptop default — 2-pane Master+Detail + inline header tabs.
    Laptop,
    /// `>= 1500px`: wide desktop — 3–4 pane BSP tiling grid.
    Wide,
}

impl ViewportTier {
    /// Classify viewport width into its canonical responsive tier.
    #[must_use]
    pub const fn from_width_px(width_px: u16) -> Self {
        if width_px <= PHONE_MAX_PX {
            Self::Phone
        } else if width_px < WIDE_MIN_PX {
            Self::Laptop
        } else {
            Self::Wide
        }
    }

    /// Maximum side-by-side visible panes before overflow splits fold into inline pane-header tabs.
    #[must_use]
    pub const fn max_visible_panes(self) -> u32 {
        match self {
            Self::Phone => 1,
            Self::Laptop => 2,
            Self::Wide => 4,
        }
    }

    /// Map this workspace breakpoint tier onto the corresponding [`DockViewportTier`].
    #[must_use]
    pub const fn to_dock_tier(self) -> DockViewportTier {
        match self {
            Self::Phone => DockViewportTier::Compact,
            Self::Laptop => DockViewportTier::Standard,
            Self::Wide => DockViewportTier::Wide,
        }
    }
}

/// Framework-neutral responsive docking tier shared by TUI, GUI, and WASM surfaces.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockViewportTier {
    /// `< 80 cols` or `< 768px`: 1 focused pane + compact status bar.
    Compact,
    /// `80..140 cols` or `768..1280px`: 2-column master/detail split.
    Standard,
    /// `>= 140 cols` or `>= 1280px`: 3-column workbench with inspector.
    Wide,
}

impl DockViewportTier {
    /// Classify a terminal width in columns into its responsive dock tier.
    #[must_use]
    pub const fn from_cols(cols: u16) -> Self {
        if cols <= DOCK_COMPACT_MAX_COLS {
            Self::Compact
        } else if cols < DOCK_WIDE_MIN_COLS {
            Self::Standard
        } else {
            Self::Wide
        }
    }

    /// Classify a logical pixel viewport width into its responsive dock tier.
    #[must_use]
    pub const fn from_px(width_px: u16) -> Self {
        if width_px <= DOCK_COMPACT_MAX_PX {
            Self::Compact
        } else if width_px < DOCK_WIDE_MIN_PX {
            Self::Standard
        } else {
            Self::Wide
        }
    }

    /// Number of tiled columns rendered simultaneously in this tier.
    #[must_use]
    pub const fn visible_columns(self) -> u32 {
        match self {
            Self::Compact => 1,
            Self::Standard => 2,
            Self::Wide => 3,
        }
    }
}

impl From<ViewportTier> for DockViewportTier {
    fn from(value: ViewportTier) -> Self {
        value.to_dock_tier()
    }
}
