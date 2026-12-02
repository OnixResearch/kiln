//! Dynamic Project Management (`kiln.fleet-projects-overlay.v1`).
//!
//! Pure functional core for canonical `owner/repo` validation, slug and
//! checkout hygiene, baseline + overlay merging, and effective `Enrollment`
//! synthesis, paired with a thin atomic temp-file + rename JSON overlay shell
//! stored beside `implementer.database` (`projects-overlay.json`).

mod combine;
mod disk;
mod model;
mod registry;
#[cfg(test)]
mod tests;

pub use self::combine::*;
pub use self::model::*;
pub use self::registry::*;
