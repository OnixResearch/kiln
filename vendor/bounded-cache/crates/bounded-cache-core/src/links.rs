//! Pure LRU and free-list link algebra over array indices.
//!
//! All operations mutate caller-supplied slices. They allocate nothing and
//! perform no I/O. Every index access is bounds-guarded and surfaces an error
//! instead of panicking.
//!
//! Preconditions: the caller only passes indices that the shell has already
//! admitted as linked (for `LruState::unlink`) or as free (for the free list).

/// A report that a link operation received an out-of-range index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkError {
    /// The offending index.
    pub index: u32,
    /// The length of the accessed array.
    pub length: usize,
}

impl core::fmt::Display for LinkError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            formatter,
            "link index {} outside array of length {}",
            self.index, self.length
        )
    }
}

impl core::error::Error for LinkError {}

/// The predecessor and successor of one LRU node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LruLinks {
    /// The predecessor slot index in the LRU chain.
    pub prev: Option<u32>,
    /// The successor slot index in the LRU chain.
    pub next: Option<u32>,
}

impl LruLinks {
    /// Creates an unlinked link pair.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            prev: None,
            next: None,
        }
    }
}

impl Default for LruLinks {
    fn default() -> Self {
        Self::new()
    }
}

/// The mutable head and tail of one doubly-linked LRU chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LruState {
    head: Option<u32>,
    tail: Option<u32>,
}

impl LruState {
    /// Creates an empty LRU chain.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            head: None,
            tail: None,
        }
    }

    /// Returns the most recently used slot index.
    #[must_use]
    pub const fn head(self) -> Option<u32> {
        self.head
    }

    /// Returns the least recently used slot index, which is the eviction
    /// candidate.
    #[must_use]
    pub const fn tail(self) -> Option<u32> {
        self.tail
    }

    /// Returns true when the chain holds no nodes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.head.is_none() && self.tail.is_none()
    }

    /// Detaches a linked slot from the chain.
    ///
    /// The slot's own links become empty. When the chain empties, head and
    /// tail both become `None`.
    ///
    /// # Errors
    ///
    /// Returns `LinkError` when the index is outside the link array.
    ///
    /// # Panics
    ///
    /// Does not panic; every index is bounds-guarded before use.
    pub fn unlink(&mut self, index: u32, links: &mut [LruLinks]) -> Result<(), LinkError> {
        let length = links.len();
        if index as usize >= length {
            return Err(LinkError { index, length });
        }
        let node = links[index as usize];
        match node.prev {
            Some(prev) => links[prev as usize].next = node.next,
            None => self.head = node.next,
        }
        match node.next {
            Some(next) => links[next as usize].prev = node.prev,
            None => self.tail = node.prev,
        }
        if self.head.is_none() {
            self.tail = None;
        }
        links[index as usize] = LruLinks::new();
        Ok(())
    }

    /// Attaches a slot at the most recently used end.
    ///
    /// The generation counter increments and the slot's promotion stamp is
    /// updated, so this operation also records promotion time. When a node is
    /// already linked elsewhere, the caller must detach it first.
    ///
    /// # Errors
    ///
    /// Returns `LinkError` when the index is outside the link or stamp array.
    ///
    /// # Panics
    ///
    /// Does not panic; every index is bounds-guarded before use.
    pub fn push_mru(
        &mut self,
        index: u32,
        links: &mut [LruLinks],
        last_promoted: &mut [u64],
        generation: &mut u64,
    ) -> Result<(), LinkError> {
        let link_len = links.len();
        if index as usize >= link_len {
            return Err(LinkError {
                index,
                length: link_len,
            });
        }
        let stamp_len = last_promoted.len();
        if index as usize >= stamp_len {
            return Err(LinkError {
                index,
                length: stamp_len,
            });
        }
        let old_head = self.head;
        *generation = generation.wrapping_add(1);
        last_promoted[index as usize] = *generation;
        let node = &mut links[index as usize];
        node.prev = None;
        node.next = old_head;
        match old_head {
            Some(head) => links[head as usize].prev = Some(index),
            None => self.tail = Some(index),
        }
        self.head = Some(index);
        Ok(())
    }
}

/// The mutation head of one singly-linked free-list chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreeState {
    head: Option<u32>,
}

impl Default for LruState {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for FreeState {
    fn default() -> Self {
        Self::new()
    }
}

impl FreeState {
    /// Creates an empty free list.
    #[must_use]
    pub const fn new() -> Self {
        Self { head: None }
    }

    /// Returns the next free slot index.
    #[must_use]
    pub const fn head(self) -> Option<u32> {
        self.head
    }

    /// Returns true when no free slot exists.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.head.is_none()
    }

    /// Pushes a slot onto the free list.
    ///
    /// The supplied `next` array records the free-chain successor of each
    /// slot; the previous head becomes the successor of the new free slot.
    ///
    /// # Errors
    ///
    /// Returns `LinkError` when the index is outside the successor array.
    ///
    /// # Panics
    ///
    /// Does not panic; every index is bounds-guarded before use.
    pub fn push(&mut self, index: u32, next: &mut [Option<u32>]) -> Result<(), LinkError> {
        let length = next.len();
        if index as usize >= length {
            return Err(LinkError { index, length });
        }
        let old_head = self.head;
        match old_head {
            Some(head) if head as usize >= length => {
                return Err(LinkError {
                    index: head,
                    length,
                });
            }
            _ => {}
        }
        next[index as usize] = old_head;
        self.head = Some(index);
        Ok(())
    }

    /// Pops the head slot from the free list.
    ///
    /// The popped slot's successor is cleared.
    ///
    /// # Errors
    ///
    /// Returns `LinkError` when the head index is outside the successor
    /// array.
    ///
    /// # Panics
    ///
    /// Does not panic; every index is bounds-guarded before use.
    pub fn pop(&mut self, next: &mut [Option<u32>]) -> Result<Option<u32>, LinkError> {
        let Some(head) = self.head else {
            return Ok(None);
        };
        let length = next.len();
        if head as usize >= length {
            return Err(LinkError {
                index: head,
                length,
            });
        }
        let successor = next[head as usize];
        next[head as usize] = None;
        self.head = successor;
        Ok(Some(head))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links_3() -> [LruLinks; 3] {
        [LruLinks::new(), LruLinks::new(), LruLinks::new()]
    }

    #[test]
    fn push_mru_links_head_and_tail() {
        let mut state = LruState::new();
        let mut links = links_3();
        let mut stamps = [0u64; 3];
        let mut generation = 0u64;

        state
            .push_mru(1, &mut links, &mut stamps, &mut generation)
            .unwrap();
        assert_eq!(state.head(), Some(1));
        assert_eq!(state.tail(), Some(1));
        assert_eq!(stamps[1], 1);

        state
            .push_mru(2, &mut links, &mut stamps, &mut generation)
            .unwrap();
        assert_eq!(state.head(), Some(2));
        assert_eq!(state.tail(), Some(1));
        assert_eq!(links[2].next, Some(1));
        assert_eq!(links[1].prev, Some(2));
    }

    #[test]
    fn unlink_middle_reconnects_neighbors() {
        let mut state = LruState::new();
        let mut links = links_3();
        let mut stamps = [0u64; 3];
        let mut generation = 0u64;
        for index in [0u32, 1, 2] {
            state
                .push_mru(index, &mut links, &mut stamps, &mut generation)
                .unwrap();
        }
        // Chain is 2 -> 1 -> 0.
        state.unlink(1, &mut links).unwrap();
        assert_eq!(state.head(), Some(2));
        assert_eq!(state.tail(), Some(0));
        assert_eq!(links[2].next, Some(0));
        assert_eq!(links[0].prev, Some(2));
        assert_eq!(links[1], LruLinks::new());
    }

    #[test]
    fn unlink_only_node_empties_chain() {
        let mut state = LruState::new();
        let mut links = links_3();
        let mut stamps = [0u64; 3];
        let mut generation = 0u64;
        state
            .push_mru(1, &mut links, &mut stamps, &mut generation)
            .unwrap();
        state.unlink(1, &mut links).unwrap();
        assert!(state.is_empty());
        assert_eq!(state.head(), None);
        assert_eq!(state.tail(), None);
    }

    #[test]
    fn unlink_out_of_range_negative() {
        let mut state = LruState::new();
        let mut links = links_3();
        assert_eq!(
            state.unlink(7, &mut links),
            Err(LinkError {
                index: 7,
                length: 3
            })
        );
    }

    #[test]
    fn push_mru_out_of_range_negative() {
        let mut state = LruState::new();
        let mut links = links_3();
        let mut stamps = [0u64; 3];
        let mut generation = 0u64;
        assert_eq!(
            state.push_mru(9, &mut links, &mut stamps, &mut generation),
            Err(LinkError {
                index: 9,
                length: 3
            })
        );
    }

    #[test]
    fn free_list_pop_and_push_round_trip() {
        let mut state = FreeState::new();
        let mut next = [None, None, None];
        state.push(0, &mut next).unwrap();
        state.push(1, &mut next).unwrap();
        assert_eq!(state.head(), Some(1));
        assert_eq!(state.pop(&mut next).unwrap(), Some(1));
        assert_eq!(state.pop(&mut next).unwrap(), Some(0));
        assert_eq!(state.pop(&mut next).unwrap(), None);
        assert!(state.is_empty());
    }

    #[test]
    fn free_push_replaces_head_successor() {
        let mut state = FreeState::new();
        let mut next = [None, None, None];
        state.push(0, &mut next).unwrap();
        state.push(1, &mut next).unwrap();
        assert_eq!(next[1], Some(0));
    }

    #[test]
    fn free_pop_empty_returns_none() {
        let mut state = FreeState::new();
        let mut next = [];
        assert_eq!(state.pop(&mut next).unwrap(), None);
    }

    #[test]
    fn free_out_of_range_negative() {
        let mut state = FreeState::new();
        let mut next = [None, None];
        state.push(0, &mut next).unwrap();
        assert_eq!(
            state.push(5, &mut next),
            Err(LinkError {
                index: 5,
                length: 2
            })
        );
    }
}
