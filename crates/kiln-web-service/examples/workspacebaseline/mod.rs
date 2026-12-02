//! Local baseline of the shared projected-workspace corpus (#78).
//!
//! The corpus is written into a temporary bare Git repository with one commit
//! at a fixed time, so revisions, manifests and input identities are
//! deterministic. Each projection is admitted and resolved by Kiln's
//! source-projection core, planned with the eager local-directory profile and
//! materialized through `kiln_web_service::worker::materialize` for every
//! attempt under its dispatch pin, and each contract check records its
//! outcome. Nothing here grants source, workspace or execution authority.
// r[impl kiln.source.projection.materialization.scenario.baseline]

mod checks;
mod corpus;
mod fsops;
mod measure;
mod types;
mod verify;

pub use types::{MAX_CORPUS_BYTES, Outcome, Result};

/// Run the corpus through the local projected materializer under `scratch`.
/// A malformed corpus is refused before anything is written.
pub fn run(bytes: &[u8], scratch: &std::path::Path) -> Result<types::Receipt> {
    let Ok(len) = u64::try_from(bytes.len()) else {
        return Err("the corpus exceeds its byte bound".into());
    };
    if len > MAX_CORPUS_BYTES {
        return Err("the corpus exceeds its byte bound".into());
    }
    let parsed: types::Corpus = serde_json::from_slice(bytes)?;
    corpus::admit(&parsed)?;
    let result = measure::run_baseline(&parsed, bytes, scratch);
    // Sealed inputs are read-only; make them removable either way.
    fsops::release(scratch);
    result
}
