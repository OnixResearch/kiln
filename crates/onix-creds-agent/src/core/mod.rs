//! Pure functional core for `onix-creds-agent`.
//!
//! Zero I/O, zero `std::os::unix`, zero network or filesystem side effects.

pub mod cache;
pub mod mapping;
pub mod protocol;
pub mod reloader;
