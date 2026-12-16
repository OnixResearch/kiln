//! Kiln fleet service: the claim authority and dispatcher for interactive
//! coding agents across machines.
//!
//! One process serves the bounded fleet API (claims, work, attempts,
//! handoffs, decisions) to authenticated machines and runs one dispatch
//! thread that follows herdr sessions from claimed work to a captured
//! candidate handoff. Every decision is made by the pure
//! `kiln_fleet_core` rules over the durable store; this crate performs
//! effects and reports observations. Agent and swarm text is data.

mod base;
pub mod collab;
pub mod delivery;
#[path = "service/endpoints/mod.rs"]
mod gateway;
mod orchestrate;
pub(crate) mod service;

pub mod acp {
    pub use crate::service::agent::*;
}
pub mod api {
    pub use crate::gateway::*;
}
pub mod autoscaler {
    pub use crate::orchestrate::capacity::scaling::*;
}
pub mod autonomous_factory {
    pub use crate::delivery::autonomous_factory::*;
}
pub mod cairn_dag_slurm {
    pub use crate::delivery::graph::*;
}
pub mod cairn_lifecycle {
    pub use crate::delivery::lifecycle::*;
}
pub mod capture {
    pub use crate::base::proc::artifact::*;
}
pub mod chaos_hypervisor_gate {
    pub use crate::delivery::chaos_hypervisor_gate::*;
}
pub mod cli {
    pub use crate::service::cmd::*;
}
pub mod client {
    pub use crate::base::wire::endpoint::*;
}
pub mod config {
    pub use crate::base::settings::*;
}
pub mod controls {
    pub use crate::orchestrate::guards::*;
}
mod core_observer {
    pub use crate::service::observe::mirror::summary::CoreHost;

    pub(crate) fn observe(
        socket: &std::path::Path,
        version: &str,
        host_aliases: &std::collections::BTreeMap<String, String>,
        update: impl FnMut(Option<std::collections::BTreeMap<String, CoreHost>>),
    ) -> Result<(), &'static str> {
        crate::service::observe::mirror::session::run(socket, version, host_aliases, update)
    }
}
pub mod dispatch {
    pub use crate::orchestrate::runner::*;
}
pub mod exec {
    pub use crate::base::proc::runner::*;
}
pub mod guest_move {
    pub use crate::orchestrate::migration::*;
}
pub mod hc_connections {
    pub use crate::collab::links::*;
}
pub mod hold {
    pub use crate::base::proc::lock::*;
}
pub mod http {
    pub use crate::base::wire::codec::*;
}
pub mod identity {
    pub use crate::base::auth::tailnet::*;
}
pub mod log {
    pub use crate::service::observe::journal::*;
}
pub mod mcp {
    pub use crate::service::tools::host::*;
}
pub mod merge_train {
    pub use crate::delivery::queue::*;
}
pub mod model_promotion_gate {
    pub use crate::delivery::model_promotion_gate::*;
}
pub mod pane_hub {
    pub use crate::collab::mux::*;
}
pub mod projects {
    pub use crate::delivery::catalog::*;
}
pub mod reconcile_exec {
    pub use crate::orchestrate::converge::*;
}
pub mod repositories {
    pub use crate::delivery::repos::*;
}
pub mod runtime;
pub mod server {
    pub use crate::service::net::*;
}
pub mod slurm {
    pub use crate::orchestrate::hpc::*;
}
pub mod step_logs {
    pub use crate::service::observe::step_log_store::*;
}
pub mod store {
    pub use crate::base::ledger::*;
}
pub mod swarm {
    pub use crate::collab::news::*;
}
pub mod telemetry {
    pub use crate::service::observe::metrics::*;
}
pub mod workload_identity {
    pub use crate::base::auth::cred::*;
}
