//! Fleet claim scopes and containment overlap.
//!
//! A scope is `<owner>/<repo> <path>` or `<machine> <path>`, the forms the
//! swarm skill defines. `.` names a whole repository and `system` a whole
//! machine. Repository names compare ASCII-case-insensitively and are stored
//! lowercase.

mod codec;
mod model;
#[cfg(test)]
mod spec;

pub use codec::{contains_scope, overlaps, parse_scope, parse_scope_text, scope_subject};
pub use model::{
    ClaimVerb, FleetScope, FleetTarget, ScopePath, WHOLE_MACHINE_PATH, WHOLE_REPOSITORY_PATH,
};
