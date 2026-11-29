//! Authoritative Kiln NASA-1975 (`NHB 1430.2`) identity palette tokens in pure `no_std + alloc`.
//!
//! Mirrors `crates/kiln-dashboard/src/render/identity.css` 1-to-1 so browser WASM,
//! Ratatui/crossterm (`kiln cockpit`), and GPUI surfaces share exact semantic colors.
//!
//! Invariant: NASA red (`BRAND_RED = 0xFC3D21`, PMS 179) is strictly reserved for
//! the Kiln brand mark, title rule block, and busy indicator — NEVER a status tone
//! or active pane focus fill.

use alloc::format;
use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::layout::TokenRole;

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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct KilnRgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl KilnRgb {
    /// Construct an RGB color from a packed `0xRRGGBB` integer literal.
    #[must_use]
    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
        }
    }

    /// Pack into a `0x00RRGGBB` integer.
    #[must_use]
    pub const fn to_hex(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    /// Format as lowercase CSS hex (`#rrggbb`).
    #[must_use]
    pub fn to_css_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// Semantic status tone categories defined in `identity.css`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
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

    /// Resolve a layout [`TokenRole`] onto its exact palette color.
    #[must_use]
    pub const fn resolve_token(&self, role: TokenRole) -> KilnRgb {
        match role {
            TokenRole::BrandIdentity => self.brand,
            TokenRole::FocusInkBorder => self.list_active_border,
            TokenRole::FocusHeaderInverted => self.primary,
            TokenRole::HairlineBorder => self.border,
            TokenRole::EditorDarkSurface => self.editor_background,
            TokenRole::StatusRunning => self.info,
            TokenRole::StatusSuccess => self.success,
            TokenRole::StatusFailure => self.danger,
            TokenRole::StatusWarning => self.warning,
            TokenRole::StatusQueued => self.queued,
            TokenRole::StatusUnknown => self.unknown,
            TokenRole::StatusCancelled => self.cancelled,
            TokenRole::SelectionFill => self.code_selection,
        }
    }
}

/// Canonical light appearance palette matching `identity.css` `light-dark(light, ...)`.
pub const LIGHT_PALETTE: KilnIdentityPalette = KilnIdentityPalette {
    background: KilnRgb::from_hex(0xECECEC),
    foreground: KilnRgb::from_hex(0x0B0B0B),
    muted: KilnRgb::from_hex(0xF4F4F4),
    muted_foreground: KilnRgb::from_hex(0x545454),
    secondary: KilnRgb::from_hex(0xFFFFFF),
    group_box: KilnRgb::from_hex(0xFFFFFF),
    popover: KilnRgb::from_hex(0xFFFFFF),
    accent: KilnRgb::from_hex(0xE2E2E2),
    list_hover: KilnRgb::from_hex(0xF0F0F0),
    list_active: KilnRgb::from_hex(0xE3E3E3),
    list_active_border: KilnRgb::from_hex(0x0B0B0B),
    table_head: KilnRgb::from_hex(0xF4F4F4),
    border: KilnRgb::from_hex(0xC8C8C8),
    border_emphasis: KilnRgb::from_hex(0x8A8A8A),
    frame: KilnRgb::from_hex(0x0B0B0B),
    input_border: KilnRgb::from_hex(0x0B0B0B),
    sidebar: KilnRgb::from_hex(SIDEBAR_BG),
    primary: KilnRgb::from_hex(0x0B0B0B),
    primary_hover: KilnRgb::from_hex(0x333333),
    primary_foreground: KilnRgb::from_hex(0xFFFFFF),
    ring: KilnRgb::from_hex(0x0B0B0B),
    brand: KilnRgb::from_hex(BRAND_RED),
    brand_door: KilnRgb::from_hex(BRAND_DOOR_IDLE),
    brand_live: KilnRgb::from_hex(BRAND_DOOR_LIVE),
    success: KilnRgb::from_hex(0x0B6A30),
    success_background: KilnRgb::from_hex(0xE2F0E6),
    danger: KilnRgb::from_hex(0xB0001B),
    danger_background: KilnRgb::from_hex(0xFBE5E8),
    info: KilnRgb::from_hex(0x0B3D91),
    info_background: KilnRgb::from_hex(0xE4EBF7),
    warning: KilnRgb::from_hex(0x844800),
    warning_background: KilnRgb::from_hex(0xFAEED7),
    queued: KilnRgb::from_hex(0x4F4F4F),
    queued_background: KilnRgb::from_hex(0xEBEBEB),
    cancelled: KilnRgb::from_hex(0x595959),
    cancelled_background: KilnRgb::from_hex(0xE6E6E6),
    unknown: KilnRgb::from_hex(0x665300),
    unknown_background: KilnRgb::from_hex(0xF3EED5),
    editor_background: KilnRgb::from_hex(EDITOR_BG),
    editor_foreground: KilnRgb::from_hex(EDITOR_FG),
    editor_muted_foreground: KilnRgb::from_hex(EDITOR_MUTED_FG),
    code_selection: KilnRgb::from_hex(0xFFF1B3),
};

/// Canonical dark appearance palette matching `identity.css` `light-dark(..., dark)`.
pub const DARK_PALETTE: KilnIdentityPalette = KilnIdentityPalette {
    background: KilnRgb::from_hex(0x0A0A0A),
    foreground: KilnRgb::from_hex(0xF0F0F0),
    muted: KilnRgb::from_hex(0x171717),
    muted_foreground: KilnRgb::from_hex(0xA4A4A4),
    secondary: KilnRgb::from_hex(0x121212),
    group_box: KilnRgb::from_hex(0x101010),
    popover: KilnRgb::from_hex(0x151515),
    accent: KilnRgb::from_hex(0x242424),
    list_hover: KilnRgb::from_hex(0x1B1B1B),
    list_active: KilnRgb::from_hex(0x262626),
    list_active_border: KilnRgb::from_hex(0xD6D6D6),
    table_head: KilnRgb::from_hex(0x171717),
    border: KilnRgb::from_hex(0x333333),
    border_emphasis: KilnRgb::from_hex(0x5E5E5E),
    frame: KilnRgb::from_hex(0x7A7A7A),
    input_border: KilnRgb::from_hex(0x9A9A9A),
    sidebar: KilnRgb::from_hex(SIDEBAR_BG),
    primary: KilnRgb::from_hex(0xF0F0F0),
    primary_hover: KilnRgb::from_hex(0xCFCFCF),
    primary_foreground: KilnRgb::from_hex(0x000000),
    ring: KilnRgb::from_hex(0xFFFFFF),
    brand: KilnRgb::from_hex(BRAND_RED),
    brand_door: KilnRgb::from_hex(BRAND_DOOR_IDLE),
    brand_live: KilnRgb::from_hex(BRAND_DOOR_LIVE),
    success: KilnRgb::from_hex(0x6FD98A),
    success_background: KilnRgb::from_hex(0x0D2615),
    danger: KilnRgb::from_hex(0xFF7E8A),
    danger_background: KilnRgb::from_hex(0x360C12),
    info: KilnRgb::from_hex(0x8FB6FF),
    info_background: KilnRgb::from_hex(0x0E1B36),
    warning: KilnRgb::from_hex(0xF2BD5C),
    warning_background: KilnRgb::from_hex(0x2F2108),
    queued: KilnRgb::from_hex(0xC2C2C2),
    queued_background: KilnRgb::from_hex(0x202020),
    cancelled: KilnRgb::from_hex(0xA9A9A9),
    cancelled_background: KilnRgb::from_hex(0x1C1C1C),
    unknown: KilnRgb::from_hex(0xDED087),
    unknown_background: KilnRgb::from_hex(0x28230D),
    editor_background: KilnRgb::from_hex(EDITOR_BG),
    editor_foreground: KilnRgb::from_hex(EDITOR_FG),
    editor_muted_foreground: KilnRgb::from_hex(EDITOR_MUTED_FG),
    code_selection: KilnRgb::from_hex(0x3A3313),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_hex_parity_matches_identity_css() {
        assert_eq!(BRAND_RED, 0xFC3D21);
        assert_eq!(BRAND_DOOR_IDLE, 0x0B0B0B);
        assert_eq!(BRAND_DOOR_LIVE, 0xFFC23D);
        assert_eq!(SIDEBAR_BG, 0x000000);
        assert_eq!(EDITOR_BG, 0x050505);

        assert_eq!(LIGHT_PALETTE.background.to_css_hex(), "#ececec");
        assert_eq!(DARK_PALETTE.background.to_css_hex(), "#0a0a0a");
        assert_eq!(LIGHT_PALETTE.foreground.to_css_hex(), "#0b0b0b");
        assert_eq!(DARK_PALETTE.foreground.to_css_hex(), "#f0f0f0");
        assert_eq!(LIGHT_PALETTE.brand.to_hex(), BRAND_RED);
        assert_eq!(DARK_PALETTE.brand.to_hex(), BRAND_RED);
        assert_eq!(LIGHT_PALETTE.brand.to_css_hex(), "#fc3d21");
        assert_eq!(LIGHT_PALETTE.brand_door.to_hex(), BRAND_DOOR_IDLE);
        assert_eq!(LIGHT_PALETTE.brand_live.to_hex(), BRAND_DOOR_LIVE);
        assert_eq!(LIGHT_PALETTE.sidebar.to_hex(), SIDEBAR_BG);
        assert_eq!(DARK_PALETTE.sidebar.to_hex(), SIDEBAR_BG);
        assert_eq!(LIGHT_PALETTE.editor_background.to_hex(), EDITOR_BG);
        assert_eq!(DARK_PALETTE.editor_background.to_hex(), EDITOR_BG);
        assert_eq!(LIGHT_PALETTE.danger.to_css_hex(), "#b0001b");
        assert_eq!(DARK_PALETTE.danger.to_css_hex(), "#ff7e8a");
        assert_eq!(LIGHT_PALETTE.info.to_css_hex(), "#0b3d91");
        assert_eq!(DARK_PALETTE.info.to_css_hex(), "#8fb6ff");
        assert_eq!(LIGHT_PALETTE.success.to_css_hex(), "#0b6a30");
        assert_eq!(DARK_PALETTE.success.to_css_hex(), "#6fd98a");
        assert_eq!(LIGHT_PALETTE.warning.to_css_hex(), "#844800");
        assert_eq!(DARK_PALETTE.warning.to_css_hex(), "#f2bd5c");
        assert_eq!(LIGHT_PALETTE.code_selection.to_css_hex(), "#fff1b3");
        assert_eq!(DARK_PALETTE.code_selection.to_css_hex(), "#3a3313");
    }

    #[test]
    fn nasa_red_is_never_a_status_tone_or_focus_color() {
        let brand = KilnRgb::from_hex(BRAND_RED);
        let tones = [
            SignalTone::Success,
            SignalTone::Danger,
            SignalTone::Info,
            SignalTone::Warning,
            SignalTone::Queued,
            SignalTone::Cancelled,
            SignalTone::Unknown,
        ];
        for palette in [&LIGHT_PALETTE, &DARK_PALETTE] {
            for tone in tones {
                let (fg, bg) = palette.signal_pair(tone);
                assert_ne!(fg, brand);
                assert_ne!(bg, brand);
            }
            for role in [
                TokenRole::FocusInkBorder,
                TokenRole::FocusHeaderInverted,
                TokenRole::HairlineBorder,
                TokenRole::EditorDarkSurface,
                TokenRole::StatusRunning,
                TokenRole::StatusSuccess,
                TokenRole::StatusFailure,
                TokenRole::StatusWarning,
                TokenRole::StatusQueued,
                TokenRole::StatusUnknown,
                TokenRole::StatusCancelled,
                TokenRole::SelectionFill,
            ] {
                assert_ne!(palette.resolve_token(role), brand);
            }
            assert_eq!(palette.resolve_token(TokenRole::BrandIdentity), brand);
        }
    }
}
