//! Exhaustive compile-time Fleet `/v1/*` route catalog (`#![no_std]` + `alloc`).
//!
//! Every Fleet RPC endpoint is a variant of [`FleetRpcId`]. Adding a new route
//! without classifying its [`crate::rpc_registry::FleetRpcSpec`],
//! [`IdParamKind`], and [`QueryKind`] is a compile-time error rather than a
//! runtime registry drift failure.

mod codes;
mod forms;
mod ops;
mod table;

#[cfg(test)]
mod cases;

pub use self::codes::FleetRpcId;
pub use self::forms::{
    IdParamKind, MAX_FINALIZER_OR_TOKEN_ID_BYTES, ParamValidator, QueryKind,
    is_finalizer_or_token_id,
};
pub use self::table::rows::FLEET_RPC_SPECS;
