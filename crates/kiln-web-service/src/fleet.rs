//! Bounded console projection of one loopback fleet coordinator.
//!
//! The console never becomes the coordinator: it forwards only the reviewed
//! fleet API reads and operator commands over the coordinator's loopback
//! listener, with explicit request and response bounds. Fleet identities and
//! domain decisions stay with the fleet service.

mod http;
mod params;
mod queryextra;
#[cfg(test)]
mod tests;

pub(crate) type Client = self::http::Client;
#[cfg(test)]
pub(crate) type EventFrame = self::http::EventFrame;
pub(crate) type ForwardHeaders<'a> = self::http::ForwardHeaders<'a>;
pub(crate) use self::http::{WatchFrame, WatchOpenError, WatchRead};
#[cfg(test)]
pub(crate) const JSON_CONTENT_TYPE: &str = self::http::JSON_CONTENT_TYPE;
#[cfg(test)]
pub(crate) const PROMETHEUS_CONTENT_TYPE: &str = self::http::PROMETHEUS_CONTENT_TYPE;
#[cfg(test)]
pub(crate) const SSE_CONTENT_TYPE: &str = self::http::SSE_CONTENT_TYPE;
pub use crate::upstreamfleet::{
    FLEET_PROFILE_SCHEMA, FleetProfile, FleetRepositoriesSnapshot, FleetRepositoryHost,
    MAX_FLEET_PROFILE_BYTES, MAX_FLEET_REQUEST_BYTES, MAX_FLEET_RESPONSE_BYTES,
    MAX_FLEET_TIMEOUT_MS, MAX_FORWARDED_HEADER_BYTES, MAX_MACHINE_LABEL_BYTES, MAX_PANE_READ_LINES,
    MAX_WATCH_QUERY_BYTES, MAX_WATCH_WAIT_MS, MAX_WINDOW_CAPTURE_QUERY_BYTES,
    MAX_WINDOW_STREAM_HISTORY, MAX_WINDOWS_CONNECTION_QUERY_BYTES, MAX_WINDOWS_LIST_QUERY_BYTES,
    MAX_WINDOWS_STREAM_QUERY_BYTES, MAX_WORK_LIST_QUERY_BYTES, MAX_WORK_OWNER_QUERY_BYTES,
    MIN_FLEET_RESPONSE_BYTES, MIN_FLEET_TIMEOUT_MS,
};

/// Map one console route to the fleet coordinator's coordinator API.
///
/// The mapping delegates route admission to `kiln_fleet_core::rpc_registry`
/// (`FLEET_RPC_REGISTRY`): denied routes are rejected before forwarding,
/// parameterized path segments must satisfy their typed validators, and only
/// explicitly allowlisted query parameters pass through. Swarm routes remain
/// strictly read-only (`GET`).
// r[impl kiln.fleet.swarm.console]
// r[impl kiln.fleet.unified_console_surface]
// r[impl kiln.fleet.live_pane_and_machine_census]
// r[impl kiln.fleet.local_copy_census]
// r[impl kiln.fleet.rpc_registry.proxy_parity]
pub fn upstream_path(method: &str, target: &str) -> Option<String> {
    let rest = target.strip_prefix("/api/fleet/")?;
    if rest.contains('#')
        || rest
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return None;
    }
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let http_method = match method {
        "GET" => kiln_fleet_core::rpc_registry::HttpMethod::Get,
        "POST" => kiln_fleet_core::rpc_registry::HttpMethod::Post,
        _ => return None,
    };
    let v1_path = format!("/v1/{path}");
    let spec = kiln_fleet_core::rpc_registry::lookup_rpc(http_method, &v1_path)?;
    let route = kiln_fleet_core::routes::FleetRpcId::from_spec_id(spec.id)?;
    match spec.web_proxy {
        kiln_fleet_core::rpc_registry::WebProxyPolicy::Denied => return None,
        kiln_fleet_core::rpc_registry::WebProxyPolicy::ExactPath => {}
        kiln_fleet_core::rpc_registry::WebProxyPolicy::Parameterized => {
            if !validate_rpc_path_params(route, &v1_path) {
                return None;
            }
        }
    }
    if matches!(
        route,
        kiln_fleet_core::routes::FleetRpcId::PlacementGuestMoveOverview
            | kiln_fleet_core::routes::FleetRpcId::PlacementGuestMovePlan
            | kiln_fleet_core::routes::FleetRpcId::PlacementGuestMoveSubmit
            | kiln_fleet_core::routes::FleetRpcId::PlacementGuestMoveStatus
    ) {
        return crate::guest_move::upstream_path(method, target);
    }
    let query_suffix = validate_rpc_query(route, query)?;
    Some(format!("{v1_path}{query_suffix}"))
}

/// Admit a loopback or HTTPS fleet coordinator upstream URL through
/// `kiln-http-shell` (`bounded-http-core`) enforcing strict scheme, no-userinfo,
/// no-control-byte, and no-redirect bounds before any socket is opened.
///
/// # Errors
/// Returns [`kiln_http_shell::outbound::OutboundHttpError`] when the upstream
/// origin or path violates bounded HTTP admission rules.
// r[impl kiln.eco.infra.http]
pub fn admit_upstream_target_url(
    origin: &str,
    path: &str,
) -> Result<String, kiln_http_shell::outbound::OutboundHttpError> {
    let normalized_origin = origin.trim_end_matches('/');
    let full = format!("{normalized_origin}{path}");
    let policy = kiln_http_shell::outbound::OutboundHttpPolicy {
        allowed_schemes: kiln_http_shell::outbound::AllowedSchemes::HttpAndHttps,
        redirect_policy: kiln_http_shell::outbound::RedirectPolicy::None,
        max_request_bytes: MAX_FLEET_REQUEST_BYTES,
        max_response_bytes: MAX_FLEET_RESPONSE_BYTES,
        ..kiln_http_shell::outbound::OutboundHttpPolicy::default()
    };
    kiln_http_shell::outbound::admit_outbound_url(&full, &policy)?;
    Ok(full)
}

fn validate_rpc_path_params(
    route: kiln_fleet_core::routes::FleetRpcId,
    concrete_path: &str,
) -> bool {
    route.validate_path_params(concrete_path)
}

fn validate_rpc_query(
    route: kiln_fleet_core::routes::FleetRpcId,
    query: Option<&str>,
) -> Option<String> {
    let Some(raw) = query else {
        return Some(String::new());
    };
    let validated = match route.query_kind() {
        kiln_fleet_core::routes::QueryKind::Watch => params::validated_watch_query(raw)?,
        kiln_fleet_core::routes::QueryKind::WorkList => params::validated_work_list_query(raw)?,
        kiln_fleet_core::routes::QueryKind::WindowCapture => {
            queryextra::validated_window_capture_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::WindowsConnection => {
            params::validated_windows_connection_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::WindowsList => {
            params::validated_windows_list_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::WindowsStream => {
            params::validated_windows_stream_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::ClaimsList => queryextra::validated_claims_query(raw)?,
        kiln_fleet_core::routes::QueryKind::ClaimsUnits => {
            queryextra::validated_claims_units_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::AttemptPane => queryextra::validated_pane_query(raw)?,
        kiln_fleet_core::routes::QueryKind::SwarmBoard => queryextra::validated_board_query(raw)?,
        kiln_fleet_core::routes::QueryKind::SwarmGraph => queryextra::validated_graph_query(raw)?,
        kiln_fleet_core::routes::QueryKind::CairnChanges => {
            queryextra::validated_cairn_changes_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::CairnDetail => {
            queryextra::validated_cairn_detail_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::RolloutStatus => {
            queryextra::validated_rollout_status_query(raw)?
        }
        kiln_fleet_core::routes::QueryKind::Version | kiln_fleet_core::routes::QueryKind::None => {
            return None;
        }
    };
    Some(format!("?{validated}"))
}
