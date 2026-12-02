//! Unit tests for Kiln NASA-1975 identity palette tokens.

#[test]
fn identity_hex_parity_matches_identity_css() {
    assert_eq!(super::BRAND_RED, 0xFC3D21);
    assert_eq!(super::BRAND_DOOR_IDLE, 0x0B0B0B);
    assert_eq!(super::BRAND_DOOR_LIVE, 0xFFC23D);
    assert_eq!(super::SIDEBAR_BG, 0x000000);
    assert_eq!(super::EDITOR_BG, 0x050505);

    assert_eq!(super::LIGHT_PALETTE.background.to_css_hex(), "#ececec");
    assert_eq!(super::DARK_PALETTE.background.to_css_hex(), "#0a0a0a");
    assert_eq!(super::LIGHT_PALETTE.foreground.to_css_hex(), "#0b0b0b");
    assert_eq!(super::DARK_PALETTE.foreground.to_css_hex(), "#f0f0f0");
    assert_eq!(super::LIGHT_PALETTE.brand.to_hex(), super::BRAND_RED);
    assert_eq!(super::DARK_PALETTE.brand.to_hex(), super::BRAND_RED);
    assert_eq!(super::LIGHT_PALETTE.brand.to_css_hex(), "#fc3d21");
    assert_eq!(
        super::LIGHT_PALETTE.brand_door.to_hex(),
        super::BRAND_DOOR_IDLE
    );
    assert_eq!(
        super::LIGHT_PALETTE.brand_live.to_hex(),
        super::BRAND_DOOR_LIVE
    );
    assert_eq!(super::LIGHT_PALETTE.sidebar.to_hex(), super::SIDEBAR_BG);
    assert_eq!(super::DARK_PALETTE.sidebar.to_hex(), super::SIDEBAR_BG);
    assert_eq!(
        super::LIGHT_PALETTE.editor_background.to_hex(),
        super::EDITOR_BG
    );
    assert_eq!(
        super::DARK_PALETTE.editor_background.to_hex(),
        super::EDITOR_BG
    );
    assert_eq!(super::LIGHT_PALETTE.danger.to_css_hex(), "#b0001b");
    assert_eq!(super::DARK_PALETTE.danger.to_css_hex(), "#ff7e8a");
    assert_eq!(super::LIGHT_PALETTE.info.to_css_hex(), "#0b3d91");
    assert_eq!(super::DARK_PALETTE.info.to_css_hex(), "#8fb6ff");
    assert_eq!(super::LIGHT_PALETTE.success.to_css_hex(), "#0b6a30");
    assert_eq!(super::DARK_PALETTE.success.to_css_hex(), "#6fd98a");
    assert_eq!(super::LIGHT_PALETTE.warning.to_css_hex(), "#844800");
    assert_eq!(super::DARK_PALETTE.warning.to_css_hex(), "#f2bd5c");
    assert_eq!(super::LIGHT_PALETTE.code_selection.to_css_hex(), "#fff1b3");
    assert_eq!(super::DARK_PALETTE.code_selection.to_css_hex(), "#3a3313");
}

#[test]
fn nasa_red_is_never_a_status_tone_or_focus_color() {
    let brand = super::KilnRgb::from_hex(super::BRAND_RED);
    let tones = [
        super::SignalTone::Success,
        super::SignalTone::Danger,
        super::SignalTone::Info,
        super::SignalTone::Warning,
        super::SignalTone::Queued,
        super::SignalTone::Cancelled,
        super::SignalTone::Unknown,
    ];
    for palette in [&super::LIGHT_PALETTE, &super::DARK_PALETTE] {
        for tone in tones {
            let (fg, bg) = palette.signal_pair(tone);
            assert_ne!(fg, brand);
            assert_ne!(bg, brand);
        }
        for role in [
            crate::geom::TokenRole::FocusInkBorder,
            crate::geom::TokenRole::FocusHeaderInverted,
            crate::geom::TokenRole::HairlineBorder,
            crate::geom::TokenRole::EditorDarkSurface,
            crate::geom::TokenRole::StatusRunning,
            crate::geom::TokenRole::StatusSuccess,
            crate::geom::TokenRole::StatusFailure,
            crate::geom::TokenRole::StatusWarning,
            crate::geom::TokenRole::StatusQueued,
            crate::geom::TokenRole::StatusUnknown,
            crate::geom::TokenRole::StatusCancelled,
            crate::geom::TokenRole::SelectionFill,
        ] {
            assert_ne!(palette.resolve_token(role), brand);
        }
        assert_eq!(
            palette.resolve_token(crate::geom::TokenRole::BrandIdentity),
            brand
        );
    }
}
