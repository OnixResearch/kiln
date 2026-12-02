//! Unit tests for responsive dock tiling and viewport tier breakpoints.

#[test]
fn dock_viewport_tier_boundaries_match_cols_and_px_specs() {
    assert_eq!(
        super::DockViewportTier::from_cols(0),
        super::DockViewportTier::Compact
    );
    assert_eq!(
        super::DockViewportTier::from_cols(79),
        super::DockViewportTier::Compact
    );
    assert_eq!(
        super::DockViewportTier::from_cols(80),
        super::DockViewportTier::Standard
    );
    assert_eq!(
        super::DockViewportTier::from_cols(139),
        super::DockViewportTier::Standard
    );
    assert_eq!(
        super::DockViewportTier::from_cols(140),
        super::DockViewportTier::Wide
    );

    assert_eq!(
        super::DockViewportTier::from_px(0),
        super::DockViewportTier::Compact
    );
    assert_eq!(
        super::DockViewportTier::from_px(767),
        super::DockViewportTier::Compact
    );
    assert_eq!(
        super::DockViewportTier::from_px(768),
        super::DockViewportTier::Standard
    );
    assert_eq!(
        super::DockViewportTier::from_px(1279),
        super::DockViewportTier::Standard
    );
    assert_eq!(
        super::DockViewportTier::from_px(1280),
        super::DockViewportTier::Wide
    );

    assert_eq!(
        super::DockViewportTier::from(super::ViewportTier::Phone),
        super::DockViewportTier::Compact
    );
    assert_eq!(
        super::DockViewportTier::from(super::ViewportTier::Laptop),
        super::DockViewportTier::Standard
    );
    assert_eq!(
        super::DockViewportTier::from(super::ViewportTier::Wide),
        super::DockViewportTier::Wide
    );
}

#[test]
fn dock_layout_computes_non_overlapping_tiles_across_all_tiers_and_panels() {
    for panel in super::DockPanelId::ALL {
        for (width, height, expected_tier, expected_tiles) in [
            (60, 20, super::DockViewportTier::Compact, 1usize),
            (100, 30, super::DockViewportTier::Standard, 2usize),
            (160, 40, super::DockViewportTier::Wide, 3usize),
            (u16::MAX, 50, super::DockViewportTier::Wide, 3usize),
        ] {
            let plan = super::DockLayoutPlan::compute(width, height, panel);
            assert!(!plan.too_small);
            assert_eq!(plan.tier, expected_tier);
            assert_eq!(plan.tiles.len(), expected_tiles);
            assert!(plan.is_valid());
            assert_eq!(plan, super::DockLayoutPlan::compute(width, height, panel));

            let tiles_area: u32 = plan.tiles.iter().map(|t| t.rect.area()).sum();
            let bar_area = plan.status_bar.map_or(0, super::TileRect::area);
            assert_eq!(tiles_area + bar_area, plan.viewport.area());

            if expected_tier == super::DockViewportTier::Wide {
                assert!(
                    plan.tiles
                        .iter()
                        .any(|t| t.panel == super::DockPanelId::Inspector)
                );
            }
        }
    }
}

#[test]
fn dock_layout_px_matches_pixel_breakpoints() {
    let compact = super::DockLayoutPlan::compute_px(640, 480, super::DockPanelId::Approvals);
    assert_eq!(compact.tier, super::DockViewportTier::Compact);
    assert_eq!(compact.tiles.len(), 1);
    assert!(compact.is_valid());

    let standard = super::DockLayoutPlan::compute_px(1024, 768, super::DockPanelId::Tokens);
    assert_eq!(standard.tier, super::DockViewportTier::Standard);
    assert_eq!(standard.tiles.len(), 2);
    assert!(standard.is_valid());

    let wide = super::DockLayoutPlan::compute_px(1440, 900, super::DockPanelId::Remediation);
    assert_eq!(wide.tier, super::DockViewportTier::Wide);
    assert_eq!(wide.tiles.len(), 3);
    assert!(wide.is_valid());
}

#[test]
fn zero_and_tiny_dimensions_fail_closed_cleanly_and_invalid_plans_are_detected() {
    for (w, h) in [(0, 0), (0, 24), (80, 0), (1, 1), (15, 20), (120, 3)] {
        let plan = super::DockLayoutPlan::compute(w, h, super::DockPanelId::Fleet);
        assert!(plan.too_small);
        assert!(plan.tiles.is_empty());
        assert!(plan.status_bar.is_none());
        assert_eq!(plan.collapsed_panels.len(), super::DockPanelId::ALL.len());
        assert!(plan.is_valid());
    }

    let mut corrupted = super::DockLayoutPlan::compute(100, 30, super::DockPanelId::Fleet);
    if let Some(second) = corrupted.tiles.get_mut(1) {
        second.rect.x = 0;
    }
    assert!(!corrupted.is_valid());

    let mut oob = super::DockLayoutPlan::compute(60, 20, super::DockPanelId::Work);
    if let Some(first) = oob.tiles.get_mut(0) {
        first.rect.width = 61;
    }
    assert!(!oob.is_valid());
}
