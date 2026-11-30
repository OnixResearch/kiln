#![no_std]
#![forbid(unsafe_code)]
//! Product-neutral source-bound revocation snapshots, currentness, retention, and receipts.
//!
//! The crate is a pure functional core. It performs no persistence, clock, lock,
//! network, synchronization, cryptography, or deletion effect.

extern crate alloc;

mod digest;
mod evidence;
mod evolution;
mod gc;
mod model;
mod policy;
mod storage;

pub use evidence::{ReceiptError, RevocationReceipt, project_receipt, validate_receipt_labels};
pub use evolution::{UpdateDecision, plan_update};
pub use gc::{
    InventoryLimit, RetentionError, RetentionInput, RetentionPlan, RetentionPolicy,
    RetentionSnapshot, plan_retention,
};
pub use model::{
    AdmissionError, AuthenticityObservation, CompletenessObservation, DIGEST_BYTES, EntryLimit,
    RevocationEntryDigest, RevocationSnapshot, SnapshotIdentity, SnapshotInput, SnapshotVersion,
    SourceDigest, SourceGeneration, UnixTime,
};
pub use policy::{
    CurrentnessDecision, CurrentnessRequirement, LookupDecision, evaluate_currentness, lookup,
};
pub use storage::{
    CommitObservation, CompareAndSwapCommand, DurabilityObservation, GateStatus, QuarantineReason,
    RevocationViewPort, SnapshotObservation, StoredSnapshot, quarantine_gate,
};
