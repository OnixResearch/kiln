//! Pure-Rust operations CLIs (`onix-worktree-gc`, `onix-deploy`, `kiln-hot-ship`).

pub mod common;
pub mod deploy;
pub mod deploy_claims;
pub mod deploy_cli;
pub mod deploy_scripts;
pub mod hot_ship;
pub mod worktree_gc;

#[cfg(test)]
mod deploy_guard_tests;
