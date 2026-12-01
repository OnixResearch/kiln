//! Kiln fleet service: the claim authority and dispatcher for interactive
//! coding agents across machines.
//!
//! One process serves the bounded fleet API (claims, work, attempts,
//! handoffs, decisions) to authenticated machines and runs one dispatch
//! thread that follows herdr sessions from claimed work to a captured
//! candidate handoff. Every decision is made by the pure
//! `kiln_fleet_core` rules over the durable store; this crate performs
//! effects and reports observations. Agent and swarm text is data.

pub mod acp;
pub mod api;
pub mod autoscaler;
pub mod cairn_dag_slurm;
pub mod cairn_lifecycle;
pub mod capture;
pub mod cli;
pub mod client;
pub mod config;
pub mod controls;
mod core_observer;
pub mod dispatch;
pub mod exec;
pub mod guest_move;
pub mod hc_connections;
pub mod hold;
pub mod http;
pub mod identity;
pub mod log;
pub mod mcp;
mod mcp_extended;
pub mod merge_train;
pub mod pane_hub;
pub mod projects;
pub mod reconcile_exec;
pub mod repositories;
pub mod server;
pub mod slurm;
pub mod store;
pub mod swarm;
pub mod telemetry;
pub mod workload_identity;
