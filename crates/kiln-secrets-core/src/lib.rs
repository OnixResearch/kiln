#![no_std]
//! Pure functional core for Kiln's Raft-replicated envelope-encrypted Secret Authority.
//!
//! Zero filesystem I/O, zero networking, zero ambient clocks, and zero plaintext
//! retention inside replicated state (`SecretCatalog`), `Debug` formatting, or
//! serialized audit/metadata representations.

extern crate alloc;

pub mod catalog;
pub mod envelope;
pub mod model;

#[cfg(test)]
mod tests;

pub use catalog::{AuthorizedFetch, SecretCatalog};
pub use envelope::{
    AEAD_NONCE_BYTES, CLUSTER_KEK_BYTES, DEK_BYTES, ENVELOPE_ALGORITHM, EnvelopeEntropy,
    canonical_payload_aad, canonical_wrap_aad, open_secret, seal_secret, seal_secret_with_entropy,
};
pub use model::{
    ClusterKek, DEFAULT_LEASE_SECS, EnvelopeCiphertext, MAX_ACL_ENTRIES, MAX_ACTOR_BYTES,
    MAX_AUDIT_EVENTS, MAX_LEASE_SECS, MAX_PLAINTEXT_BYTES, MAX_REASON_BYTES, MAX_SECRETS,
    MAX_SLUG_BYTES, MachineRevocation, RotationNotification, SecretAcl, SecretAuditAction,
    SecretAuditEvent, SecretAuditOutcome, SecretError, SecretId, SecretMetadata, SecretPlaintext,
    SecretRecord, SecretScope,
};
