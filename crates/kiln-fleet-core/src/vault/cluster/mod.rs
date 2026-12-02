//! Pure swarm orchestration control plane: scoped run boards, bounded
//! delegation, separated `@verifier` repair loops, deterministic watchdog,
//! and quota failover.
//!
//! Every transition in this module is a pure function over recorded state and
//! an explicit `now_ms` timestamp; shells own SQLite persistence, HTTP/CLI/MCP
//! transport, and clocks. Board post text is strictly untrusted data and never
//! mutates claims, scopes, roles, budgets, or publication state.

mod entry;
mod feed;
mod judge;
mod model;
mod monitor;
#[cfg(test)]
mod tests;

pub mod admission {
    pub use super::entry::*;
}
pub mod board {
    pub use super::feed::*;
}
pub mod verdict {
    pub use super::judge::*;
}
pub mod watchdog {
    pub use super::monitor::*;
}

pub use entry::*;
pub use feed::*;
pub use judge::*;
pub use model::*;
pub use monitor::*;
