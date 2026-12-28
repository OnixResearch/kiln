#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]
//! Fleet orchestration of interactive coding agents, pure rules.
//!
//! Kiln is the claim authority for the agent fleet: it grants fenced, leased
//! claims over repository paths and machines, follows interactive sessions to
//! a candidate handoff, and raises operator decisions. Every function here is
//! a pure decision over recorded state and observations; shells own the
//! store, the herdr transport, the swarm mirror and clocks.

extern crate alloc;

mod flow;
mod guard;
mod ops;
mod support;
mod surface;
mod vault;

pub mod acp {
    pub use crate::surface::bridge::*;
}
pub mod action_witnesses {
    pub use crate::surface::attest::*;
}
pub mod admission {
    pub use crate::guard::intake::*;
}
pub mod autoscaler {
    pub use crate::flow::elastic::*;
}
pub mod cairn_dag {
    pub use crate::flow::graph::*;
}
pub mod canary_rollout {
    pub use crate::ops::canary_rollout::*;
}
pub mod claims {
    pub use crate::vault::leases::*;
}
pub mod decision {
    pub use crate::vault::choices::*;
}
pub mod drain;
pub mod drain_orchestrator {
    pub use crate::ops::drain_orchestrator::*;
}
pub mod drift {
    pub use crate::ops::skew::*;
}
pub mod fairness {
    pub use crate::flow::balance::*;
}
pub mod finalizers {
    pub use crate::ops::teardown::*;
}
pub mod git_ai {
    pub use crate::guard::origins::*;
}
pub mod guest_move {
    pub use crate::vault::migrate::*;
}
pub mod identity;
pub mod iroh_peer {
    pub use crate::guard::iroh_peer::*;
}
pub mod live_policy {
    pub use crate::guard::rules::*;
}
pub mod mantle_exec;
pub mod multi_user {
    pub use crate::guard::seats::*;
}
pub mod p2p_builder_pool {
    pub use crate::ops::p2p_builder_pool::*;
}
pub mod placement {
    pub use crate::flow::assign::*;
}
pub mod prompt {
    pub use crate::vault::brief::*;
}
pub mod raft_liveness;
pub mod reconciler {
    pub use crate::ops::converge::*;
}
pub mod remediation {
    pub use crate::ops::heal::*;
}
pub mod renewal {
    pub use crate::ops::extend::*;
}
pub mod rising_tide_gate;
pub mod routes {
    pub use crate::surface::endpoints::*;
}
pub mod rpc_registry {
    pub use crate::surface::catalog::*;
}
pub mod scheduling {
    pub use crate::flow::queue::*;
}
pub mod scope {
    pub use crate::implementation::fleet_scope::*;
}
pub mod session {
    pub use crate::vault::runs::*;
}
pub mod speculative_build {
    pub use crate::ops::speculative_build::*;
}
pub mod swarm {
    pub use crate::vault::cluster::*;
}
pub mod tokens {
    pub use crate::guard::keys::*;
}
pub mod units {
    pub use crate::vault::slices::*;
}
pub mod watch {
    pub use crate::flow::stream::*;
}
pub mod wire_types {
    pub use crate::surface::frames::*;
}
pub mod workload_identity {
    pub use crate::guard::creds::*;
}

pub use claims::*;
pub use decision::*;
pub use git_ai::*;
pub use guest_move::*;
pub use identity::GitRevision;
pub use prompt::*;
pub use scope::*;
pub use session::*;
pub use swarm::*;
pub use units::*;

#[cfg(test)]
pub(crate) mod inventory {
    pub use kiln_ci_core::inventory::*;
}
pub(crate) mod implementation {
    pub use kiln_impl_core::*;
}
#[doc(hidden)]
pub mod types {
    pub use kiln_types::*;
}
