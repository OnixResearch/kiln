//! `onix-creds-agent`: Local systemd AF_UNIX credential socket daemon with
//! AEAD-encrypted offline caching for OnixOS services.
//!
//! Architecture (Functional Core / Imperative Shell):
//! - [`core`]: Pure functional core (zero I/O, zero `std::os::unix`):
//!   - [`core::protocol`]: systemd peer address & `/proc/<pid>/cgroup` parser + peer policy
//!   - [`core::mapping`]: declarative fail-closed `(unit, credential)` -> `(scope, artifact, file)` config
//!   - [`core::cache`]: AES-256-GCM encrypted offline cache with strict TTL & `allow_offline_cache`
//!   - [`core::reloader`]: pure rotation planner mapping rotation events to exact affected units
//! - [`client`]: Async HTTP client for Kiln's `POST /v1/secrets/fetch` with offline cache fallback
//! - [`socket`]: AF_UNIX credential socket server (`#[cfg(target_os = "linux")]` adapter)

pub mod client;
pub mod core;
pub mod socket;
