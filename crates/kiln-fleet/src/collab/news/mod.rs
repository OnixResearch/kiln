//! Swarm link: the newest claim window, foreign claims, fleet mirror posts
//! and decision announcements.
//!
//! Kiln posts with its own From address. A post whose outcome is unknown is
//! never repeated: its message id is learned later from the newest window by
//! subject, From and fence.

mod client;
mod filter;
#[cfg(test)]
mod tests;

pub use self::client::*;
pub use self::filter::*;
