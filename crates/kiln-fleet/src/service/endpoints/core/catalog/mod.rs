//! Declarative RPC query parameter bounds, route lookup, and query validation.

pub(in crate::gateway) mod check;
pub(in crate::gateway) mod resolve;
pub(in crate::gateway) mod table;

pub use check::validate_rpc_query;
pub use resolve::{lookup_rpc_route, match_rpc_endpoint};
pub use table::{
    MAX_PANE_QUERY_LINES, MAX_QUERY_PARAM_TEXT_BYTES, QueryParamBound, QueryParamSpec,
    rpc_query_bounds,
};
