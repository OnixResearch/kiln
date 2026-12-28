//! Optional renews/iroh swarm claim client for Kiln.
//!
//! The adapter is inert unless an operator supplies a configuration. It runs a
//! pinned `iroh-news` executable with a cleared environment, passes no
//! credentials, reads the newest window of the claim group, posts with Kiln's
//! own `From` address, and classifies every post as accepted, rejected, unknown or
//! unavailable. Claim formatting, redaction and overlap rules live in
//! `kiln_impl_core::swarm`.

#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

pub mod client;
pub mod config;
pub mod gossip_presence;
pub mod mirror;
mod reaping_exec;
pub mod watch_sync;

pub use client::{Article, GroupEntry, PostOutcome, PostReceipt, SwarmClient, SwarmFailure};
pub use config::SwarmConfig;
pub use gossip_presence::{
    BootstrapTicket, DEFAULT_PRESENCE_TOPIC_BYTES, DEFAULT_PRESENCE_TTL_MS,
    EphemeralPresenceConfig, EphemeralPresenceNode, GossipPresenceError,
    MAX_BOOTSTRAP_TICKET_BYTES, MAX_CACHE_HINT_BYTES, MAX_CACHE_HINTS, MAX_CAPABILITY_BYTES,
    MAX_PRESENCE_CAPABILITIES, MAX_PRESENCE_KEY_BYTES, MAX_PRESENCE_PEERS, MAX_PRESENCE_TTL_MS,
    MAX_PRESENCE_VALUE_BYTES, MAX_WORKER_ID_BYTES, MIN_PRESENCE_TTL_MS, PeerPresence,
    PresenceDirectory, PresenceRecord, RESERVED_AUTHORITY_NAMESPACES, WorkerLiveness,
    current_unix_ms, validate_presence_key, validate_presence_key_bytes, validate_ttl_ms,
};
pub use kiln_impl_core::swarm::AttemptSnapshot;
pub use mirror::{
    MirrorAction, MirrorContext, MirrorEntry, MirrorJournal, MirrorPost, MirrorTransport,
    reconcile, reconcile_unknown_claims,
};
pub use watch_sync::{
    MAX_CONSECUTIVE_WATCH_RESYNCS, MAX_WATCH_FRAME_BYTES, WatchDeltaFrame, WatchDeltaKind,
    WatchSnapshotSeed, WatchSyncAction, WatchSyncError, WatchSyncState,
};
