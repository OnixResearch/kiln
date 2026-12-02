//! Iterative Binary Space Partition tiling tree operations.

/// One pane leaf holding a primary buffer plus any overflow tabs folded on narrower screens.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PaneNode {
    pub id: super::PaneId,
    pub tabs: alloc::vec::Vec<crate::locator::BufferUri>,
    pub active_tab: usize,
}

impl PaneNode {
    /// Create a single-tab pane leaf.
    #[must_use]
    pub fn single(id: super::PaneId, buffer: crate::locator::BufferUri) -> Self {
        Self {
            id,
            tabs: alloc::vec![buffer],
            active_tab: 0,
        }
    }

    /// Return the currently active buffer in this pane.
    #[must_use]
    pub fn active_buffer(&self) -> Option<&crate::locator::BufferUri> {
        self.tabs.get(self.active_tab).or_else(|| self.tabs.first())
    }
}

/// Binary Space Partition tiling tree.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum SplitTree {
    Leaf(PaneNode),
    Split {
        axis: super::Axis,
        /// Percentage allocated to `first` (clamped `20..=80`).
        ratio_pct: u8,
        first: alloc::boxed::Box<SplitTree>,
        second: alloc::boxed::Box<SplitTree>,
    },
}

impl SplitTree {
    /// Collect all pane IDs in deterministic in-order traversal.
    #[must_use]
    pub fn pane_ids(&self) -> alloc::vec::Vec<super::PaneId> {
        let mut out = alloc::vec::Vec::with_capacity(super::MAX_PANES);
        let mut stack = alloc::vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Leaf(pane) => out.push(pane.id),
                Self::Split { first, second, .. } => {
                    stack.push(second);
                    stack.push(first);
                }
            }
        }
        out
    }

    /// Count leaf panes in this tree.
    #[must_use]
    pub fn pane_count(&self) -> u32 {
        let mut count = 0u32;
        let mut stack = alloc::vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Leaf(_) => count = count.saturating_add(1),
                Self::Split { first, second, .. } => {
                    stack.push(second);
                    stack.push(first);
                }
            }
        }
        count
    }

    /// Find a leaf pane immutably by ID.
    #[must_use]
    pub fn find(&self, target: super::PaneId) -> Option<&PaneNode> {
        let mut stack = alloc::vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Leaf(pane) if pane.id == target => return Some(pane),
                Self::Leaf(_) => {}
                Self::Split { first, second, .. } => {
                    stack.push(second);
                    stack.push(first);
                }
            }
        }
        None
    }

    /// Find a leaf pane mutably by ID.
    pub fn find_mut(&mut self, target: super::PaneId) -> Option<&mut PaneNode> {
        let mut stack: alloc::vec::Vec<&mut Self> = alloc::vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Leaf(pane) => {
                    if pane.id == target {
                        return Some(pane);
                    }
                }
                Self::Split { first, second, .. } => {
                    stack.push(second.as_mut());
                    stack.push(first.as_mut());
                }
            }
        }
        None
    }

    /// Split `target` pane along `axis`, returning `true` if inserted (refuses past `MAX_PANES`).
    pub fn split_pane(
        &mut self,
        target: super::PaneId,
        axis: super::Axis,
        new_id: super::PaneId,
        new_buffer: crate::locator::BufferUri,
    ) -> bool {
        if self.pane_ids().len() >= super::MAX_PANES {
            return false;
        }
        let mut stack: alloc::vec::Vec<&mut Self> = alloc::vec![self];
        while let Some(node) = stack.pop() {
            match node {
                Self::Leaf(pane) if pane.id == target => {
                    let existing = pane.clone();
                    *node = Self::Split {
                        axis,
                        ratio_pct: 50,
                        first: alloc::boxed::Box::new(Self::Leaf(existing)),
                        second: alloc::boxed::Box::new(Self::Leaf(PaneNode::single(
                            new_id, new_buffer,
                        ))),
                    };
                    return true;
                }
                Self::Leaf(_) => {}
                Self::Split { first, second, .. } => {
                    stack.push(second.as_mut());
                    stack.push(first.as_mut());
                }
            }
        }
        false
    }

    /// Close `target` pane if more than 1 pane exists, returning `true` if removed.
    pub fn close_pane(&mut self, target: super::PaneId) -> bool {
        if self.pane_count() <= 1 {
            return false;
        }
        let mut stack: alloc::vec::Vec<&mut Self> = alloc::vec![self];
        while let Some(node) = stack.pop() {
            let replacement = match &*node {
                Self::Leaf(_) => None,
                Self::Split { first, second, .. } => {
                    if matches!(first.as_ref(), Self::Leaf(p) if p.id == target) {
                        Some((**second).clone())
                    } else if matches!(second.as_ref(), Self::Leaf(p) if p.id == target) {
                        Some((**first).clone())
                    } else {
                        None
                    }
                }
            };
            if let Some(next) = replacement {
                *node = next;
                return true;
            }
            if let Self::Split { first, second, .. } = node {
                stack.push(second.as_mut());
                stack.push(first.as_mut());
            }
        }
        false
    }

    /// Reset all split ratios to `50%` (`Space w =`).
    pub fn equalize(&mut self) {
        let mut stack: alloc::vec::Vec<&mut Self> = alloc::vec![self];
        while let Some(node) = stack.pop() {
            if let Self::Split {
                ratio_pct,
                first,
                second,
                ..
            } = node
            {
                *ratio_pct = 50;
                stack.push(second.as_mut());
                stack.push(first.as_mut());
            }
        }
    }
}
