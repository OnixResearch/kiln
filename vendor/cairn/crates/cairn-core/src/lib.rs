//! Pure, deterministic core types for cairn.
//!
//! Filesystem access, environment reads, process control, and presentation live
//! in shell crates. Octet checks modules under `verified/` with its
//! `verified_purity` lint.
//! r[impl cairn.supersede.boundary.pure_core]
//! r[impl cairn.supersede.migrate_openspec.boundary]
//! r[impl cairn.supersede.tracey_coverage.boundary]
//! r[impl cairn.supersede.traceability_ownership.authoritative_checker]
//! r[impl cairn.supersede.traceability_ownership.configured_profiles]
//! r[impl cairn.supersede.gate_policy.references]
//! r[impl cairn.supersede.gate_policy.task_links]
//! r[impl cairn.supersede.gate_policy.exemptions]
//! r[impl cairn.supersede.doctor]
//! r[impl cairn.supersede.doctor.boundary]

pub mod verified;
pub use verified::active_loop;
pub use verified::agents_cli;
pub use verified::agents_cli::*;
pub use verified::agents_cli_pointer;
pub use verified::agents_cli_pointer::*;
pub use verified::lsp_core;
pub use verified::recipe_verification;
pub use verified::recipe_verification::*;
pub use verified::source_review;
pub use verified::workflow_obligations;
pub use verified::workflow_obligations::*;
pub use verified::workspace_index;

mod api;
pub use api::*;
