#![no_std]
#![forbid(unsafe_code)]
//! Product-neutral consume-once replay identity, transitions, retention, and receipts.
// r[impl onix.authority_state.package_separation]
// r[impl onix.authority_state.functional_core]
//!
//! The crate is a pure functional core. It performs no persistence, clock, lock,
//! network, synchronization, or deletion effect.

extern crate alloc;

mod evidence;
mod gc;
mod logic;
mod model;
mod storage;

pub use evidence::{
    ReceiptError, ReplayReceipt, ReplayStateClass, project_receipt, validate_receipt_labels,
};
pub use gc::{
    InventoryLimit, RetentionError, RetentionInput, RetentionPlan, RetentionPolicy,
    RetentionRecord, UnixTime, plan_retention,
};
pub use logic::{
    ConsumptionDecision, EffectObservation, ReplayRecord, ReplayState, SlotObservation,
    TransitionError, plan_cancel, plan_commit, plan_consumption, plan_recovery, plan_uncertain,
};
pub use model::{
    ActorDigest, AdmissionError, AttemptIdentity, AuthorityGeneration, DIGEST_BYTES,
    LedgerNamespaceDigest, NonceDigest, OperationProfileDigest, OutcomeDigest, RecordVersion,
    ReplayRecordIdentity, ReplayScope, ReplayScopeInput, ReplaySlotIdentity, RequestDigest,
    TenantDigest,
};
pub use storage::{
    CommitObservation, CompareAndSwapCommand, DurabilityObservation, GateStatus,
    PersistenceOutcome, QuarantineReason, ReadBackError, ReadBackObservation, ReconciliationFacts,
    ReconciliationOutcome, ReplayLedgerPort, RetryAdmission, classify_commit_observation,
    classify_quarantine_reason, classify_read_back, classify_retry_admission, quarantine_gate,
};
