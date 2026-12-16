//! Code review, retained Patchgate receipt browsing, artifact previews,
//! report normalization, and result roll-ups extracted from `kiln-web-service`.

#![forbid(unsafe_code)]

pub mod annotation_veto;
pub mod code_review;
pub mod files;
pub mod monorepo;
pub mod preview;
pub mod reports;
pub mod reviews;
pub mod rollups;
pub mod support;
pub mod webhook;
