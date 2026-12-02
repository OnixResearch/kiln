//! Build-input qualification of the projected-build corpus (#77).
//!
//! The corpus is committed at a fixed time to a temporary repository whose
//! working checkout keeps every file, so revisions, manifests and plans are
//! deterministic. Each case's projection is resolved and planned under its
//! build profile, and planned views are materialized through
//! `kiln_web_service::worker::materialize` into an attempt overlay. Given a
//! Cargo executable, each planned command runs at the overlay's build root
//! with a cleared environment and private home, Cargo home and target
//! directories, once the declared toolchain is confirmed. The shared edit is
//! then written through one case's overlay, mapped back to its origins and
//! decided by `monorepo::affected` over the full candidate. Nothing here
//! grants source, workspace, execution or publication authority.
// r[impl kiln.source.projection.build_inputs.scenario.qualified]

mod corpus;
mod edit;
mod fsops;
mod qualify;
mod runner;
mod types;

#[cfg(feature = "build-input-fixtures")]
pub use fsops::on_path;
#[cfg(feature = "build-input-fixtures")]
pub use types::{CHECKOUT_DIRECTORY, LOG_DIRECTORY, ToolchainInput};
pub use types::{Execution, Result};

/// Qualify the corpus under `scratch`. With `toolchain`, planned Cargo commands
/// run; without it, executions are recorded as not requested. A malformed
/// corpus is refused before anything is written.
pub fn run(
    bytes: &[u8],
    scratch: &std::path::Path,
    toolchain: Option<types::ToolchainInput<'_>>,
) -> Result<types::Receipt> {
    let Ok(len) = u64::try_from(bytes.len()) else {
        return Err("the corpus exceeds its byte bound".into());
    };
    if len > types::MAX_CORPUS_BYTES {
        return Err("the corpus exceeds its byte bound".into());
    }
    let parsed: types::Corpus = serde_json::from_slice(bytes)?;
    corpus::admit(&parsed)?;
    let result = qualify::execute_all(&parsed, bytes, scratch, toolchain);
    // Sealed inputs are read-only; make them removable either way.
    fsops::release(scratch);
    result
}
