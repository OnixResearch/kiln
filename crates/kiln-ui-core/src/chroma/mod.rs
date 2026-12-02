//! Authoritative Kiln NASA-1975 (`NHB 1430.2`) identity palette tokens in pure `no_std + alloc`.
//!
//! Mirrors `crates/kiln-dashboard/src/render/identity.css` 1-to-1 so browser WASM,
//! Ratatui/crossterm (`kiln cockpit`), and GPUI surfaces share exact semantic colors.
//!
//! Invariant: NASA red (`BRAND_RED = 0xFC3D21`, PMS 179) is strictly reserved for
//! the Kiln brand mark, title rule block, and busy indicator — NEVER a status tone
//! or active pane focus fill.

mod swatches;
#[cfg(test)]
mod tests;

pub use self::swatches::{DARK_PALETTE, LIGHT_PALETTE};

/// NASA red (PMS 179) brand mark & title rule accent (`--brand: #fc3d21`).
pub const BRAND_RED: u32 = 0xFC3D21;
/// Brand mark arched door color when idle (`--brand-door: #0b0b0b`).
pub const BRAND_DOOR_IDLE: u32 = 0x0B0B0B;
/// Brand mark arched door color while live work is running (`--brand-live: #ffc23d`).
pub const BRAND_DOOR_LIVE: u32 = 0xFFC23D;
/// Fixed dark navigation rail background in both appearances (`--sidebar: #000000`).
pub const SIDEBAR_BG: u32 = 0x000000;
/// Fixed dark log/terminal editor background in both appearances (`--editor-background: #050505`).
pub const EDITOR_BG: u32 = 0x050505;
/// Fixed dark log/terminal editor foreground (`--editor-foreground: #e6e6e6`).
pub const EDITOR_FG: u32 = 0xE6E6E6;
/// Fixed dark log/terminal editor muted foreground (`--editor-muted-foreground: #9b9b9b`).
pub const EDITOR_MUTED_FG: u32 = 0x9B9B9B;

/// 24-bit sRGB color triple matching CSS `#rrggbb` tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct KilnRgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl KilnRgb {
    /// Construct an RGB color from a packed `0xRRGGBB` integer literal.
    #[must_use]
    pub const fn from_hex(hex: u32) -> Self {
        let [_, r, g, b] = hex.to_be_bytes();
        Self { r, g, b }
    }

    /// Pack into a `0x00RRGGBB` integer.
    #[must_use]
    pub const fn to_hex(self) -> u32 {
        u32::from_be_bytes([0, self.r, self.g, self.b])
    }

    /// Format as lowercase CSS hex (`#rrggbb`).
    #[must_use]
    pub fn to_css_hex(self) -> alloc::string::String {
        alloc::format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// Semantic status tone categories defined in `identity.css`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalTone {
    Success,
    Danger,
    Info,
    Warning,
    Queued,
    Cancelled,
    Unknown,
}

/// Complete Kiln identity color palette for one appearance (light or dark).
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KilnIdentityPalette {
    pub background: KilnRgb,
    pub foreground: KilnRgb,
    pub muted: KilnRgb,
    pub muted_foreground: KilnRgb,
    pub secondary: KilnRgb,
    pub group_box: KilnRgb,
    pub popover: KilnRgb,
    pub accent: KilnRgb,
    pub list_hover: KilnRgb,
    pub list_active: KilnRgb,
    pub list_active_border: KilnRgb,
    pub table_head: KilnRgb,
    pub border: KilnRgb,
    pub border_emphasis: KilnRgb,
    pub frame: KilnRgb,
    pub input_border: KilnRgb,
    pub sidebar: KilnRgb,
    pub primary: KilnRgb,
    pub primary_hover: KilnRgb,
    pub primary_foreground: KilnRgb,
    pub ring: KilnRgb,
    pub brand: KilnRgb,
    pub brand_door: KilnRgb,
    pub brand_live: KilnRgb,
    pub success: KilnRgb,
    pub success_background: KilnRgb,
    pub danger: KilnRgb,
    pub danger_background: KilnRgb,
    pub info: KilnRgb,
    pub info_background: KilnRgb,
    pub warning: KilnRgb,
    pub warning_background: KilnRgb,
    pub queued: KilnRgb,
    pub queued_background: KilnRgb,
    pub cancelled: KilnRgb,
    pub cancelled_background: KilnRgb,
    pub unknown: KilnRgb,
    pub unknown_background: KilnRgb,
    pub editor_background: KilnRgb,
    pub editor_foreground: KilnRgb,
    pub editor_muted_foreground: KilnRgb,
    pub code_selection: KilnRgb,
}

impl KilnIdentityPalette {
    /// Return the `(foreground, background)` pair for a semantic status tone.
    #[must_use]
    pub const fn signal_pair(&self, tone: SignalTone) -> (KilnRgb, KilnRgb) {
        match tone {
            SignalTone::Success => (self.success, self.success_background),
            SignalTone::Danger => (self.danger, self.danger_background),
            SignalTone::Info => (self.info, self.info_background),
            SignalTone::Warning => (self.warning, self.warning_background),
            SignalTone::Queued => (self.queued, self.queued_background),
            SignalTone::Cancelled => (self.cancelled, self.cancelled_background),
            SignalTone::Unknown => (self.unknown, self.unknown_background),
        }
    }

    /// Resolve a layout [`crate::geom::TokenRole`] onto its exact palette color.
    #[must_use]
    pub const fn resolve_token(&self, role: crate::geom::TokenRole) -> KilnRgb {
        match role {
            crate::geom::TokenRole::BrandIdentity => self.brand,
            crate::geom::TokenRole::FocusInkBorder => self.list_active_border,
            crate::geom::TokenRole::FocusHeaderInverted => self.primary,
            crate::geom::TokenRole::HairlineBorder => self.border,
            crate::geom::TokenRole::EditorDarkSurface => self.editor_background,
            crate::geom::TokenRole::StatusRunning => self.info,
            crate::geom::TokenRole::StatusSuccess => self.success,
            crate::geom::TokenRole::StatusFailure => self.danger,
            crate::geom::TokenRole::StatusWarning => self.warning,
            crate::geom::TokenRole::StatusQueued => self.queued,
            crate::geom::TokenRole::StatusUnknown => self.unknown,
            crate::geom::TokenRole::StatusCancelled => self.cancelled,
            crate::geom::TokenRole::SelectionFill => self.code_selection,
        }
    }
}
