#![cfg(unix)]
//! End-to-end dispatch: admitted interactive work is claimed, placed in a
//! scripted herdr that creates a real git worktree, prompted, handed off
//! through the API and captured from a local git repository.

mod fixture;
mod parta;
mod partb;
mod scen;
mod setup;
