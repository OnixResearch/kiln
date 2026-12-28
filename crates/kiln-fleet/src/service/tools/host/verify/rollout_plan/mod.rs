//! End-to-end HTTP and MCP roundtrip tests for `POST /v1/fleet/speculative-plan`,
//! `POST /v1/fleet/canary-plan`, `kiln_speculative_plan`, and `kiln_canary_plan`.

mod closed_loop_e2e;
mod cursor_and_gates;
mod harness;
mod http_mcp_core;
mod live_fleet_and_reload;
mod status_and_audit;
mod watchdog_ingestion;

pub(self) use super::super::{INVALID_PARAMS, McpServer};
