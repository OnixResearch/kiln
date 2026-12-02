//! Responsive dock tiling plan and geometric invariant validator.

/// One placed panel tile inside a [`DockLayoutPlan`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct DockTile {
    pub panel: super::DockPanelId,
    pub rect: super::TileRect,
    pub focused: bool,
}

/// Deterministic, non-overlapping responsive panel layout plan.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DockLayoutPlan {
    pub viewport: super::TileRect,
    pub tier: super::DockViewportTier,
    pub focused: super::DockPanelId,
    pub status_bar: Option<super::TileRect>,
    pub tiles: alloc::vec::Vec<DockTile>,
    pub collapsed_panels: alloc::vec::Vec<super::DockPanelId>,
    pub too_small: bool,
}

impl DockLayoutPlan {
    /// Compute a responsive tiling plan from terminal column/row dimensions.
    ///
    /// Dimensions below [`super::MIN_DOCK_WIDTH`] × [`super::MIN_DOCK_HEIGHT`] fail closed with
    /// `too_small = true`, zero tiles, and all panels collapsed.
    #[must_use]
    pub fn compute(width: u16, height: u16, focused: super::DockPanelId) -> Self {
        let tier = super::DockViewportTier::from_cols(width);
        Self::compute_for_tier(width, height, tier, focused)
    }

    /// Compute a responsive tiling plan from pixel viewport dimensions (`768px` / `1280px` tiers).
    #[must_use]
    pub fn compute_px(width_px: u16, height_px: u16, focused: super::DockPanelId) -> Self {
        let tier = super::DockViewportTier::from_px(width_px);
        Self::compute_for_tier(width_px, height_px, tier, focused)
    }

    /// Compute a deterministic, non-overlapping tiling plan for an explicit [`super::DockViewportTier`].
    #[must_use]
    pub fn compute_for_tier(
        width: u16,
        height: u16,
        tier: super::DockViewportTier,
        focused: super::DockPanelId,
    ) -> Self {
        let viewport = super::TileRect::new(0, 0, width, height);
        if width < super::MIN_DOCK_WIDTH || height < super::MIN_DOCK_HEIGHT {
            return Self {
                viewport,
                tier,
                focused,
                status_bar: None,
                tiles: alloc::vec::Vec::new(),
                collapsed_panels: super::DockPanelId::ALL.to_vec(),
                too_small: true,
            };
        }

        let content_h = height.saturating_sub(super::DOCK_STATUS_BAR_HEIGHT);
        let status_bar = Some(super::TileRect::new(
            0,
            content_h,
            width,
            super::DOCK_STATUS_BAR_HEIGHT,
        ));
        let tiles = build_tier_tiles(width, content_h, tier, focused);
        let collapsed_panels = super::DockPanelId::ALL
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
    /// complete disjoint partition of [`super::DockPanelId::ALL`], and exact focus ownership.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        if self.too_small {
            return self.tiles.is_empty()
                && self.status_bar.is_none()
                && self.collapsed_panels.len() == super::DockPanelId::ALL.len();
        }
        let Some(bar) = self.status_bar else {
            return false;
        };
        if bar.is_empty() || !bar.within(self.viewport) {
            return false;
        }
        if !self.tiles_are_disjoint_and_focused(bar) {
            return false;
        }
        let total = self.tiles.len().saturating_add(self.collapsed_panels.len());
        if total != super::DockPanelId::ALL.len() {
            return false;
        }
        super::DockPanelId::ALL.iter().all(|panel| {
            let is_in_tiles = self.tiles.iter().any(|t| t.panel == *panel);
            let is_in_collapsed = self.collapsed_panels.contains(panel);
            is_in_tiles ^ is_in_collapsed
        })
    }

    fn tiles_are_disjoint_and_focused(&self, bar: super::TileRect) -> bool {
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
        focused_count == 1
    }
}

fn build_tier_tiles(
    width: u16,
    content_h: u16,
    tier: super::DockViewportTier,
    focused: super::DockPanelId,
) -> alloc::vec::Vec<DockTile> {
    match tier {
        super::DockViewportTier::Compact => alloc::vec![DockTile {
            panel: focused,
            rect: super::TileRect::new(0, 0, width, content_h),
            focused: true,
        }],
        super::DockViewportTier::Standard => {
            let left_w =
                pct_span(width, super::DOCK_STANDARD_LEFT_PCT).clamp(1, width.saturating_sub(1));
            let right_w = width.saturating_sub(left_w);
            alloc::vec![
                DockTile {
                    panel: focused,
                    rect: super::TileRect::new(0, 0, left_w, content_h),
                    focused: true,
                },
                DockTile {
                    panel: focused.companion(),
                    rect: super::TileRect::new(left_w, 0, right_w, content_h),
                    focused: false,
                },
            ]
        }
        super::DockViewportTier::Wide => build_wide_tiles(width, content_h, focused),
    }
}

fn build_wide_tiles(
    width: u16,
    content_h: u16,
    focused: super::DockPanelId,
) -> alloc::vec::Vec<DockTile> {
    let left_w = pct_span(width, super::DOCK_WIDE_LEFT_PCT).clamp(1, width.saturating_sub(2));
    let max_center = width.saturating_sub(left_w).saturating_sub(1);
    let center_w = pct_span(width, super::DOCK_WIDE_CENTER_PCT).clamp(1, max_center);
    let right_x = left_w.saturating_add(center_w);
    let right_w = width.saturating_sub(right_x);
    let (left_panel, center_panel, right_panel) = if focused == super::DockPanelId::Inspector {
        (
            super::DockPanelId::Fleet,
            super::DockPanelId::Work,
            super::DockPanelId::Inspector,
        )
    } else {
        (
            focused,
            focused.wide_center(),
            super::DockPanelId::Inspector,
        )
    };
    alloc::vec![
        DockTile {
            panel: left_panel,
            rect: super::TileRect::new(0, 0, left_w, content_h),
            focused: left_panel == focused,
        },
        DockTile {
            panel: center_panel,
            rect: super::TileRect::new(left_w, 0, center_w, content_h),
            focused: center_panel == focused,
        },
        DockTile {
            panel: right_panel,
            rect: super::TileRect::new(right_x, 0, right_w, content_h),
            focused: right_panel == focused,
        },
    ]
}

fn pct_span(total: u16, pct: u16) -> u16 {
    let scaled = (u32::from(total).saturating_mul(u32::from(pct))) / 100;
    u16::try_from(scaled).unwrap_or(total)
}
