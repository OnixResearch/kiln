//! HTTP route dispatchers for all 83 extended MCP operations.

mod delivery;
mod panes;
mod placement;
mod queue;
mod system;

pub(super) fn json_get(path: String) -> Result<Option<super::DispatchRoute>, String> {
    Ok(Some(super::DispatchRoute::Json {
        method: "GET",
        path,
        body: None,
        claim_fence_update: None,
    }))
}

pub(super) fn json_post(
    path: String,
    body: serde_json::Value,
) -> Result<Option<super::DispatchRoute>, String> {
    Ok(Some(super::DispatchRoute::Json {
        method: "POST",
        path,
        body: Some(body),
        claim_fence_update: None,
    }))
}

/// Dispatch one of the 83 extended MCP operations to a [`super::DispatchRoute`].
///
/// Returns `Ok(None)` when `name` is not handled here (handled by core 34 operations
/// in `host`), `Ok(Some(route))` when validated, or `Err(msg)` for invalid
/// arguments before any HTTP call.
pub(super) fn dispatch(
    name: &str,
    arguments: &serde_json::Value,
    resolve_fence: super::ClaimFenceResolver<'_>,
) -> Result<Option<super::DispatchRoute>, String> {
    if let Some(route) = system::handle(name, arguments, resolve_fence)? {
        return Ok(Some(route));
    }
    if let Some(route) = queue::handle(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = placement::handle(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = delivery::handle(name, arguments)? {
        return Ok(Some(route));
    }
    panes::handle(name, arguments)
}
