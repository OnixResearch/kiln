//! Authenticated GitHub issue label and `/runbook <id>` comment routing to
//! reviewed `#97` runbook dispatch and `#98` fan-out (`OnixResearch/kiln#99`).

mod admit;
mod drain;
mod execute;
mod policy;
mod types;

pub use admit::*;
pub use drain::*;
pub use policy::*;
pub use types::*;

#[cfg(test)]
mod tests;
