/// Maximum number of endpoints permitted in one registry slice.
pub const MAX_FLEET_RPCS: usize = 256;
/// Maximum byte length of an endpoint identifier slug.
pub const MAX_RPC_ID_BYTES: usize = 96;
/// Maximum byte length of a `/v1/*` path template or concrete request path.
pub const MAX_RPC_PATH_BYTES: usize = 128;
/// Maximum byte length of a CLI command label.
pub const MAX_CLI_COMMAND_BYTES: usize = 64;
/// Maximum byte length of an MCP tool name.
pub const MAX_MCP_TOOL_BYTES: usize = 64;

/// HTTP method supported by Fleet `/v1/*` RPC endpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    /// Canonical uppercase HTTP method token.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// Caller authorization tier enforced on a Fleet endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessTier {
    PublicRead,
    PeerWrite,
    OperatorWrite,
}

/// Whether and how `/api/fleet/*` in `kiln-web-service` may proxy the route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WebProxyPolicy {
    Denied,
    ExactPath,
    Parameterized,
}

/// Declarative specification for one Fleet `/v1/*` endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FleetRpcSpec {
    pub id: &'static str,
    pub method: HttpMethod,
    pub path: &'static str,
    pub access: AccessTier,
    pub cli_command: Option<&'static str>,
    pub mcp_tool: Option<&'static str>,
    pub web_proxy: WebProxyPolicy,
    pub authority_route: &'static str,
}

/// Canonical catalog of every `/v1/*` Fleet control-plane RPC endpoint.
///
/// Derived directly from the exhaustive [`crate::routes::FleetRpcId`] enum so
/// route additions cannot drift from path-parameter or query classifications.
pub const FLEET_RPC_REGISTRY: &[FleetRpcSpec] = &crate::routes::FLEET_RPC_SPECS;
