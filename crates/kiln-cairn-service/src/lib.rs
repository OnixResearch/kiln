//! Cairn lifecycle authoring, workspace views, implementation campaigns,
//! lattice authoring, work/inbox COBs, and inventory projections extracted from
//! `kiln-web-service`.

#![forbid(unsafe_code)]

pub mod cairn_authoring;
pub mod cairn_workspace;
pub mod implementation_campaign;
pub mod inventory;
pub use inventory::campaign_projection;
pub mod inventory_collection;
pub mod lattice_authoring;
pub mod source_auth;
pub mod source_materialize;
pub mod work;
