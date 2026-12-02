#![cfg(unix)]
//! End-to-end integration tests for live SDLC control: hot-reloading policy/slot
//! overrides, closed-loop remediation apply, opt-in autonomous reconciler ticks,
//! and dynamic compute autoscaling.

mod fixture;
mod parta;
mod partb;
mod partc;
mod partd;
