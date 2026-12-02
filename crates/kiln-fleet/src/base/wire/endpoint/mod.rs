//! Minimal HTTP/1.1 JSON client for the CLI and the MCP server. They reach
//! Kiln only through the fleet API.

mod discovery;
mod matchers;
#[cfg(test)]
mod tests;
mod transport;

pub const CONNECT_TIMEOUT_MS: u64 = 5_000;
pub const RESPONSE_TIMEOUT_MS: u64 = 60_000;
pub const MAX_RESPONSE_BYTES: u64 = 4 * 1_024 * 1_024;
pub const MAX_HOSTS_CONFIG_BYTES: u64 = 64 * 1_024;
/// Environment variable naming the default server.
pub const SERVER_ENVIRONMENT: &str = "KILN_FLEET_SERVER";
/// Environment variable providing the optional Bearer token.
pub const TOKEN_ENVIRONMENT: &str = "KILN_FLEET_TOKEN";

pub use self::discovery::{
    HostEntry, HostsConfig, ResolvedServer, ServerResolutionInputs, discover_server_from_cwd,
    resolve_server_from_inputs,
};
pub use self::matchers::{normalize_git_remote, remote_matches_pattern};
pub use self::transport::ApiClient;
