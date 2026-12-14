//! Shared forge adapter conformance fixtures, runtime test suites, and
//! test-generation macros consolidated across `kiln-adapter-gitea` and
//! `kiln-adapter-github`.
//!
//! All items are portable (zero Unix-only imports) and free of lint
//! suppressions so downstream `#[cfg(test)]` suites can call them directly.

pub mod events;
pub mod export;
pub mod fixtures;
pub mod job;
pub mod secret;
