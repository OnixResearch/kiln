//! Axis-aligned tile rectangles, canonical dock panel IDs, and semantic visual tokens.

/// Axis-aligned integer rectangle in terminal cells or logical pixels.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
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
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Hash,
    Ord,
    PartialOrd,
    serde::Serialize,
    serde::Deserialize,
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

/// Semantic visual token mapped 1:1 to `identity.css`, Ratatui TrueColor, and GPUI Kit.
///
/// Invariant: `BrandIdentity` (PMS 179 red) is strictly reserved for the Kiln mark/door and
/// active busy sweep — active pane focus MUST use `FocusInkBorder` + `FocusHeaderInverted`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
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
