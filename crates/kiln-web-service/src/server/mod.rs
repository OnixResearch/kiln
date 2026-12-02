//! Bounded HTTPS shell. Authorization precedes every application call.

pub(crate) mod boot;
pub(crate) mod bus;
#[cfg(test)]
mod checks;
pub(crate) mod dispatch;
pub(crate) mod inv;
pub(crate) mod wire;

pub use boot::flags::{Options, check, check_with_options};
pub use boot::ingress::proxy_auth;
pub use boot::runtime::{run, run_with_options};
pub use wire::asyncnet::{AsyncWeb, serve_async_http, serve_async_http_with_config};
pub use wire::asyncsse::ASYNC_SSE_STREAM_CHANNEL_CAPACITY;
pub use wire::state::ServiceContext;

pub(crate) type Context<'a> = boot::runtime::Context<'a>;
pub(crate) type CachedFleetData = bus::model::CachedFleetData;
pub(crate) type Request = wire::framing::Request;

pub(crate) fn error_response(status: u16, code: &str) -> crate::engine::ApiResponse {
    wire::framing::error_response(status, code)
}
