//! Canonical perspective-to-`SplitTree` defaults across responsive viewport tiers.

impl super::SplitTree {
    /// Build the canonical default layout for a given perspective and responsive viewport tier.
    #[must_use]
    pub fn for_perspective(
        perspective: crate::locator::Perspective,
        tier: super::ViewportTier,
    ) -> Self {
        if tier == super::ViewportTier::Phone {
            return leaf(1, perspective.default_buffer());
        }
        match perspective {
            crate::locator::Perspective::Cockpit => cockpit_preset(tier),
            crate::locator::Perspective::Mosaic => mosaic_preset(tier),
            crate::locator::Perspective::Review => review_preset(),
            crate::locator::Perspective::CiFleet => ci_fleet_preset(tier),
        }
    }
}

fn cockpit_preset(tier: super::ViewportTier) -> super::SplitTree {
    if tier == super::ViewportTier::Laptop {
        return split(
            super::Axis::Vertical,
            36,
            leaf(1, crate::locator::BufferUri::Triage),
            tabbed(
                2,
                alloc::vec![
                    crate::locator::BufferUri::CairnIndex {
                        repo: alloc::string::String::new(),
                    },
                    crate::locator::BufferUri::Fleet,
                    crate::locator::BufferUri::Claims,
                ],
            ),
        );
    }
    split(
        super::Axis::Vertical,
        45,
        split(
            super::Axis::Horizontal,
            55,
            leaf(1, crate::locator::BufferUri::Triage),
            leaf(
                3,
                crate::locator::BufferUri::CairnIndex {
                    repo: alloc::string::String::new(),
                },
            ),
        ),
        split(
            super::Axis::Horizontal,
            55,
            leaf(2, crate::locator::BufferUri::Attempts),
            leaf(4, crate::locator::BufferUri::Fleet),
        ),
    )
}

fn mosaic_preset(tier: super::ViewportTier) -> super::SplitTree {
    if tier == super::ViewportTier::Laptop {
        return split(
            super::Axis::Vertical,
            50,
            leaf(1, crate::locator::BufferUri::Attempts),
            tabbed(
                2,
                alloc::vec![
                    crate::locator::BufferUri::SwarmBoard {
                        board: alloc::string::String::from("bots.general"),
                    },
                    crate::locator::BufferUri::Claims,
                ],
            ),
        );
    }
    split(
        super::Axis::Vertical,
        50,
        split(
            super::Axis::Horizontal,
            50,
            leaf(1, crate::locator::BufferUri::Attempts),
            leaf(3, crate::locator::BufferUri::Claims),
        ),
        split(
            super::Axis::Horizontal,
            50,
            leaf(2, crate::locator::BufferUri::Fleet),
            leaf(
                4,
                crate::locator::BufferUri::SwarmBoard {
                    board: alloc::string::String::from("bots.general"),
                },
            ),
        ),
    )
}

fn review_preset() -> super::SplitTree {
    split(
        super::Axis::Vertical,
        32,
        leaf(
            1,
            crate::locator::BufferUri::Queue {
                repo: alloc::string::String::new(),
            },
        ),
        leaf(2, crate::locator::BufferUri::Runs),
    )
}

fn ci_fleet_preset(tier: super::ViewportTier) -> super::SplitTree {
    if tier == super::ViewportTier::Laptop {
        return split(
            super::Axis::Vertical,
            40,
            leaf(1, crate::locator::BufferUri::Runs),
            tabbed(
                2,
                alloc::vec![
                    crate::locator::BufferUri::Fleet,
                    crate::locator::BufferUri::Claims,
                    crate::locator::BufferUri::Repos,
                ],
            ),
        );
    }
    split(
        super::Axis::Vertical,
        42,
        split(
            super::Axis::Horizontal,
            50,
            leaf(1, crate::locator::BufferUri::Runs),
            leaf(3, crate::locator::BufferUri::Fleet),
        ),
        split(
            super::Axis::Horizontal,
            65,
            leaf(2, crate::locator::BufferUri::Claims),
            leaf(4, crate::locator::BufferUri::Repos),
        ),
    )
}

fn leaf(id: u16, buffer: crate::locator::BufferUri) -> super::SplitTree {
    super::SplitTree::Leaf(super::PaneNode::single(super::PaneId(id), buffer))
}

fn tabbed(id: u16, tabs: alloc::vec::Vec<crate::locator::BufferUri>) -> super::SplitTree {
    super::SplitTree::Leaf(super::PaneNode {
        id: super::PaneId(id),
        tabs,
        active_tab: 0,
    })
}

fn split(
    axis: super::Axis,
    ratio_pct: u8,
    first: super::SplitTree,
    second: super::SplitTree,
) -> super::SplitTree {
    super::SplitTree::Split {
        axis,
        ratio_pct,
        first: alloc::boxed::Box::new(first),
        second: alloc::boxed::Box::new(second),
    }
}
