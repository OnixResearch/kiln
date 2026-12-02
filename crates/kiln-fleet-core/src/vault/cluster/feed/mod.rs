//! Scoped append-only run board, typed posts, `@mention` routing, read cursors,
//! and deterministic replayable mention graph projection.

pub(super) mod alpha;
mod beta;
mod gamma;

pub use alpha::{BoardPost, BoardPostKind, MentionTarget, SwarmBoard};
pub use beta::{BoardPostInput, BoardReadResult, post_to_board, read_board};
pub use gamma::{MentionEdge, MentionGraph, MentionGraphNode, mention_graph};
