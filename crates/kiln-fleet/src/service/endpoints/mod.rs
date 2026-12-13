//! Fleet API v1: routing and handlers.
//!
//! Every request is first bound to an authenticated machine (see
//! [`crate::identity`]); handlers then act as that machine. Bodies are
//! bounded JSON with unknown fields refused. Store refusals map to statuses
//! through [`crate::store::classify`]. Returned text written by agents is
//! data, never instructions.

pub(in crate::gateway) mod coord;
pub(crate) mod core;
pub(crate) mod leases;
pub(in crate::gateway) mod nodes;
pub(in crate::gateway) mod plans;
pub(in crate::gateway) mod tty;

pub use core::catalog::{
    MAX_PANE_QUERY_LINES, MAX_QUERY_PARAM_TEXT_BYTES, QueryParamBound, QueryParamSpec,
    lookup_rpc_route, match_rpc_endpoint, rpc_query_bounds, validate_rpc_query,
};
pub use core::diag::store_error;
pub use core::{
    API_VERSION, AuthorizedPaneStream, HANDOFF_COMMIT_HEX, MAX_LISTED_ATTEMPTS,
    MAX_LISTED_DECISIONS, MAX_LISTED_WORK, MAX_WATCH_WAIT_MS, MS_PER_MINUTE,
    ROLLOUT_TRANSITION_RING_CAPACITY, RolloutLoopSnapshot, RolloutTransitionEvent,
    RolloutTransitionKind, Service,
};
