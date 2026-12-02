//! Trusted verification, canonical review CI evidence, and untrusted run gates.

pub(crate) mod cr;
pub(crate) mod gate;
pub(crate) mod proof;
#[cfg(test)]
mod suite;

pub use self::cr::PreviewServerSpec;
