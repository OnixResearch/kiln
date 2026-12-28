//! Pure-Rust operations CLIs (`onix-worktree-gc`, `onix-deploy`, `kiln-hot-ship`, `kiln disk-gc`).

pub mod aspen_world_cmd;
pub mod common;
pub mod converge_daemon;
pub mod deploy;
pub mod deploy_claims;
pub mod deploy_cli;
pub mod deploy_scripts;
pub mod disk_gc;
pub mod hot_ship;
pub mod iroh_converge;
pub mod machine_drain;
pub mod verify_runner;
pub mod worktree_gc;

#[cfg(test)]
mod deploy_guard_tests;
