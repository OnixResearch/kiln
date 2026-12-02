//! Stdio Agent Client Protocol (ACP v1) server and client shells.
//!
//! - [`AcpServer`] (`kiln-fleet acp`): exposes 100% of Kiln Factory's 117 Fleet
//!   RPCs as a spec-compliant ACP v1 agent over newline-delimited JSON-RPC 2.0,
//!   delegating tool execution to [`crate::mcp::McpServer`].
//! - [`AcpClient`]: thin subprocess/pipe ACP v1 client allowing Kiln to drive
//!   external ACP-speaking coding agents (`omp`, `claude`, `codex`, `agy`) with
//!   workspace-root path confinement on `fs/*` callbacks.

mod callback;
mod driver;
mod host;
mod prompt;
mod rpc;

#[cfg(test)]
mod tests;

pub use driver::{AcpClient, AcpPromptTranscript};
pub use host::AcpServer;
