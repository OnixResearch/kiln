//! Thin imperative HTTP and secret-file shells for Zulip REST API v1 and
//! Kiln Fleet `/v1/*`.
//!
//! All protocol encoding, decoding, retry classification, and payload bounds
//! live in [`crate::protocol`]. This module owns only filesystem secret reads,
//! `ureq` sockets, bounded response draining, and retry sleeps.

mod adapter;
mod io;
mod rest;
mod sidecar;
mod stub;
mod traits;

pub use io::{MAX_SECRET_FILE_BYTES, load_secret_file};
pub use rest::ZulipHttpClient;
pub use sidecar::KilnFleetHttpClient;
pub use stub::InMemoryMessagingPort;
pub use traits::{
    KilnFleetTransport, WatchPollOutcome, ZulipEventTransport, ZulipMessageTransport,
    ZulipTransport,
};
