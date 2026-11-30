//! Pure responsive tiling `SplitTree`, 3-layer spatial stack, and `WorkspaceFrame` visual IR.
//!
//! Shared verbatim by Browser WASM (`#67/#68` Rats/Meteorite), Ratatui (`kiln tui`),
//! and future GPUI desktop consumers via semantic `TokenRole` enums.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::keymap::{HintEntry, Mode, PendingChord};
use crate::safety::{BatchReceiptLedger, Verb};
use crate::uri::{BufferUri, Perspective};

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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct PaneId(pub u16);

/// Split direction in a binary space partition.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// Responsive layout tier derived strictly from viewport width.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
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
    pub const fn max_visible_panes(self) -> usize {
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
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
    pub const fn visible_columns(self) -> usize {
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

/// Axis-aligned integer rectangle in terminal cells or logical pixels.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct TileRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl TileRect {
    /// Construct a rectangle at `(x, y)` with `(width, height)`.
    #[must_use]
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Exclusive right edge (`x + width`, saturating on overflow).
    #[must_use]
    pub const fn right(self) -> u16 {
        self.x.saturating_add(self.width)
    }

    /// Exclusive bottom edge (`y + height`, saturating on overflow).
    #[must_use]
    pub const fn bottom(self) -> u16 {
        self.y.saturating_add(self.height)
    }

    /// Returns `true` when width or height is zero.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Area in square cells or logical pixels.
    #[must_use]
    pub const fn area(self) -> u32 {
        (self.width as u32) * (self.height as u32)
    }

    /// Returns `true` when `self` and `other` share any interior area.
    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Returns `true` when `self` lies completely inside `bounds`.
    #[must_use]
    pub const fn within(self, bounds: Self) -> bool {
        self.x >= bounds.x
            && self.y >= bounds.y
            && self.right() <= bounds.right()
            && self.bottom() <= bounds.bottom()
    }
}

/// Canonical dock panel identifiers across TUI, desktop GUI, and WASM surfaces.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DockPanelId {
    #[default]
    Fleet,
    Work,
    Machines,
    Swarms,
    Approvals,
    Tokens,
    Remediation,
    Inspector,
}

impl DockPanelId {
    /// Deterministic panel order for tab bars and collapsed-panel rails.
    pub const ALL: [Self; 8] = [
        Self::Fleet,
        Self::Work,
        Self::Machines,
        Self::Swarms,
        Self::Approvals,
        Self::Tokens,
        Self::Remediation,
        Self::Inspector,
    ];

    /// Stable lowercase identifier for serialization and telemetry.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Fleet => "fleet",
            Self::Work => "work",
            Self::Machines => "machines",
            Self::Swarms => "swarms",
            Self::Approvals => "approvals",
            Self::Tokens => "tokens",
            Self::Remediation => "remediation",
            Self::Inspector => "inspector",
        }
    }

    /// Deterministic companion panel shown in the right column of a 2-column `Standard` split.
    #[must_use]
    pub const fn companion(self) -> Self {
        match self {
            Self::Fleet => Self::Work,
            Self::Work => Self::Inspector,
            Self::Machines => Self::Remediation,
            Self::Swarms => Self::Work,
            Self::Approvals => Self::Inspector,
            Self::Tokens => Self::Inspector,
            Self::Remediation => Self::Machines,
            Self::Inspector => Self::Fleet,
        }
    }

    /// Deterministic center panel shown in a 3-column `Wide` workbench alongside `Inspector`.
    #[must_use]
    pub const fn wide_center(self) -> Self {
        match self {
            Self::Fleet => Self::Work,
            Self::Work => Self::Machines,
            Self::Machines => Self::Remediation,
            Self::Swarms => Self::Work,
            Self::Approvals => Self::Work,
            Self::Tokens => Self::Approvals,
            Self::Remediation => Self::Machines,
            Self::Inspector => Self::Work,
        }
    }
}

/// One placed panel tile inside a [`DockLayoutPlan`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct DockTile {
    pub panel: DockPanelId,
    pub rect: TileRect,
    pub focused: bool,
}

/// Deterministic, non-overlapping responsive panel layout plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DockLayoutPlan {
    pub viewport: TileRect,
    pub tier: DockViewportTier,
    pub focused: DockPanelId,
    pub status_bar: Option<TileRect>,
    pub tiles: Vec<DockTile>,
    pub collapsed_panels: Vec<DockPanelId>,
    pub too_small: bool,
}

impl DockLayoutPlan {
    /// Compute a responsive tiling plan from terminal column/row dimensions.
    ///
    /// Dimensions below [`MIN_DOCK_WIDTH`] × [`MIN_DOCK_HEIGHT`] fail closed with
    /// `too_small = true`, zero tiles, and all panels collapsed.
    #[must_use]
    pub fn compute(width: u16, height: u16, focused: DockPanelId) -> Self {
        let tier = DockViewportTier::from_cols(width);
        Self::compute_for_tier(width, height, tier, focused)
    }

    /// Compute a responsive tiling plan from pixel viewport dimensions (`768px` / `1280px` tiers).
    #[must_use]
    pub fn compute_px(width_px: u16, height_px: u16, focused: DockPanelId) -> Self {
        let tier = DockViewportTier::from_px(width_px);
        Self::compute_for_tier(width_px, height_px, tier, focused)
    }

    /// Compute a deterministic, non-overlapping tiling plan for an explicit [`DockViewportTier`].
    #[must_use]
    pub fn compute_for_tier(
        width: u16,
        height: u16,
        tier: DockViewportTier,
        focused: DockPanelId,
    ) -> Self {
        let viewport = TileRect::new(0, 0, width, height);
        if width < MIN_DOCK_WIDTH || height < MIN_DOCK_HEIGHT {
            return Self {
                viewport,
                tier,
                focused,
                status_bar: None,
                tiles: Vec::new(),
                collapsed_panels: DockPanelId::ALL.to_vec(),
                too_small: true,
            };
        }

        let content_h = height.saturating_sub(DOCK_STATUS_BAR_HEIGHT);
        let status_bar = Some(TileRect::new(0, content_h, width, DOCK_STATUS_BAR_HEIGHT));

        let tiles = match tier {
            DockViewportTier::Compact => vec![DockTile {
                panel: focused,
                rect: TileRect::new(0, 0, width, content_h),
                focused: true,
            }],
            DockViewportTier::Standard => {
                let left_w =
                    pct_span(width, DOCK_STANDARD_LEFT_PCT).clamp(1, width.saturating_sub(1));
                let right_w = width.saturating_sub(left_w);
                vec![
                    DockTile {
                        panel: focused,
                        rect: TileRect::new(0, 0, left_w, content_h),
                        focused: true,
                    },
                    DockTile {
                        panel: focused.companion(),
                        rect: TileRect::new(left_w, 0, right_w, content_h),
                        focused: false,
                    },
                ]
            }
            DockViewportTier::Wide => {
                let left_w = pct_span(width, DOCK_WIDE_LEFT_PCT).clamp(1, width.saturating_sub(2));
                let max_center = width.saturating_sub(left_w).saturating_sub(1);
                let center_w = pct_span(width, DOCK_WIDE_CENTER_PCT).clamp(1, max_center);
                let right_x = left_w.saturating_add(center_w);
                let right_w = width.saturating_sub(right_x);
                let (left_panel, center_panel, right_panel) = if focused == DockPanelId::Inspector {
                    (
                        DockPanelId::Fleet,
                        DockPanelId::Work,
                        DockPanelId::Inspector,
                    )
                } else {
                    (focused, focused.wide_center(), DockPanelId::Inspector)
                };
                vec![
                    DockTile {
                        panel: left_panel,
                        rect: TileRect::new(0, 0, left_w, content_h),
                        focused: left_panel == focused,
                    },
                    DockTile {
                        panel: center_panel,
                        rect: TileRect::new(left_w, 0, center_w, content_h),
                        focused: center_panel == focused,
                    },
                    DockTile {
                        panel: right_panel,
                        rect: TileRect::new(right_x, 0, right_w, content_h),
                        focused: right_panel == focused,
                    },
                ]
            }
        };

        let collapsed_panels = DockPanelId::ALL
            .iter()
            .copied()
            .filter(|panel| !tiles.iter().any(|tile| tile.panel == *panel))
            .collect();

        Self {
            viewport,
            tier,
            focused,
            status_bar,
            tiles,
            collapsed_panels,
            too_small: false,
        }
    }

    /// Verify geometric and structural invariants: non-overlapping tiles within viewport,
    /// complete disjoint partition of [`DockPanelId::ALL`], and exact focus ownership.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        if self.too_small {
            return self.tiles.is_empty()
                && self.status_bar.is_none()
                && self.collapsed_panels.len() == DockPanelId::ALL.len();
        }
        let Some(bar) = self.status_bar else {
            return false;
        };
        if bar.is_empty() || !bar.within(self.viewport) {
            return false;
        }
        let mut focused_count = 0usize;
        for (idx, tile) in self.tiles.iter().enumerate() {
            if tile.rect.is_empty() || !tile.rect.within(self.viewport) || tile.rect.overlaps(bar) {
                return false;
            }
            if tile.focused {
                if tile.panel != self.focused {
                    return false;
                }
                focused_count += 1;
            }
            for other in self.tiles.iter().skip(idx.saturating_add(1)) {
                if tile.panel == other.panel || tile.rect.overlaps(other.rect) {
                    return false;
                }
            }
        }
        if focused_count != 1 {
            return false;
        }
        let total = self.tiles.len().saturating_add(self.collapsed_panels.len());
        if total != DockPanelId::ALL.len() {
            return false;
        }
        DockPanelId::ALL.iter().all(|panel| {
            let in_tiles = self.tiles.iter().any(|t| t.panel == *panel);
            let in_collapsed = self.collapsed_panels.contains(panel);
            in_tiles ^ in_collapsed
        })
    }
}

fn pct_span(total: u16, pct: u16) -> u16 {
    let scaled = (u32::from(total).saturating_mul(u32::from(pct))) / 100;
    u16::try_from(scaled).unwrap_or(total)
}

/// Semantic visual token mapped 1:1 to `identity.css`, Ratatui TrueColor, and GPUI Kit.
///
/// Invariant: `BrandIdentity` (PMS 179 red) is strictly reserved for the Kiln mark/door and
/// active busy sweep — active pane focus MUST use `FocusInkBorder` + `FocusHeaderInverted`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenRole {
    BrandIdentity,
    FocusInkBorder,
    FocusHeaderInverted,
    HairlineBorder,
    EditorDarkSurface,
    StatusRunning,
    StatusSuccess,
    StatusFailure,
    StatusWarning,
    StatusQueued,
    StatusUnknown,
    StatusCancelled,
    SelectionFill,
}

/// One pane leaf holding a primary buffer plus any overflow tabs folded on narrower screens.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PaneNode {
    pub id: PaneId,
    pub tabs: Vec<BufferUri>,
    pub active_tab: usize,
}

impl PaneNode {
    /// Create a single-tab pane leaf.
    #[must_use]
    pub fn single(id: PaneId, buffer: BufferUri) -> Self {
        Self {
            id,
            tabs: vec![buffer],
            active_tab: 0,
        }
    }

    /// Return the currently active buffer in this pane.
    #[must_use]
    pub fn active_buffer(&self) -> Option<&BufferUri> {
        self.tabs.get(self.active_tab).or_else(|| self.tabs.first())
    }
}

/// Binary Space Partition tiling tree.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum SplitTree {
    Leaf(PaneNode),
    Split {
        axis: Axis,
        /// Percentage allocated to `first` (clamped `20..=80`).
        ratio_pct: u8,
        first: Box<SplitTree>,
        second: Box<SplitTree>,
    },
}

impl SplitTree {
    /// Collect all pane IDs in deterministic in-order traversal.
    #[must_use]
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.collect_ids(&mut out);
        out
    }

    fn collect_ids(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Leaf(pane) => out.push(pane.id),
            Self::Split { first, second, .. } => {
                first.collect_ids(out);
                second.collect_ids(out);
            }
        }
    }

    /// Count leaf panes in this tree.
    #[must_use]
    pub fn pane_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split { first, second, .. } => first.pane_count() + second.pane_count(),
        }
    }

    /// Find a leaf pane immutably by ID.
    #[must_use]
    pub fn find(&self, target: PaneId) -> Option<&PaneNode> {
        match self {
            Self::Leaf(pane) if pane.id == target => Some(pane),
            Self::Leaf(_) => None,
            Self::Split { first, second, .. } => first.find(target).or_else(|| second.find(target)),
        }
    }

    /// Find a leaf pane mutably by ID.
    pub fn find_mut(&mut self, target: PaneId) -> Option<&mut PaneNode> {
        match self {
            Self::Leaf(pane) if pane.id == target => Some(pane),
            Self::Leaf(_) => None,
            Self::Split { first, second, .. } => {
                first.find_mut(target).or_else(|| second.find_mut(target))
            }
        }
    }

    /// Split `target` pane along `axis`, returning `true` if inserted (refuses past `MAX_PANES`).
    pub fn split_pane(
        &mut self,
        target: PaneId,
        axis: Axis,
        new_id: PaneId,
        new_buffer: BufferUri,
    ) -> bool {
        if self.pane_count() >= MAX_PANES {
            return false;
        }
        self.split_pane_inner(target, axis, new_id, &new_buffer)
    }

    fn split_pane_inner(
        &mut self,
        target: PaneId,
        axis: Axis,
        new_id: PaneId,
        new_buffer: &BufferUri,
    ) -> bool {
        match self {
            Self::Leaf(pane) if pane.id == target => {
                let existing = pane.clone();
                *self = Self::Split {
                    axis,
                    ratio_pct: 50,
                    first: Box::new(Self::Leaf(existing)),
                    second: Box::new(Self::Leaf(PaneNode::single(new_id, new_buffer.clone()))),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                first.split_pane_inner(target, axis, new_id, new_buffer)
                    || second.split_pane_inner(target, axis, new_id, new_buffer)
            }
        }
    }

    /// Close `target` pane if more than 1 pane exists, returning `true` if removed.
    pub fn close_pane(&mut self, target: PaneId) -> bool {
        if self.pane_count() <= 1 {
            return false;
        }
        let replacement = match self {
            Self::Leaf(_) => return false,
            Self::Split { first, second, .. } => {
                if matches!(first.as_ref(), Self::Leaf(p) if p.id == target) {
                    Some((**second).clone())
                } else if matches!(second.as_ref(), Self::Leaf(p) if p.id == target) {
                    Some((**first).clone())
                } else {
                    return first.close_pane(target) || second.close_pane(target);
                }
            }
        };
        if let Some(next) = replacement {
            *self = next;
            return true;
        }
        false
    }

    /// Reset all split ratios to `50%` (`Space w =`).
    pub fn equalize(&mut self) {
        if let Self::Split {
            ratio_pct,
            first,
            second,
            ..
        } = self
        {
            *ratio_pct = 50;
            first.equalize();
            second.equalize();
        }
    }

    /// Build the canonical default layout for a given perspective and responsive viewport tier.
    #[must_use]
    pub fn for_perspective(perspective: Perspective, tier: ViewportTier) -> Self {
        match (perspective, tier) {
            (_, ViewportTier::Phone) => {
                Self::Leaf(PaneNode::single(PaneId(1), perspective.default_buffer()))
            }
            (Perspective::Cockpit, ViewportTier::Laptop) => Self::Split {
                axis: Axis::Vertical,
                ratio_pct: 36,
                first: Box::new(Self::Leaf(PaneNode::single(PaneId(1), BufferUri::Triage))),
                second: Box::new(Self::Leaf(PaneNode {
                    id: PaneId(2),
                    tabs: vec![
                        BufferUri::CairnIndex {
                            repo: String::new(),
                        },
                        BufferUri::Fleet,
                        BufferUri::Claims,
                    ],
                    active_tab: 0,
                })),
            },
            (Perspective::Cockpit, ViewportTier::Wide) => Self::Split {
                axis: Axis::Vertical,
                ratio_pct: 45,
                first: Box::new(Self::Split {
                    axis: Axis::Horizontal,
                    ratio_pct: 55,
                    first: Box::new(Self::Leaf(PaneNode::single(PaneId(1), BufferUri::Triage))),
                    second: Box::new(Self::Leaf(PaneNode::single(
                        PaneId(3),
                        BufferUri::CairnIndex {
                            repo: String::new(),
                        },
                    ))),
                }),
                second: Box::new(Self::Split {
                    axis: Axis::Horizontal,
                    ratio_pct: 55,
                    first: Box::new(Self::Leaf(PaneNode::single(PaneId(2), BufferUri::Attempts))),
                    second: Box::new(Self::Leaf(PaneNode::single(PaneId(4), BufferUri::Fleet))),
                }),
            },
            (Perspective::Mosaic, ViewportTier::Laptop) => Self::Split {
                axis: Axis::Vertical,
                ratio_pct: 50,
                first: Box::new(Self::Leaf(PaneNode::single(PaneId(1), BufferUri::Attempts))),
                second: Box::new(Self::Leaf(PaneNode {
                    id: PaneId(2),
                    tabs: vec![
                        BufferUri::SwarmBoard {
                            board: String::from("bots.general"),
                        },
                        BufferUri::Claims,
                    ],
                    active_tab: 0,
                })),
            },
            (Perspective::Mosaic, ViewportTier::Wide) => Self::Split {
                axis: Axis::Vertical,
                ratio_pct: 50,
                first: Box::new(Self::Split {
                    axis: Axis::Horizontal,
                    ratio_pct: 50,
                    first: Box::new(Self::Leaf(PaneNode::single(PaneId(1), BufferUri::Attempts))),
                    second: Box::new(Self::Leaf(PaneNode::single(PaneId(3), BufferUri::Claims))),
                }),
                second: Box::new(Self::Split {
                    axis: Axis::Horizontal,
                    ratio_pct: 50,
                    first: Box::new(Self::Leaf(PaneNode::single(PaneId(2), BufferUri::Fleet))),
                    second: Box::new(Self::Leaf(PaneNode::single(
                        PaneId(4),
                        BufferUri::SwarmBoard {
                            board: String::from("bots.general"),
                        },
                    ))),
                }),
            },
            (Perspective::Review, ViewportTier::Laptop | ViewportTier::Wide) => Self::Split {
                axis: Axis::Vertical,
                ratio_pct: 32,
                first: Box::new(Self::Leaf(PaneNode::single(
                    PaneId(1),
                    BufferUri::Queue {
                        repo: String::new(),
                    },
                ))),
                second: Box::new(Self::Leaf(PaneNode::single(PaneId(2), BufferUri::Runs))),
            },
            (Perspective::CiFleet, ViewportTier::Laptop) => Self::Split {
                axis: Axis::Vertical,
                ratio_pct: 40,
                first: Box::new(Self::Leaf(PaneNode::single(PaneId(1), BufferUri::Runs))),
                second: Box::new(Self::Leaf(PaneNode {
                    id: PaneId(2),
                    tabs: vec![BufferUri::Fleet, BufferUri::Claims, BufferUri::Repos],
                    active_tab: 0,
                })),
            },
            (Perspective::CiFleet, ViewportTier::Wide) => Self::Split {
                axis: Axis::Vertical,
                ratio_pct: 42,
                first: Box::new(Self::Split {
                    axis: Axis::Horizontal,
                    ratio_pct: 50,
                    first: Box::new(Self::Leaf(PaneNode::single(PaneId(1), BufferUri::Runs))),
                    second: Box::new(Self::Leaf(PaneNode::single(PaneId(3), BufferUri::Fleet))),
                }),
                second: Box::new(Self::Split {
                    axis: Axis::Horizontal,
                    ratio_pct: 65,
                    first: Box::new(Self::Leaf(PaneNode::single(PaneId(2), BufferUri::Claims))),
                    second: Box::new(Self::Leaf(PaneNode::single(PaneId(4), BufferUri::Repos))),
                }),
            },
        }
    }
}

/// Steering dock target badge mode (single-target only; never blind broadcast).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SteeringMode {
    PromptAgent {
        machine: String,
        target_id: String,
    },
    AnswerDecision {
        decision_id: String,
        target_id: String,
    },
    CommentReview {
        change_id: String,
    },
}

/// Layer-1 contextual bottom dock (mutually exclusive — at most 1 active above the Modeline).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "dock", rename_all = "snake_case")]
pub enum Layer1Dock {
    None,
    SteeringBar {
        target: SteeringMode,
        draft: String,
    },
    Tier2bConfirm {
        verb: Verb,
        summary: String,
        target_ids: Vec<String>,
    },
    BatchReceipts {
        ledger: BatchReceiptLedger,
    },
    CommandBar {
        input: String,
    },
    FilterBar {
        query: String,
    },
}

/// Layer-2 transient floating overlay (renders with `6px 6px 0` hard offset shadow).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "overlay", rename_all = "snake_case")]
pub enum Layer2Overlay {
    None,
    WhichKey {
        chord: PendingChord,
    },
    FuzzyPicker {
        query: String,
    },
    ActionMenu,
    Help,
    Tier3DestructiveGuard {
        verb: Verb,
        target_id: String,
        fence: Option<u64>,
        cli_command: String,
        reason: String,
        stale_shifted: bool,
    },
}

/// Deterministic render frame projected by pure `kiln-ui-core` for Browser WASM or Ratatui TUI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceFrame {
    pub perspective: Perspective,
    pub viewport_tier: ViewportTier,
    pub mode: Mode,
    pub focused_pane: PaneId,
    pub zoomed_pane: Option<PaneId>,
    pub active_focus_border: TokenRole,
    pub active_focus_header: TokenRole,
    pub top_strip_px: u16,
    pub modeline_px: u16,
    pub pane_header_px: u16,
    pub modeline_hints: Vec<HintEntry>,
    pub which_key: Vec<HintEntry>,
    pub dock: Layer1Dock,
    pub overlay: Layer2Overlay,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_viewport_tier_boundaries_match_cols_and_px_specs() {
        assert_eq!(DockViewportTier::from_cols(0), DockViewportTier::Compact);
        assert_eq!(DockViewportTier::from_cols(79), DockViewportTier::Compact);
        assert_eq!(DockViewportTier::from_cols(80), DockViewportTier::Standard);
        assert_eq!(DockViewportTier::from_cols(139), DockViewportTier::Standard);
        assert_eq!(DockViewportTier::from_cols(140), DockViewportTier::Wide);

        assert_eq!(DockViewportTier::from_px(0), DockViewportTier::Compact);
        assert_eq!(DockViewportTier::from_px(767), DockViewportTier::Compact);
        assert_eq!(DockViewportTier::from_px(768), DockViewportTier::Standard);
        assert_eq!(DockViewportTier::from_px(1279), DockViewportTier::Standard);
        assert_eq!(DockViewportTier::from_px(1280), DockViewportTier::Wide);

        assert_eq!(
            DockViewportTier::from(ViewportTier::Phone),
            DockViewportTier::Compact
        );
        assert_eq!(
            DockViewportTier::from(ViewportTier::Laptop),
            DockViewportTier::Standard
        );
        assert_eq!(
            DockViewportTier::from(ViewportTier::Wide),
            DockViewportTier::Wide
        );
    }

    #[test]
    fn dock_layout_computes_non_overlapping_tiles_across_all_tiers_and_panels() {
        for panel in DockPanelId::ALL {
            for (width, height, expected_tier, expected_tiles) in [
                (60, 20, DockViewportTier::Compact, 1usize),
                (100, 30, DockViewportTier::Standard, 2usize),
                (160, 40, DockViewportTier::Wide, 3usize),
                (u16::MAX, 50, DockViewportTier::Wide, 3usize),
            ] {
                let plan = DockLayoutPlan::compute(width, height, panel);
                assert!(!plan.too_small);
                assert_eq!(plan.tier, expected_tier);
                assert_eq!(plan.tiles.len(), expected_tiles);
                assert!(plan.is_valid());
                // Deterministic across repeated invocations.
                assert_eq!(plan, DockLayoutPlan::compute(width, height, panel));

                // Tiles + status bar exactly tile the viewport with zero gaps or overlaps.
                let tiles_area: u32 = plan.tiles.iter().map(|t| t.rect.area()).sum();
                let bar_area = plan.status_bar.map_or(0, TileRect::area);
                assert_eq!(tiles_area + bar_area, plan.viewport.area());

                // Wide tier always includes Inspector in the 3-column workbench.
                if expected_tier == DockViewportTier::Wide {
                    assert!(plan.tiles.iter().any(|t| t.panel == DockPanelId::Inspector));
                }
            }
        }
    }

    #[test]
    fn dock_layout_px_matches_pixel_breakpoints() {
        let compact = DockLayoutPlan::compute_px(640, 480, DockPanelId::Approvals);
        assert_eq!(compact.tier, DockViewportTier::Compact);
        assert_eq!(compact.tiles.len(), 1);
        assert!(compact.is_valid());

        let standard = DockLayoutPlan::compute_px(1024, 768, DockPanelId::Tokens);
        assert_eq!(standard.tier, DockViewportTier::Standard);
        assert_eq!(standard.tiles.len(), 2);
        assert!(standard.is_valid());

        let wide = DockLayoutPlan::compute_px(1440, 900, DockPanelId::Remediation);
        assert_eq!(wide.tier, DockViewportTier::Wide);
        assert_eq!(wide.tiles.len(), 3);
        assert!(wide.is_valid());
    }

    #[test]
    fn zero_and_tiny_dimensions_fail_closed_cleanly_and_invalid_plans_are_detected() {
        for (w, h) in [(0, 0), (0, 24), (80, 0), (1, 1), (15, 20), (120, 3)] {
            let plan = DockLayoutPlan::compute(w, h, DockPanelId::Fleet);
            assert!(plan.too_small);
            assert!(plan.tiles.is_empty());
            assert!(plan.status_bar.is_none());
            assert_eq!(plan.collapsed_panels.len(), DockPanelId::ALL.len());
            assert!(plan.is_valid());
        }

        // Negative: corrupted overlapping tiles fail `is_valid()`.
        let mut corrupted = DockLayoutPlan::compute(100, 30, DockPanelId::Fleet);
        if let Some(second) = corrupted.tiles.get_mut(1) {
            second.rect.x = 0;
        }
        assert!(!corrupted.is_valid());

        // Negative: out-of-bounds tile fails `is_valid()`.
        let mut oob = DockLayoutPlan::compute(60, 20, DockPanelId::Work);
        if let Some(first) = oob.tiles.get_mut(0) {
            first.rect.width = 61;
        }
        assert!(!oob.is_valid());
    }
}
