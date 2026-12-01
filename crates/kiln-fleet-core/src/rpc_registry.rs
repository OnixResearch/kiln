//! Declarative single-source-of-truth Fleet `/v1/*` RPC registry (`no_std + alloc`).
//!
//! Captures every HTTP route served by `kiln-fleet`, its access tier, CLI
//! subcommand, MCP tool name, web-proxy admission policy, and authority-table
//! route string so shells and conformance tests share one pure catalog.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;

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

/// Validate a slice of [`FleetRpcSpec`] entries for structural integrity and uniqueness.
pub fn validate_rpc_registry(specs: &[FleetRpcSpec]) -> Result<(), String> {
    if specs.len() > MAX_FLEET_RPCS {
        return Err(format!(
            "registry length {} exceeds maximum {MAX_FLEET_RPCS}",
            specs.len()
        ));
    }

    let mut seen_ids = BTreeSet::new();
    let mut seen_routes = BTreeSet::new();
    let mut seen_mcp_tools = BTreeSet::new();

    for spec in specs {
        validate_id(spec.id)?;
        if !seen_ids.insert(spec.id) {
            return Err(format!("duplicate rpc id `{}`", spec.id));
        }

        let has_params = validate_template_path(spec.path, spec.id)?;
        if !seen_routes.insert((spec.method.as_str(), spec.path)) {
            return Err(format!(
                "duplicate rpc route `{} {}`",
                spec.method.as_str(),
                spec.path
            ));
        }

        let expected_authority = format!("{} {}", spec.method.as_str(), spec.path);
        if spec.authority_route != expected_authority {
            return Err(format!(
                "rpc `{}` authority_route `{}` does not match `{expected_authority}`",
                spec.id, spec.authority_route
            ));
        }

        if spec.method == HttpMethod::Get {
            match spec.access {
                AccessTier::PublicRead => {}
                AccessTier::OperatorWrite if spec.path.starts_with("/v1/placement/") => {}
                AccessTier::PeerWrite | AccessTier::OperatorWrite => {
                    return Err(format!(
                        "GET rpc `{}` cannot use write access tier {:?}",
                        spec.id, spec.access
                    ));
                }
            }
        }

        match (spec.web_proxy, has_params) {
            (WebProxyPolicy::Denied, _) => {}
            (WebProxyPolicy::ExactPath, false) => {}
            (WebProxyPolicy::Parameterized, true) => {}
            (WebProxyPolicy::ExactPath, true) => {
                return Err(format!(
                    "rpc `{}` uses ExactPath proxy policy on parameterized path `{}`",
                    spec.id, spec.path
                ));
            }
            (WebProxyPolicy::Parameterized, false) => {
                return Err(format!(
                    "rpc `{}` uses Parameterized proxy policy on exact path `{}`",
                    spec.id, spec.path
                ));
            }
        }

        if let Some(cli) = spec.cli_command {
            validate_cli_command(cli, spec.id)?;
        }

        if let Some(tool) = spec.mcp_tool {
            validate_mcp_tool(tool, spec.id)?;
            if !seen_mcp_tools.insert(tool) {
                return Err(format!("duplicate mcp_tool `{tool}`"));
            }
        }
    }

    Ok(())
}

/// Match a concrete `(method, path)` against `FLEET_RPC_REGISTRY`, preferring exact matches.
#[must_use]
pub fn lookup_rpc(method: HttpMethod, path: &str) -> Option<&'static FleetRpcSpec> {
    if !is_valid_concrete_v1_path(path) {
        return None;
    }
    if let Some(exact) = FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.method == method && spec.path == path)
    {
        return Some(exact);
    }
    FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.method == method && template_matches(spec.path, path))
}

/// Resolve an MCP tool name to its registered [`FleetRpcSpec`].
#[must_use]
pub fn lookup_mcp_tool(tool_name: &str) -> Option<&'static FleetRpcSpec> {
    if !is_valid_mcp_tool_chars(tool_name) {
        return None;
    }
    FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.mcp_tool == Some(tool_name))
}

/// Return whether `/api/fleet/*` is permitted to forward `(method, v1_path)`.
#[must_use]
pub fn is_web_proxy_admitted(method: HttpMethod, v1_path: &str) -> bool {
    match lookup_rpc(method, v1_path) {
        Some(spec) => matches!(
            spec.web_proxy,
            WebProxyPolicy::ExactPath | WebProxyPolicy::Parameterized
        ),
        None => false,
    }
}

fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_RPC_ID_BYTES {
        return Err(format!("invalid rpc id length for `{id}`"));
    }
    let valid = id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        return Err(format!("invalid characters in rpc id `{id}`"));
    }
    Ok(())
}

fn validate_template_path(path: &str, id: &str) -> Result<bool, String> {
    if path.len() > MAX_RPC_PATH_BYTES {
        return Err(format!("rpc `{id}` path `{path}` exceeds max length"));
    }
    let Some(rest) = path.strip_prefix("/v1/") else {
        return Err(format!("rpc `{id}` path `{path}` must start with /v1/"));
    };
    if rest.is_empty() || rest.ends_with('/') {
        return Err(format!("rpc `{id}` path `{path}` has empty edge segment"));
    }
    if path.contains('?') || path.contains('#') || path.contains('\\') {
        return Err(format!(
            "rpc `{id}` path `{path}` contains forbidden punctuation"
        ));
    }
    let mut has_params = false;
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains("..") {
            return Err(format!(
                "rpc `{id}` path `{path}` contains invalid segment `{segment}`"
            ));
        }
        if segment.contains('{') || segment.contains('}') {
            let Some(inner) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
                return Err(format!(
                    "rpc `{id}` path `{path}` has malformed parameter segment `{segment}`"
                ));
            };
            if inner.is_empty()
                || !inner
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                return Err(format!(
                    "rpc `{id}` path `{path}` has invalid parameter name `{segment}`"
                ));
            }
            has_params = true;
        } else if !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(format!(
                "rpc `{id}` path `{path}` has invalid literal segment `{segment}`"
            ));
        }
    }
    Ok(has_params)
}

fn validate_cli_command(command: &str, id: &str) -> Result<(), String> {
    if command.is_empty() || command.len() > MAX_CLI_COMMAND_BYTES || command.trim() != command {
        return Err(format!("rpc `{id}` has invalid cli_command `{command}`"));
    }
    if !command
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b' ' | b'-'))
    {
        return Err(format!(
            "rpc `{id}` cli_command `{command}` contains invalid characters"
        ));
    }
    Ok(())
}

fn is_valid_mcp_tool_chars(tool: &str) -> bool {
    !tool.is_empty()
        && tool.len() <= MAX_MCP_TOOL_BYTES
        && tool
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn validate_mcp_tool(tool: &str, id: &str) -> Result<(), String> {
    if !is_valid_mcp_tool_chars(tool) {
        return Err(format!("rpc `{id}` has invalid mcp_tool `{tool}`"));
    }
    Ok(())
}

fn is_valid_concrete_v1_path(path: &str) -> bool {
    if path.len() > MAX_RPC_PATH_BYTES {
        return false;
    }
    let Some(rest) = path.strip_prefix("/v1/") else {
        return false;
    };
    if rest.is_empty() || rest.ends_with('/') {
        return false;
    }
    if path.contains('?')
        || path.contains('#')
        || path.contains('\\')
        || path.contains('%')
        || path.contains('{')
        || path.contains('}')
    {
        return false;
    }
    rest.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && !segment.contains("..")
            && segment.bytes().all(|b| b.is_ascii_graphic())
    })
}

fn is_param_segment(segment: &str) -> bool {
    segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2
}

fn template_matches(template: &str, concrete: &str) -> bool {
    let Some(t_rest) = template.strip_prefix("/v1/") else {
        return false;
    };
    let Some(c_rest) = concrete.strip_prefix("/v1/") else {
        return false;
    };
    let mut t_segs = t_rest.split('/');
    let mut c_segs = c_rest.split('/');
    loop {
        match (t_segs.next(), c_segs.next()) {
            (Some(t), Some(c)) => {
                if is_param_segment(t) {
                    if c.is_empty() {
                        return false;
                    }
                } else if t != c {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
#[path = "rpc_registry_tests.rs"]
mod tests;
