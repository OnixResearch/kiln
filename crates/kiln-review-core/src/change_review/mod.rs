//! Interactive review semantics. Provider observations and identifiers are admitted by
//! shells; this module never performs I/O or grants provider authority.
//! `ReviewState` is persistence-only. `project` borrows caller-private drafts,
//! inbox and saved queries; public change views must filter markers with `reviewed`.
//! Commands validate before mutation. Submission prepares an exact candidate,
//! re-admits it with `validate_candidate` immediately before the provider effect,
//! then `RecordSubmit` admits read-back facts and retains `SubmitOutcome`.
//! r[impl kiln.review.workflow]
//! r[impl kiln.review.parity.ownership]

use crate::paths;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

mod apply;
mod command;
mod commands;
mod guards;
mod optional_ci;
mod ownership;
mod policy;
mod queries;
mod session_traces;
mod stack;
mod types;

#[cfg(test)]
mod advisory_tests;
#[cfg(test)]
mod hunks_tests;
#[cfg(test)]
mod tests;

pub use apply::*;
pub use command::*;
pub use guards::*;
pub use optional_ci::{MAX_OPTIONAL_CI_PATTERNS, MAX_OPTIONAL_CI_RULES, OptionalCi};
pub use ownership::*;
pub use policy::*;
pub use queries::*;
pub use session_traces::*;
pub use stack::*;
pub use types::*;

pub type ReviewResult<T> = Result<T, ReviewError>;
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReviewError {
    pub code: String,
    pub message: String,
}
impl core::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
fn fail<T>(code: &str, message: &str) -> ReviewResult<T> {
    Err(ReviewError {
        code: code.into(),
        message: message.into(),
    })
}

#[cfg(test)]
fn test_send(
    state: &mut ReviewState,
    facts: &mut Facts,
    actor: &str,
    mut command: Command,
) -> ReviewResult<()> {
    facts.now_ms += 1;
    facts.event_id = format!("event-{}", facts.now_ms);
    match &mut command {
        Command::Create { revision, .. } | Command::Upload { revision, .. } => {
            revision.created_ms = facts.now_ms;
        }
        Command::RecordMaintenance { outcome, .. } => outcome.created_ms = facts.now_ms,
        _ => {}
    }
    apply(state, actor, command, facts)
}
