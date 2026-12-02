//! Declarative single-source-of-truth Fleet `/v1/*` RPC registry (`no_std + alloc`).
//!
//! Captures every HTTP route served by `kiln-fleet`, its access tier, CLI
//! subcommand, MCP tool name, web-proxy admission policy, and authority-table
//! route string so shells and conformance tests share one pure catalog.

mod check;
mod model;
mod resolve;

#[cfg(test)]
mod suite;

pub use self::check::validate_rpc_registry;
pub use self::model::{
    AccessTier, FLEET_RPC_REGISTRY, FleetRpcSpec, HttpMethod, MAX_CLI_COMMAND_BYTES,
    MAX_FLEET_RPCS, MAX_MCP_TOOL_BYTES, MAX_RPC_ID_BYTES, MAX_RPC_PATH_BYTES, WebProxyPolicy,
};
pub use self::resolve::{is_web_proxy_admitted, lookup_mcp_tool, lookup_rpc};
