//! Durable reserve-before-send, destination-fenced dispatch, and read-back
//! reconciliation shell for impure workflow effects.
//!
//! This shell accepts ONLY a sealed [`AuthorizedEffect`] witness minted by
//! `kiln_ci_core::nix_ci::authorize_effect` — never a boolean `trusted` flag.
//! Every mutation is durably reserved in SQLite (`TransactionBehavior::Immediate`)
//! before touching the target transport; recovered reservations enter
//! `ReconcileOnly` and converge via authoritative target read-back rather than
//! issuing blind duplicate retries. When destination fencing or read-back is
//! unavailable, ambiguous operations quarantine and block both unattended retry
//! and conflicting successors on the same target.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use kiln_ci_core::nix_ci::AuthorizedEffect;
use kiln_types::ContentId;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

const BUSY_TIMEOUT_MS: u64 = 10_000;

const WORKFLOW_EFFECTS_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS workflow_effect_reservations (
    operation_id TEXT PRIMARY KEY,
    target_id TEXT NOT NULL,
    effect_name TEXT NOT NULL,
    fence INTEGER NOT NULL,
    status_tag TEXT NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_workflow_effects_target_status
    ON workflow_effect_reservations (target_id, status_tag);";

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Capabilities declared by a destination effect target or sole authorized gateway.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TargetFencingCapabilities {
    /// Destination/gateway enforces monotonic fence tokens and operation idempotency.
    pub supports_destination_fencing: bool,
    /// Destination/gateway supports authoritative read-back by `operation_id`.
    pub supports_read_back: bool,
}

/// Dispatch mode distinguishing first reserved mutation from crash-recovery read-back.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowEffectDispatchMode {
    FirstDispatch,
    ReconcileOnly,
}

/// Wire-safe, secret-free envelope passed to the destination effect target/gateway.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectDispatchEnvelope {
    pub operation_id: ContentId,
    pub target_id: String,
    pub repository: String,
    pub canonical_ref: String,
    pub effect_name: String,
    pub candidate_id: ContentId,
    pub drv_hash: String,
    pub fence: u64,
    pub workload_subject: String,
    pub workload_audience: String,
}

impl EffectDispatchEnvelope {
    fn from_witness(witness: &AuthorizedEffect) -> Self {
        Self {
            operation_id: witness.operation_id().clone(),
            target_id: witness.target_id().to_string(),
            repository: witness.repository().to_string(),
            canonical_ref: witness.canonical_ref().to_string(),
            effect_name: witness.effect_name().to_string(),
            candidate_id: witness.candidate_id().clone(),
            drv_hash: witness.drv_hash().to_string(),
            fence: witness.highest_fence(),
            workload_subject: witness.workload_identity().subject.clone(),
            workload_audience: witness.workload_identity().audience.clone(),
        }
    }
}

/// Authoritative read-back status returned by the destination target/gateway.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TargetReadBack {
    /// Target confirms `operation_id` was never applied.
    NotApplied,
    /// Target confirms `operation_id` applied under `fence` with `receipt`.
    Applied { receipt: String, fence: u64 },
    /// Target confirms `operation_id` definitively failed without mutating state.
    Failed { reason: String, fence: u64 },
    /// Target reports `operation_id` is still executing under `fence`.
    InProgress { fence: u64 },
}

/// Target transport / fencing refusal errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TargetDispatchError {
    StaleFence {
        target_fence: u64,
        provided_fence: u64,
    },
    OperationConflict {
        operation_id: ContentId,
        reason: String,
    },
    TransportAmbiguous(String),
    Rejected(String),
}

/// Imperative port implemented by a fenced effect target or gateway.
pub trait WorkflowEffectTargetPort {
    /// Report whether this target/gateway enforces destination fencing and read-back.
    fn capabilities(&self) -> TargetFencingCapabilities;

    /// Apply the impure effect on the target. Called ONLY on `FirstDispatch`
    /// after the SQLite reservation has durably committed.
    ///
    /// # Errors
    /// Returns [`TargetDispatchError`] on stale fence, rejection, or ambiguous transport failure.
    fn apply_effect(
        &mut self,
        envelope: &EffectDispatchEnvelope,
    ) -> Result<String, TargetDispatchError>;

    /// Query authoritative target state for `operation_id` during recovery.
    ///
    /// # Errors
    /// Returns [`TargetDispatchError`] if read-back transport fails.
    fn read_back(
        &self,
        target_id: &str,
        operation_id: &ContentId,
    ) -> Result<TargetReadBack, TargetDispatchError>;
}

/// Persisted lifecycle state of one reserved workflow effect operation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WorkflowEffectStatus {
    Reserved,
    Applied { receipt: String },
    Failed { reason: String },
    QuarantinedAmbiguous { reason: String },
}

impl WorkflowEffectStatus {
    const fn tag(&self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Applied { .. } => "applied",
            Self::Failed { .. } => "failed",
            Self::QuarantinedAmbiguous { .. } => "quarantined_ambiguous",
        }
    }
}

/// Durable reservation record persisted before dispatching an impure effect.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowEffectReservation {
    pub operation_id: ContentId,
    pub target_id: String,
    pub effect_name: String,
    pub candidate_id: ContentId,
    pub drv_hash: String,
    pub fence: u64,
    pub reserved_at_ms: u64,
    pub updated_at_ms: u64,
    pub status: WorkflowEffectStatus,
}

/// Converged or non-mutating outcome returned by [`WorkflowEffectRunner::execute`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkflowEffectOutcome {
    /// Applied on `FirstDispatch` and durably acknowledged.
    Applied {
        operation_id: ContentId,
        receipt: String,
    },
    /// Already applied in a prior run; zero target calls issued.
    AlreadyApplied {
        operation_id: ContentId,
        receipt: String,
    },
    /// Already recorded definitively failed; zero target calls issued.
    AlreadyFailed {
        operation_id: ContentId,
        reason: String,
    },
    /// Recovered reservation reconciled via target read-back as applied without duplicate dispatch.
    ReconciledApplied {
        operation_id: ContentId,
        receipt: String,
    },
    /// Recovered reservation reconciled via target read-back as failed.
    ReconciledFailed {
        operation_id: ContentId,
        reason: String,
    },
    /// Recovered reservation confirmed by target read-back to have never been applied.
    ReconciledNotApplied { operation_id: ContentId },
    /// Recovered reservation confirmed still in progress on the target; zero duplicate dispatch.
    StillInProgress { operation_id: ContentId },
}

/// Typed failure returned by [`WorkflowEffectRunner::execute`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkflowEffectError {
    FencingUnavailable {
        target_id: String,
    },
    BlockedByAmbiguousOperation {
        target_id: String,
        blocking_operation_id: ContentId,
    },
    UnattendedRetryBlocked {
        operation_id: ContentId,
        reason: String,
    },
    ReadBackUnavailableQuarantined {
        operation_id: ContentId,
        reason: String,
    },
    AmbiguousOutcomePendingReconcile {
        operation_id: ContentId,
        reason: String,
    },
    DestinationStaleFence {
        operation_id: ContentId,
        target_fence: u64,
        provided_fence: u64,
    },
    TargetRejected {
        operation_id: ContentId,
        reason: String,
    },
    ReservationConflict {
        operation_id: ContentId,
        reason: String,
    },
    Storage(String),
}

enum ReserveDecision {
    Already(WorkflowEffectOutcome),
    Dispatch(WorkflowEffectReservation, WorkflowEffectDispatchMode),
}

/// Durable imperative runner for authorized impure workflow effects.
pub struct WorkflowEffectRunner {
    connection: Connection,
}

impl std::fmt::Debug for WorkflowEffectRunner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkflowEffectRunner")
            .finish_non_exhaustive()
    }
}

impl WorkflowEffectRunner {
    /// Open or create the durable workflow-effect reservation ledger at `path`.
    ///
    /// # Errors
    /// Returns [`WorkflowEffectError::Storage`] if SQLite cannot open or initialize.
    pub fn open(path: &Path) -> Result<Self, WorkflowEffectError> {
        let connection =
            Connection::open(path).map_err(|err| WorkflowEffectError::Storage(text(err)))?;
        connection
            .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
        connection
            .execute_batch(WORKFLOW_EFFECTS_SCHEMA)
            .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
        Ok(Self { connection })
    }

    /// Read a persisted reservation record by `operation_id`, if present.
    ///
    /// # Errors
    /// Returns [`WorkflowEffectError::Storage`] on SQLite or decoding error.
    pub fn read_reservation(
        &self,
        operation_id: &ContentId,
    ) -> Result<Option<WorkflowEffectReservation>, WorkflowEffectError> {
        load_reservation(&self.connection, operation_id)
    }

    /// Execute or reconcile one authorized impure workflow effect.
    ///
    /// Compile-time invariant: accepts ONLY `&AuthorizedEffect` (sealed witness).
    ///
    /// # Errors
    /// Fails closed on unavailable destination fencing, quarantined/blocking
    /// ambiguous operations, destination stale-fence rejections, or storage failures.
    pub fn execute(
        &mut self,
        witness: &AuthorizedEffect,
        target: &mut dyn WorkflowEffectTargetPort,
        now_ms: u64,
    ) -> Result<WorkflowEffectOutcome, WorkflowEffectError> {
        let caps = target.capabilities();
        let envelope = EffectDispatchEnvelope::from_witness(witness);
        let (reservation, mode) = match self.reserve_or_inspect(witness, caps, now_ms)? {
            ReserveDecision::Already(outcome) => return Ok(outcome),
            ReserveDecision::Dispatch(reservation, mode) => (reservation, mode),
        };

        match mode {
            WorkflowEffectDispatchMode::FirstDispatch => {
                self.dispatch_first(reservation, &envelope, caps, target, now_ms)
            }
            WorkflowEffectDispatchMode::ReconcileOnly => {
                self.reconcile_reserved(reservation, caps, target, now_ms)
            }
        }
    }

    fn reserve_or_inspect(
        &mut self,
        witness: &AuthorizedEffect,
        caps: TargetFencingCapabilities,
        now_ms: u64,
    ) -> Result<ReserveDecision, WorkflowEffectError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| WorkflowEffectError::Storage(text(err)))?;

        // Check for any other quarantined/unresolved operation blocking this target.
        let blocking_op: Option<String> = transaction
            .query_row(
                "SELECT operation_id FROM workflow_effect_reservations
                 WHERE target_id = ?1
                   AND operation_id != ?2
                   AND status_tag IN ('quarantined_ambiguous', 'reserved')
                 LIMIT 1",
                params![witness.target_id(), witness.operation_id().as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| WorkflowEffectError::Storage(text(err)))?;

        if let Some(blocking_hex) = blocking_op {
            let blocking_operation_id = ContentId::from_blake3_hex(blocking_hex)
                .map_err(|err| WorkflowEffectError::Storage(format!("{}: {}", err.code, err.message)))?;
            return Err(WorkflowEffectError::BlockedByAmbiguousOperation {
                target_id: witness.target_id().to_string(),
                blocking_operation_id,
            });
        }

        if let Some(existing) = load_reservation(&transaction, witness.operation_id())? {
            if existing.target_id != witness.target_id()
                || existing.effect_name != witness.effect_name()
                || existing.candidate_id != *witness.candidate_id()
                || existing.drv_hash != witness.drv_hash()
                || existing.fence != witness.highest_fence()
            {
                return Err(WorkflowEffectError::ReservationConflict {
                    operation_id: witness.operation_id().clone(),
                    reason: "retained reservation differs from witness target, effect, candidate, or fence"
                        .to_string(),
                });
            }
            transaction
                .commit()
                .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
            return match existing.status {
                WorkflowEffectStatus::Applied { receipt } => {
                    Ok(ReserveDecision::Already(WorkflowEffectOutcome::AlreadyApplied {
                        operation_id: existing.operation_id,
                        receipt,
                    }))
                }
                WorkflowEffectStatus::Failed { reason } => {
                    Ok(ReserveDecision::Already(WorkflowEffectOutcome::AlreadyFailed {
                        operation_id: existing.operation_id,
                        reason,
                    }))
                }
                WorkflowEffectStatus::QuarantinedAmbiguous { reason } => {
                    Err(WorkflowEffectError::UnattendedRetryBlocked {
                        operation_id: existing.operation_id,
                        reason,
                    })
                }
                WorkflowEffectStatus::Reserved => Ok(ReserveDecision::Dispatch(
                    existing,
                    WorkflowEffectDispatchMode::ReconcileOnly,
                )),
            };
        }

        if !caps.supports_destination_fencing {
            return Err(WorkflowEffectError::FencingUnavailable {
                target_id: witness.target_id().to_string(),
            });
        }

        let reservation = WorkflowEffectReservation {
            operation_id: witness.operation_id().clone(),
            target_id: witness.target_id().to_string(),
            effect_name: witness.effect_name().to_string(),
            candidate_id: witness.candidate_id().clone(),
            drv_hash: witness.drv_hash().to_string(),
            fence: witness.highest_fence(),
            reserved_at_ms: now_ms,
            updated_at_ms: now_ms,
            status: WorkflowEffectStatus::Reserved,
        };
        save_reservation(&transaction, &reservation)?;
        transaction
            .commit()
            .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
        Ok(ReserveDecision::Dispatch(
            reservation,
            WorkflowEffectDispatchMode::FirstDispatch,
        ))
    }

    fn dispatch_first(
        &mut self,
        mut reservation: WorkflowEffectReservation,
        envelope: &EffectDispatchEnvelope,
        caps: TargetFencingCapabilities,
        target: &mut dyn WorkflowEffectTargetPort,
        now_ms: u64,
    ) -> Result<WorkflowEffectOutcome, WorkflowEffectError> {
        match target.apply_effect(envelope) {
            Ok(receipt) => {
                reservation.status = WorkflowEffectStatus::Applied {
                    receipt: receipt.clone(),
                };
                reservation.updated_at_ms = now_ms;
                self.persist_update(&reservation)?;
                Ok(WorkflowEffectOutcome::Applied {
                    operation_id: reservation.operation_id,
                    receipt,
                })
            }
            Err(TargetDispatchError::StaleFence {
                target_fence,
                provided_fence,
            }) => {
                reservation.status = WorkflowEffectStatus::Failed {
                    reason: format!(
                        "destination rejected stale fence {provided_fence} (target at {target_fence})"
                    ),
                };
                reservation.updated_at_ms = now_ms;
                self.persist_update(&reservation)?;
                Err(WorkflowEffectError::DestinationStaleFence {
                    operation_id: reservation.operation_id,
                    target_fence,
                    provided_fence,
                })
            }
            Err(TargetDispatchError::Rejected(reason)) => {
                reservation.status = WorkflowEffectStatus::Failed {
                    reason: reason.clone(),
                };
                reservation.updated_at_ms = now_ms;
                self.persist_update(&reservation)?;
                Err(WorkflowEffectError::TargetRejected {
                    operation_id: reservation.operation_id,
                    reason,
                })
            }
            Err(TargetDispatchError::OperationConflict { reason, .. }) => {
                reservation.status = WorkflowEffectStatus::QuarantinedAmbiguous {
                    reason: reason.clone(),
                };
                reservation.updated_at_ms = now_ms;
                self.persist_update(&reservation)?;
                Err(WorkflowEffectError::ReservationConflict {
                    operation_id: reservation.operation_id,
                    reason,
                })
            }
            Err(TargetDispatchError::TransportAmbiguous(reason)) => {
                if !caps.supports_read_back {
                    let quarantine_reason = format!(
                        "ambiguous transport failure without target read-back support: {reason}"
                    );
                    reservation.status = WorkflowEffectStatus::QuarantinedAmbiguous {
                        reason: quarantine_reason.clone(),
                    };
                    reservation.updated_at_ms = now_ms;
                    self.persist_update(&reservation)?;
                    return Err(WorkflowEffectError::ReadBackUnavailableQuarantined {
                        operation_id: reservation.operation_id,
                        reason: quarantine_reason,
                    });
                }
                // Intentionally keep status = Reserved so recovery runs ReconcileOnly.
                Err(WorkflowEffectError::AmbiguousOutcomePendingReconcile {
                    operation_id: reservation.operation_id,
                    reason,
                })
            }
        }
    }

    fn reconcile_reserved(
        &mut self,
        mut reservation: WorkflowEffectReservation,
        caps: TargetFencingCapabilities,
        target: &dyn WorkflowEffectTargetPort,
        now_ms: u64,
    ) -> Result<WorkflowEffectOutcome, WorkflowEffectError> {
        if !caps.supports_read_back {
            let reason =
                "cannot reconcile ambiguous reserved effect because target read-back is unavailable"
                    .to_string();
            reservation.status = WorkflowEffectStatus::QuarantinedAmbiguous {
                reason: reason.clone(),
            };
            reservation.updated_at_ms = now_ms;
            self.persist_update(&reservation)?;
            return Err(WorkflowEffectError::ReadBackUnavailableQuarantined {
                operation_id: reservation.operation_id,
                reason,
            });
        }

        match target.read_back(&reservation.target_id, &reservation.operation_id) {
            Ok(TargetReadBack::Applied { receipt, fence }) => {
                if fence != reservation.fence {
                    let reason = format!(
                        "target read-back fence {fence} differs from reserved fence {}",
                        reservation.fence
                    );
                    reservation.status = WorkflowEffectStatus::QuarantinedAmbiguous {
                        reason: reason.clone(),
                    };
                    reservation.updated_at_ms = now_ms;
                    self.persist_update(&reservation)?;
                    return Err(WorkflowEffectError::ReservationConflict {
                        operation_id: reservation.operation_id,
                        reason,
                    });
                }
                reservation.status = WorkflowEffectStatus::Applied {
                    receipt: receipt.clone(),
                };
                reservation.updated_at_ms = now_ms;
                self.persist_update(&reservation)?;
                Ok(WorkflowEffectOutcome::ReconciledApplied {
                    operation_id: reservation.operation_id,
                    receipt,
                })
            }
            Ok(TargetReadBack::Failed { reason, .. }) => {
                reservation.status = WorkflowEffectStatus::Failed {
                    reason: reason.clone(),
                };
                reservation.updated_at_ms = now_ms;
                self.persist_update(&reservation)?;
                Ok(WorkflowEffectOutcome::ReconciledFailed {
                    operation_id: reservation.operation_id,
                    reason,
                })
            }
            Ok(TargetReadBack::NotApplied) => {
                reservation.status = WorkflowEffectStatus::Failed {
                    reason: "reconciled via target read-back: operation was never applied"
                        .to_string(),
                };
                reservation.updated_at_ms = now_ms;
                self.persist_update(&reservation)?;
                Ok(WorkflowEffectOutcome::ReconciledNotApplied {
                    operation_id: reservation.operation_id,
                })
            }
            Ok(TargetReadBack::InProgress { .. }) => Ok(WorkflowEffectOutcome::StillInProgress {
                operation_id: reservation.operation_id,
            }),
            Err(error) => Err(WorkflowEffectError::AmbiguousOutcomePendingReconcile {
                operation_id: reservation.operation_id,
                reason: format!("read-back failed: {error:?}"),
            }),
        }
    }

    fn persist_update(
        &mut self,
        reservation: &WorkflowEffectReservation,
    ) -> Result<(), WorkflowEffectError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
        save_reservation(&transaction, reservation)?;
        transaction
            .commit()
            .map_err(|err| WorkflowEffectError::Storage(text(err)))
    }
}

fn load_reservation(
    connection: &Connection,
    operation_id: &ContentId,
) -> Result<Option<WorkflowEffectReservation>, WorkflowEffectError> {
    let raw: Option<String> = connection
        .query_row(
            "SELECT payload_json FROM workflow_effect_reservations WHERE operation_id = ?1",
            params![operation_id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
    raw.map(|json| {
        serde_json::from_str(&json).map_err(|err| WorkflowEffectError::Storage(text(err)))
    })
    .transpose()
}

fn save_reservation(
    transaction: &rusqlite::Transaction<'_>,
    reservation: &WorkflowEffectReservation,
) -> Result<(), WorkflowEffectError> {
    let encoded = serde_json::to_string(reservation)
        .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
    let fence = i64::try_from(reservation.fence)
        .map_err(|_| WorkflowEffectError::Storage("fence exceeds SQLite i64 range".to_string()))?;
    transaction
        .execute(
            "INSERT INTO workflow_effect_reservations
                (operation_id, target_id, effect_name, fence, status_tag, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(operation_id) DO UPDATE SET
                status_tag = excluded.status_tag,
                payload_json = excluded.payload_json",
            params![
                reservation.operation_id.as_str(),
                reservation.target_id,
                reservation.effect_name,
                fence,
                reservation.status.tag(),
                encoded,
            ],
        )
        .map_err(|err| WorkflowEffectError::Storage(text(err)))?;
    Ok(())
}

/// Deterministic mock nonproduction target enforcing destination monotonic
/// fencing, operation idempotency, read-back, and crash-after-send simulation.
#[derive(Debug)]
pub struct MockNonProdEffectTarget {
    capabilities: TargetFencingCapabilities,
    highest_fence_by_target: BTreeMap<String, u64>,
    applied_ops: BTreeMap<(String, String), (u64, String)>,
    apply_call_count: usize,
    read_back_call_count: std::sync::atomic::AtomicUsize,
    crash_after_next_apply: bool,
}

impl Default for MockNonProdEffectTarget {
    fn default() -> Self {
        Self::new(TargetFencingCapabilities {
            supports_destination_fencing: true,
            supports_read_back: true,
        })
    }
}

impl MockNonProdEffectTarget {
    /// Create a mock target with explicit fencing and read-back capabilities.
    #[must_use]
    pub fn new(capabilities: TargetFencingCapabilities) -> Self {
        Self {
            capabilities,
            highest_fence_by_target: BTreeMap::new(),
            applied_ops: BTreeMap::new(),
            apply_call_count: 0,
            read_back_call_count: std::sync::atomic::AtomicUsize::new(0),
            crash_after_next_apply: false,
        }
    }

    /// Pre-seed a higher destination fence on `target_id` to simulate a newer
    /// holder having already fenced out stale callers.
    pub fn advance_target_fence(&mut self, target_id: impl Into<String>, fence: u64) {
        self.highest_fence_by_target.insert(target_id.into(), fence);
    }

    /// Configure the next `apply_effect` call to apply the mutation on the target
    /// and then simulate a process/network crash before returning the acknowledgement.
    pub fn set_crash_after_next_apply(&mut self, crash: bool) {
        self.crash_after_next_apply = crash;
    }

    /// Total number of `apply_effect` invocations received by this mock target.
    #[must_use]
    pub const fn apply_call_count(&self) -> usize {
        self.apply_call_count
    }

    /// Total number of `read_back` invocations received by this mock target.
    #[must_use]
    pub fn read_back_call_count(&self) -> usize {
        self.read_back_call_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Total distinct operations applied on this mock target.
    #[must_use]
    pub fn applied_operation_count(&self) -> usize {
        self.applied_ops.len()
    }
}

impl WorkflowEffectTargetPort for MockNonProdEffectTarget {
    fn capabilities(&self) -> TargetFencingCapabilities {
        self.capabilities
    }

    fn apply_effect(
        &mut self,
        envelope: &EffectDispatchEnvelope,
    ) -> Result<String, TargetDispatchError> {
        self.apply_call_count = self.apply_call_count.saturating_add(1);
        let key = (
            envelope.target_id.clone(),
            envelope.operation_id.as_str().to_string(),
        );
        if let Some((existing_fence, existing_receipt)) = self.applied_ops.get(&key) {
            if *existing_fence != envelope.fence {
                return Err(TargetDispatchError::OperationConflict {
                    operation_id: envelope.operation_id.clone(),
                    reason: "operation id replayed with a different fence".to_string(),
                });
            }
            return Ok(existing_receipt.clone());
        }

        let current_fence = self
            .highest_fence_by_target
            .get(&envelope.target_id)
            .copied()
            .unwrap_or(0);
        if envelope.fence <= current_fence {
            return Err(TargetDispatchError::StaleFence {
                target_fence: current_fence,
                provided_fence: envelope.fence,
            });
        }

        let receipt = format!(
            "applied:{}:{}:f{}",
            envelope.target_id, envelope.effect_name, envelope.fence
        );
        self.highest_fence_by_target
            .insert(envelope.target_id.clone(), envelope.fence);
        self.applied_ops
            .insert(key, (envelope.fence, receipt.clone()));

        if self.crash_after_next_apply {
            self.crash_after_next_apply = false;
            return Err(TargetDispatchError::TransportAmbiguous(
                "simulated crash immediately after target mutation".to_string(),
            ));
        }

        Ok(receipt)
    }

    fn read_back(
        &self,
        target_id: &str,
        operation_id: &ContentId,
    ) -> Result<TargetReadBack, TargetDispatchError> {
        self.read_back_call_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let key = (target_id.to_string(), operation_id.as_str().to_string());
        match self.applied_ops.get(&key) {
            Some((fence, receipt)) => Ok(TargetReadBack::Applied {
                receipt: receipt.clone(),
                fence: *fence,
            }),
            None => Ok(TargetReadBack::NotApplied),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use kiln_fleet_core::claims::{
        DEFAULT_CLAIM_LEASE_MS, FleetAgent, FleetClaimRegistry, ResourceLeaseRequest,
        ResourceLockError, ResourceLockMode, ResourceLockRequest, acquire_resource_leases,
        lease_proofs_for,
    };
    use kiln_ci_core::nix_ci::{
        CandidateDependencyEvidence, DependencyOutcome, EffectApprovalEvidence,
        EffectAuthorizationRequest, EffectDenial, EffectLockMode, EffectSurfaceMetadata,
        RequiredResourceLease, ReviewedPolicyEvidence, ScopedWorkloadIdentity, SourceTrustFact,
        authorize_effect,
    };

    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn nz(value: u32) -> NonZeroU32 {
        NonZeroU32::new(value).unwrap_or_else(|| unreachable!())
    }

    fn content_id(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
    }

    fn agent(session: &str) -> FleetAgent {
        FleetAgent {
            tool: "kiln".to_string(),
            host: "aspen1".to_string(),
            session: session.to_string(),
        }
    }

    fn build_auth_request(
        candidate_ch: char,
        effect_name: &str,
        lease_proofs: Vec<kiln_ci_core::nix_ci::FencedResourceLeaseProof>,
        required_leases: Vec<RequiredResourceLease>,
        source_trust: SourceTrustFact,
    ) -> EffectAuthorizationRequest {
        let candidate_id = content_id(candidate_ch);
        EffectAuthorizationRequest {
            repository: "OnixResearch/kiln".to_string(),
            candidate_id: candidate_id.clone(),
            effect_name: effect_name.to_string(),
            attr_path: format!("effects.x86_64-linux.{effect_name}"),
            drv_hash: format!("drv-{effect_name}-{candidate_ch}"),
            target_id: "nonprod-staging".to_string(),
            now_ms: NOW,
            source_trust,
            policy: ReviewedPolicyEvidence {
                policy_digest: content_id('b'),
                reviewed: true,
                allowed_ref_patterns: vec!["main".to_string()],
                allowed_audiences: vec!["kiln://effects/nonprod".to_string()],
                approval_required: true,
            },
            approval: Some(EffectApprovalEvidence {
                approval_digest: content_id('e'),
                candidate_id: candidate_id.clone(),
                effect_name: effect_name.to_string(),
                approved_by: "brittonr".to_string(),
            }),
            required_dependencies: vec!["checks.x86_64-linux.all".to_string()],
            dependency_evidence: vec![CandidateDependencyEvidence {
                dependency_name: "checks.x86_64-linux.all".to_string(),
                candidate_id,
                outcome: DependencyOutcome::Green,
            }],
            workload_identity: ScopedWorkloadIdentity {
                subject: format!(
                    "kiln:repo:OnixResearch/kiln:ref:refs/heads/main:effect:{effect_name}"
                ),
                audience: "kiln://effects/nonprod".to_string(),
                repository: "OnixResearch/kiln".to_string(),
                canonical_ref: "refs/heads/main".to_string(),
                effect_name: effect_name.to_string(),
                issued_at_ms: NOW - 1_000,
                expires_at_ms: NOW + 60_000,
            },
            required_leases,
            lease_proofs,
            surface_metadata: EffectSurfaceMetadata::default(),
        }
    }

    #[test]
    // r[verify kiln.ci.effects.witness] r[verify kiln.ci.effects.fenced_reconcile]
    // r[verify kiln.ci.effects.fenced_reconcile.scenario]
    fn end_to_end_crash_after_send_reconciles_via_read_back_without_duplicate_deploy() {
        let Ok(tmp) = tempfile::tempdir() else {
            unreachable!("tempdir failed");
        };
        let db_path = tmp.path().join("effects.sqlite");

        // 1. Acquire atomic multi-resource lease (Exclusive deploy + Counting pool permit).
        let registry = FleetClaimRegistry::default();
        let Ok((registry, lease)) = acquire_resource_leases(
            &registry,
            ResourceLeaseRequest {
                resources: vec![
                    ResourceLockRequest {
                        resource: "deploy/nonprod-staging".to_string(),
                        mode: ResourceLockMode::Exclusive,
                    },
                    ResourceLockRequest {
                        resource: "pool/deploy-slots".to_string(),
                        mode: ResourceLockMode::Counting { limit: nz(2) },
                    },
                ],
                holder: agent("eff-1"),
                purpose: "staging rollout".to_string(),
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
            },
            NOW,
        ) else {
            unreachable!("expected resource lease");
        };
        let Ok(proofs) = lease_proofs_for(&registry, &lease.identity, NOW) else {
            unreachable!("expected proofs");
        };

        // 2. Mint sealed AuthorizedEffect witness.
        let req = build_auth_request(
            'a',
            "deploy-staging",
            proofs,
            vec![
                RequiredResourceLease {
                    resource: "deploy/nonprod-staging".to_string(),
                    mode: EffectLockMode::Exclusive,
                },
                RequiredResourceLease {
                    resource: "pool/deploy-slots".to_string(),
                    mode: EffectLockMode::Counting { limit: nz(2) },
                },
            ],
            SourceTrustFact::TrustedCanonicalRef {
                repository: "OnixResearch/kiln".to_string(),
                canonical_ref: "refs/heads/main".to_string(),
            },
        );
        let Ok(witness) = authorize_effect(&req) else {
            unreachable!("expected AuthorizedEffect");
        };

        // 3. Dispatch against mock nonprod target that crashes immediately AFTER applying!
        let mut target = MockNonProdEffectTarget::default();
        target.set_crash_after_next_apply(true);

        let Ok(mut runner) = WorkflowEffectRunner::open(&db_path) else {
            unreachable!("open runner failed");
        };
        let first_attempt = runner.execute(&witness, &mut target, NOW);
        assert!(matches!(
            first_attempt,
            Err(WorkflowEffectError::AmbiguousOutcomePendingReconcile { .. })
        ));
        assert_eq!(target.apply_call_count(), 1);
        assert_eq!(target.applied_operation_count(), 1);
        assert_eq!(target.read_back_call_count(), 0);

        // Simulate full coordinator restart by dropping and reopening SQLite ledger!
        drop(runner);
        let Ok(mut recovered_runner) = WorkflowEffectRunner::open(&db_path) else {
            unreachable!("reopen runner failed");
        };

        // 4. Recovery MUST enter ReconcileOnly and converge via read_back without re-calling apply_effect!
        let recovered = recovered_runner.execute(&witness, &mut target, NOW + 500);
        assert_eq!(
            recovered,
            Ok(WorkflowEffectOutcome::ReconciledApplied {
                operation_id: witness.operation_id().clone(),
                receipt: "applied:nonprod-staging:deploy-staging:f1".to_string(),
            })
        );
        assert_eq!(target.apply_call_count(), 1);
        assert_eq!(target.applied_operation_count(), 1);
        assert_eq!(target.read_back_call_count(), 1);

        // 5. Subsequent call is idempotent with zero additional target or read-back calls.
        let replay = recovered_runner.execute(&witness, &mut target, NOW + 1_000);
        assert_eq!(
            replay,
            Ok(WorkflowEffectOutcome::AlreadyApplied {
                operation_id: witness.operation_id().clone(),
                receipt: "applied:nonprod-staging:deploy-staging:f1".to_string(),
            })
        );
        assert_eq!(target.apply_call_count(), 1);
        assert_eq!(target.read_back_call_count(), 1);
    }

    #[test]
    // r[verify kiln.ci.effects.witness.scenario] r[verify kiln.ci.effects.fenced_reconcile]
    fn fork_pr_stale_fence_and_exhausted_permits_fail_closed_before_mutation() {
        let Ok(tmp) = tempfile::tempdir() else {
            unreachable!("tempdir failed");
        };
        let db_path = tmp.path().join("negative.sqlite");

        // Exhaust counting pool (limit=1) and prove atomic rollback of exclusive lock.
        let registry = FleetClaimRegistry::default();
        let Ok((registry, lease1)) = acquire_resource_leases(
            &registry,
            ResourceLeaseRequest {
                resources: vec![ResourceLockRequest {
                    resource: "pool/deploy-slots".to_string(),
                    mode: ResourceLockMode::Counting { limit: nz(1) },
                }],
                holder: agent("holder-1"),
                purpose: "hold sole permit".to_string(),
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
            },
            NOW,
        ) else {
            unreachable!("expected lease1");
        };
        let atomic_fail = acquire_resource_leases(
            &registry,
            ResourceLeaseRequest {
                resources: vec![
                    ResourceLockRequest {
                        resource: "deploy/nonprod-staging".to_string(),
                        mode: ResourceLockMode::Exclusive,
                    },
                    ResourceLockRequest {
                        resource: "pool/deploy-slots".to_string(),
                        mode: ResourceLockMode::Counting { limit: nz(1) },
                    },
                ],
                holder: agent("holder-2"),
                purpose: "should rollback".to_string(),
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
            },
            NOW,
        );
        assert_eq!(
            atomic_fail,
            Err(ResourceLockError::CountingExhausted {
                resource: "pool/deploy-slots".to_string(),
                limit: 1,
                active_permits: 1,
            })
        );
        assert_eq!(registry.active_resource_permits("deploy/nonprod-staging", NOW), 0);

        // Fork PR is denied by authorize_effect before any witness can even be constructed.
        let Ok(proofs1) = lease_proofs_for(&registry, &lease1.identity, NOW) else {
            unreachable!("expected proofs1");
        };
        let fork_req = build_auth_request(
            'a',
            "deploy-staging",
            proofs1.clone(),
            vec![RequiredResourceLease {
                resource: "pool/deploy-slots".to_string(),
                mode: EffectLockMode::Counting { limit: nz(1) },
            }],
            SourceTrustFact::ForkPullRequest {
                source_repository: "untrusted-fork/kiln".to_string(),
                target_repository: "OnixResearch/kiln".to_string(),
                pull_request_number: 99,
            },
        );
        assert!(matches!(
            authorize_effect(&fork_req),
            Err(EffectDenial::ForkPullRequestDenied { .. })
        ));

        // Destination stale-fence enforcement rejects a valid witness whose fence is behind target!
        let trusted_req = build_auth_request(
            'a',
            "deploy-staging",
            proofs1,
            vec![RequiredResourceLease {
                resource: "pool/deploy-slots".to_string(),
                mode: EffectLockMode::Counting { limit: nz(1) },
            }],
            SourceTrustFact::TrustedCanonicalRef {
                repository: "OnixResearch/kiln".to_string(),
                canonical_ref: "refs/heads/main".to_string(),
            },
        );
        let Ok(witness) = authorize_effect(&trusted_req) else {
            unreachable!("expected witness");
        };

        let mut target = MockNonProdEffectTarget::default();
        target.advance_target_fence("nonprod-staging", 5);

        let Ok(mut runner) = WorkflowEffectRunner::open(&db_path) else {
            unreachable!("open runner failed");
        };
        let stale_err = runner.execute(&witness, &mut target, NOW);
        assert_eq!(
            stale_err,
            Err(WorkflowEffectError::DestinationStaleFence {
                operation_id: witness.operation_id().clone(),
                target_fence: 5,
                provided_fence: 1,
            })
        );
        assert_eq!(target.applied_operation_count(), 0);
    }

    #[test]
    // r[verify kiln.ci.effects.fenced_reconcile]
    fn unavailable_fencing_or_read_back_blocks_unattended_retry_and_conflicting_successors() {
        let Ok(tmp) = tempfile::tempdir() else {
            unreachable!("tempdir failed");
        };
        let db_path = tmp.path().join("quarantine.sqlite");

        let registry = FleetClaimRegistry::default();
        let Ok((registry, lease1)) = acquire_resource_leases(
            &registry,
            ResourceLeaseRequest {
                resources: vec![ResourceLockRequest {
                    resource: "deploy/nonprod-staging".to_string(),
                    mode: ResourceLockMode::Exclusive,
                }],
                holder: agent("eff-q1"),
                purpose: "first deploy".to_string(),
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
            },
            NOW,
        ) else {
            unreachable!("expected lease1");
        };
        let Ok(proofs1) = lease_proofs_for(&registry, &lease1.identity, NOW) else {
            unreachable!("expected proofs1");
        };
        let req1 = build_auth_request(
            '1',
            "deploy-staging",
            proofs1.clone(),
            vec![RequiredResourceLease {
                resource: "deploy/nonprod-staging".to_string(),
                mode: EffectLockMode::Exclusive,
            }],
            SourceTrustFact::TrustedCanonicalRef {
                repository: "OnixResearch/kiln".to_string(),
                canonical_ref: "refs/heads/main".to_string(),
            },
        );
        let Ok(witness1) = authorize_effect(&req1) else {
            unreachable!("expected witness1");
        };

        let Ok(mut runner) = WorkflowEffectRunner::open(&db_path) else {
            unreachable!("open runner failed");
        };

        // 1. Target without destination fencing is refused before any send.
        let mut unfenced_target = MockNonProdEffectTarget::new(TargetFencingCapabilities {
            supports_destination_fencing: false,
            supports_read_back: true,
        });
        assert_eq!(
            runner.execute(&witness1, &mut unfenced_target, NOW),
            Err(WorkflowEffectError::FencingUnavailable {
                target_id: "nonprod-staging".to_string(),
            })
        );
        assert_eq!(unfenced_target.apply_call_count(), 0);

        // 2. Target with fencing but WITHOUT read-back: crash after send quarantines operation.
        let mut no_readback_target = MockNonProdEffectTarget::new(TargetFencingCapabilities {
            supports_destination_fencing: true,
            supports_read_back: false,
        });
        no_readback_target.set_crash_after_next_apply(true);

        let err = runner.execute(&witness1, &mut no_readback_target, NOW);
        assert!(matches!(
            err,
            Err(WorkflowEffectError::ReadBackUnavailableQuarantined { .. })
        ));
        assert_eq!(no_readback_target.apply_call_count(), 1);

        // 3. Unattended retry of the quarantined operation is BLOCKED (zero duplicate send!).
        let retry_err = runner.execute(&witness1, &mut no_readback_target, NOW + 100);
        assert!(matches!(
            retry_err,
            Err(WorkflowEffectError::UnattendedRetryBlocked { .. })
        ));
        assert_eq!(no_readback_target.apply_call_count(), 1);

        // 4. Conflicting successor effect targeting the same destination is ALSO BLOCKED!
        let req2 = build_auth_request(
            '2',
            "deploy-staging",
            proofs1,
            vec![RequiredResourceLease {
                resource: "deploy/nonprod-staging".to_string(),
                mode: EffectLockMode::Exclusive,
            }],
            SourceTrustFact::TrustedCanonicalRef {
                repository: "OnixResearch/kiln".to_string(),
                canonical_ref: "refs/heads/main".to_string(),
            },
        );
        let Ok(witness2) = authorize_effect(&req2) else {
            unreachable!("expected witness2");
        };
        let successor_err = runner.execute(&witness2, &mut no_readback_target, NOW + 200);
        assert_eq!(
            successor_err,
            Err(WorkflowEffectError::BlockedByAmbiguousOperation {
                target_id: "nonprod-staging".to_string(),
                blocking_operation_id: witness1.operation_id().clone(),
            })
        );
        assert_eq!(no_readback_target.apply_call_count(), 1);
    }
}
