//! Fleet `/v1/*` RPC registry route resolution and endpoint matching.

/// Resolve a concrete `(method, path)` against `FLEET_RPC_REGISTRY`, preserving
/// exact trailing-slash and `placement/*/plan` route boundaries.
#[must_use]
pub fn lookup_rpc_route(
    method: &str,
    path: &str,
) -> Option<&'static kiln_fleet_core::rpc_registry::FleetRpcSpec> {
    let http_method = match method {
        "GET" => kiln_fleet_core::rpc_registry::HttpMethod::Get,
        "POST" => kiln_fleet_core::rpc_registry::HttpMethod::Post,
        _ => return None,
    };
    let rest = path.strip_prefix("/v1/")?;
    let trimmed = rest.trim_end_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    if rest.ends_with('/')
        && matches!(
            segments.as_slice(),
            ["machines", _, "windows"]
                | [
                    "machines",
                    _,
                    "windows",
                    _,
                    "capture" | "send" | "keys" | "interrupt" | "control" | "stream",
                ]
                | [
                    "machines",
                    _,
                    "windows",
                    _,
                    "control",
                    "acquire" | "release"
                ]
        )
    {
        return None;
    }
    if http_method == kiln_fleet_core::rpc_registry::HttpMethod::Get
        && matches!(
            segments.as_slice(),
            ["placement", "split" | "move" | "guest-move", "plan"]
        )
    {
        return None;
    }
    let normalized = format!("/v1/{trimmed}");
    kiln_fleet_core::rpc_registry::lookup_rpc(http_method, &normalized)
}

// r[impl kiln.fleet.rpc_registry.query_bounds]
// r[impl kiln.fleet.rpc_registry.query_bounds.rejected]
/// Match a Fleet `/v1/*` request against `FLEET_RPC_REGISTRY` and enforce
/// declarative query parameter bounds before handler dispatch.
///
/// # Errors
/// Returns `(400, "fleet_query", diagnostic)` when query validation fails.
pub fn match_rpc_endpoint(
    method: &str,
    path: &str,
    query: Option<&str>,
) -> Result<Option<&'static kiln_fleet_core::rpc_registry::FleetRpcSpec>, (u16, &'static str, String)>
{
    let Some(spec) = lookup_rpc_route(method, path) else {
        return Ok(None);
    };
    super::check::validate_rpc_query(spec, query)
        .map_err(|message| (400, "fleet_query", message))?;
    Ok(Some(spec))
}
