//! Pure `#![no_std]` + `alloc` Merge Train domain state machine.
//!
//! Owns provider-neutral `dev`-only merge train semantics: admission policy,
//! deterministic FIFO queueing, authenticated operator controls, target-drift
//! invalidation, deterministic mechanical-vs-logic conflict triage, speculative
//! batching, and binary-split culprit bisection (including interacting-pair
//! detection).
//!
//! Imperative shells own forge API calls, `jj` workspace operations, regenerator
//! command execution, clocks, and durable storage. Core never performs I/O,
//! never reads wall clocks, and never stores or executes shell commands.

mod batch_id;
mod batching;
mod bisect;
pub mod cairn_gate;
mod commands;
mod commutativity;
mod conflict;
mod ed25519_verify;
mod error;
mod events;
pub mod mneme_guards;
pub mod playbook;
mod policy;
mod state;
mod types;
mod validation;
pub mod vein_gate;

#[cfg(test)]
mod tests;

pub use batch_id::{BatchId, compute_batch_id};
pub use cairn_gate::{
    CairnChangeAdmissionVerdict, CairnMergeTrainGateConfig, evaluate_cairn_change_admission,
};
pub use commutativity::{
    BatchCommutativityVerdict, CommutativityProof, MAX_COMMUTATIVITY_PROOFS,
    TransformDerivationRef, evaluate_batch_commutativity,
};
pub use conflict::{
    AllowlistRule, ConflictLocation, ConflictTriage, MechanicalAllowlist, PathMatchRule,
    classify_conflicts,
};
pub use error::MergeTrainError;
pub use events::{MergeTrainEvent, MergeTrainEventKind, MergeTrainMetrics};
pub use mneme_guards::{
    CompiledGuardRule, CompiledMnemeGuardPack, DEFAULT_GUARD_SEVERITY, ExecutableGuardRule,
    GuardRuleKind, IncidentOrigin, MNEME_COMPILED_GUARDS_SCHEMA_V1, MNEME_COMPILED_PACK_DOMAIN_V1,
    MNEME_GUARD_RULE_DOMAIN_V1, ManualIncidentSpec, MnemeGuardViolation,
    build_manual_incident_entry, compile_mneme_guards, compile_mneme_guards_with_options,
    compute_guard_rule_blake3, evaluate_compiled_guards, incident_from_chaoscontrol_report,
    matches_scope_glob, synthesize_legacy_guard_rule,
};
pub use playbook::{
    MAX_ROLLING_PLAYBOOK_ENTRIES, MNEME_PLAYBOOK_ENTRY_DOMAIN_V1, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1,
    MnemePlaybookFailureEntry, PlaybookSeverity, build_mneme_playbook_entries,
    build_mneme_playbook_entry, merge_playbook_entries,
};
pub use policy::{BatchGroupingMode, MergeTrainPolicy, MergeTrainPolicySummary};
pub use state::{
    MergeTrainState, MergeTrainStatus, NextBatchPreview, QueuedEntryView, SkippedPrPreview,
};
pub use types::{
    BatchCiResult, BisectPhase, BisectState, CommandOutcome, EjectionReason, MergeTrainBatch,
    MergeTrainCommand, MergeTrainEffect, MergeTrainEntry,
};
pub use vein_gate::{
    CompilerLabAuditBinding, DEFAULT_OCTET_SEAMS_DIFF_BASE, DriftConfidence, DriftRelation,
    KAMACITE_RECEIPT_SIGNATURE_DOMAIN_V1, KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1,
    KamaciteVeinProofCertReceiptV1, OctetSeamDriftReport, PROOF_CERT_TRIGGER_FILENAMES,
    ProofCertGateConfig, ProofCertReceiptSignatureV1, ProofCertVerificationBindings,
    STRICT_LEAN_AXIOMS, SemanticDriftObservation, VEIN_MERGE_TRAIN_GATE_DOMAIN_V1,
    VeinGateRejectionReason, VeinMergeTrainGate, VeinMergeTrainGateInput,
    VeinMergeTrainGateVerdict, canonical_receipt_signing_payload, evaluate_vein_merge_train_gate,
    evaluate_vein_merge_train_gate_with_bindings, parse_kamacite_receipt_json,
    parse_kamacite_receipt_with_bindings_json, parse_vein_drift_report_json,
};

/// Schema version for serialized [`MergeTrainState`].
pub const MERGE_TRAIN_STATE_VERSION: u16 = 1;
/// Hard ceiling on total active entries allowed in one merge train.
pub const MAX_TRAIN_ENTRIES: usize = 128;
/// Default maximum number of PRs combined into one speculative CI batch.
pub const MAX_BATCH_SIZE: usize = 5;
/// Absolute upper bound on [`MergeTrainPolicy::max_batch_size`].
pub const MAX_BATCH_SIZE_CEILING: usize = 32;
/// Default wait window before flushing a partial batch (30 minutes).
pub const DEFAULT_BATCH_WAIT_MS: u64 = 30 * 60 * 1_000;
/// Default bounded idle fast-flush threshold (15 seconds) used when the merge train
/// has no active batch or bisection and every selected queued PR has fresh green CI.
pub const DEFAULT_IDLE_FAST_FLUSH_MS: u64 = 15 * 1_000;
/// Absolute upper bound on [`MergeTrainPolicy::idle_fast_flush_ms`] (30 minutes).
pub const MAX_IDLE_FAST_FLUSH_MS: u64 = DEFAULT_BATCH_WAIT_MS;
/// Default freshness window for a PR's last green CI run (8 hours).
pub const DEFAULT_GREEN_WINDOW_MS: u64 = 8 * 60 * 60 * 1_000;
/// Maximum number of rules permitted in a [`MechanicalAllowlist`].
pub const MAX_ALLOWLIST_RULES: usize = 128;
/// Maximum number of conflict locations accepted by [`classify_conflicts`].
pub const MAX_CONFLICT_LOCATIONS: usize = 1_024;
/// Maximum UTF-8 byte length for human-authored reasons.
pub const MAX_REASON_BYTES: usize = 512;
/// Maximum UTF-8 byte length for identifiers (actors, branches, SHAs, repos, regenerators).
pub const MAX_IDENT_BYTES: usize = 256;
/// Maximum UTF-8 byte length for repository-relative paths in allowlists or conflicts.
pub const MAX_PATH_BYTES: usize = 1_024;
/// Default maximum mechanical conflict regeneration attempts per batch before kickback.
pub const DEFAULT_MAX_CONFLICT_ITERATIONS: u32 = 3;
/// Default target branch for the `dev`-only merge train.
pub const DEFAULT_TARGET_BRANCH: &str = "dev";
/// Protected primary branch names refused whenever `forbid_main_target` is enabled.
pub const FORBIDDEN_MAIN_BRANCHES: [&str; 2] = ["main", "master"];
/// Maximum number of repository-relative touched paths tracked per queued PR entry.
pub const MAX_TOUCHED_PATHS_PER_ENTRY: usize = 512;
/// Default maximum number of times a queued PR may be skipped by conflict-aware grouping.
pub const DEFAULT_MAX_FIFO_SKIPS: u32 = 3;
/// Absolute upper bound on [`MergeTrainPolicy::max_fifo_skips`].
pub const MAX_FIFO_SKIPS_CEILING: u32 = 32;
/// Schema version for provider-neutral [`MergeTrainEvent`] payloads.
pub const MERGE_TRAIN_EVENT_SCHEMA_VERSION: u16 = 1;
/// Maximum number of recent [`MergeTrainEvent`] entries retained in [`MergeTrainState`].
pub const MAX_RECENT_MERGE_TRAIN_EVENTS: usize = 64;
