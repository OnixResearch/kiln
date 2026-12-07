//! Synchronous, transactional trigger coordinator over the pure
//! `kiln_ci_core::ci_scheduler` ledger.
//!
//! Each public delivery method validates fail-closed, applies the pure core to
//! a *copy* of the ledger, persists the resulting state atomically, and only
//! then swaps the copy in. A persistence failure therefore never acknowledges a
//! start and never leaves memory ahead of disk.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kiln_ci_core::ci_scheduler::{
    AdmittedLogicalStart, CapabilityTier, ChangeFilterExclusion, ChangeFilterMatch, DedupKey,
    DedupWindowOrRev, DeliveryOrigin, ForceParamValue, LogicalStartLedger, LogicalStartRequest,
    MAX_START_LEDGER_ENTRIES, NightlySchedule, ParentResultIdentity, PeriodicSchedule,
    PollerCursor, SchedulerDefinition, SchedulerRule, StartAdmissionOutcome,
    admit_dependent_trigger, derive_capability_tier, evaluate_nightly_ticks,
    evaluate_periodic_ticks,
};
use kiln_ci_core::monorepo::ChangedFiles;
use kiln_ci_core::types::{CandidateId, ContentId, Diagnostic, EvaluationId, ExternalRef};

use super::state::{ParentRecord, ParentStatus, StateFile, TriggerState};

/// Journal entries retained per logical start before compaction is forced.
const JOURNAL_ENTRIES_PER_START: usize = 4;
/// Compaction keeps this fraction (as a divisor) of the capacity so the next
/// compaction is a full half-capacity of deliveries away.
const COMPACTION_KEEP_DIVISOR: usize = 2;
const MAX_ACTOR_BYTES: usize = 128;
const MAX_DELIVERY_ID_BYTES: usize = 128;
const MAX_REF_BYTES: usize = 256;
const SECONDS_PER_DAY: i128 = 86_400;
const NIGHTLY_LOOKAHEAD_DAYS: i128 = 7;

type Params = BTreeMap<String, ForceParamValue>;

/// Why a delivery was refused or could not be recorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TriggerError {
    /// The pure core (or this shell's input checks) rejected the delivery.
    Rejected(Diagnostic),
    /// No scheduler with that id is configured.
    UnknownScheduler(String),
    /// The persistent journal could not take the delivery even after compaction.
    JournalFull,
    /// The new state could not be persisted; nothing was acknowledged.
    Persist(String),
    /// The persisted state is corrupt or inconsistent with the core.
    State(String),
    /// The coordinator actor has stopped.
    Stopped,
    /// The admitted-start sink refused the work item; nothing was recorded, so
    /// a redelivery (or the next poll) retries the same idempotent admission.
    WorkAdmission(String),
}

impl std::fmt::Display for TriggerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(diagnostic) => write!(
                formatter,
                "trigger rejected: {} ({}): {}",
                diagnostic.code, diagnostic.field, diagnostic.message
            ),
            Self::UnknownScheduler(id) => write!(formatter, "unknown scheduler `{id}`"),
            Self::JournalFull => write!(formatter, "trigger journal reached its bound"),
            Self::Persist(error) => write!(formatter, "cannot persist trigger state: {error}"),
            Self::WorkAdmission(error) => write!(formatter, "work admission failed: {error}"),
            Self::State(error) => write!(formatter, "trigger state is invalid: {error}"),
            Self::Stopped => write!(formatter, "trigger coordinator stopped"),
        }
    }
}

impl std::error::Error for TriggerError {}

fn reject(code: &str, field: &str, message: &str) -> TriggerError {
    TriggerError::Rejected(Diagnostic::new(code, field, message))
}

/// Why a `Dependent` start was withheld.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockReason {
    ParentFailed,
    ParentCancelled,
}

/// Outcome of one delivery for one scheduler.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StartDecision {
    /// A new logical start was admitted.
    Admitted(AdmittedLogicalStart),
    /// The delivery converged onto an existing logical start.
    Deduplicated {
        logical_start_id: ContentId,
        observed_origins: usize,
    },
    /// The change did not match the scheduler's branch/author/path filter.
    Filtered(ChangeFilterExclusion),
    /// A poller observed the already-recorded revision.
    NoChange,
    /// A `Dependent` start was withheld because its parent did not succeed.
    Blocked(BlockReason),
}

/// One observed ref update, from a poller or a webhook.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefChange {
    pub repository: ExternalRef,
    /// Full ref name, for example `refs/heads/main`.
    pub ref_name: String,
    /// Short branch name used for branch filters.
    pub branch: String,
    pub revision: String,
    /// Empty when the source cannot attribute the change.
    pub author: String,
    pub changed: ChangedFiles,
    pub candidate_id: CandidateId,
}

impl RefChange {
    /// Build a change whose candidate identity is `git:<revision>`.
    ///
    /// # Errors
    /// Rejects an empty/oversized/control-bearing ref or revision.
    pub fn new(
        repository: ExternalRef,
        ref_name: &str,
        revision: &str,
        author: &str,
        changed: ChangedFiles,
    ) -> Result<Self, TriggerError> {
        validate_text(ref_name, MAX_REF_BYTES, "change.ref_name")?;
        validate_text(revision, MAX_REF_BYTES, "change.revision")?;
        let branch = ref_name
            .strip_prefix("refs/heads/")
            .unwrap_or(ref_name)
            .to_owned();
        let candidate_id =
            CandidateId::new(format!("git:{revision}")).map_err(TriggerError::Rejected)?;
        Ok(Self {
            repository,
            ref_name: ref_name.to_owned(),
            branch,
            revision: revision.to_owned(),
            author: author.to_owned(),
            changed,
            candidate_id,
        })
    }

    /// Replace the candidate identity (for providers with their own id scheme).
    #[must_use]
    pub fn with_candidate(mut self, candidate_id: CandidateId) -> Self {
        self.candidate_id = candidate_id;
        self
    }
}

fn validate_text(value: &str, max_bytes: usize, field: &'static str) -> Result<(), TriggerError> {
    if value.is_empty() || value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err(TriggerError::Rejected(Diagnostic::new(
            "invalid_trigger_text",
            field,
            "value must be non-empty control-free text within its named bound",
        )));
    }
    Ok(())
}

/// A manual `Force` submission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForceRequest {
    pub actor: String,
    pub candidate_id: CandidateId,
    /// Caller-chosen idempotency nonce; a repeat converges onto one start.
    pub request_nonce: String,
    pub params: Params,
}

/// Result of an admitted `Force` submission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForceAdmission {
    pub decision: StartDecision,
    /// Parameters resolved against the schema (defaults applied).
    pub params: Params,
}

/// An upstream evaluation's terminal result reported to a `Dependent` scheduler.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParentOutcome {
    pub upstream_scheduler: kiln_ci_core::ci_scheduler::SchedulerId,
    pub evaluation_id: EvaluationId,
    pub candidate_id: CandidateId,
    pub status: ParentStatus,
}

/// One scheduled window admitted (or deduplicated) by [`TriggerCoordinator::tick`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TickAdmission {
    pub scheduler: String,
    pub window_epoch_secs: u64,
    pub decision: StartDecision,
}

/// What one scheduled tick did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TickReport {
    pub admissions: Vec<TickAdmission>,
    /// Windows dropped by `Skip` or collapsed by `CatchUpLatest`.
    pub skipped_windows: u64,
    /// Schedulers whose clock regressed behind their persisted mark (left untouched).
    pub clock_regressions: Vec<String>,
    /// Schedulers whose evaluation was refused (their mark was advanced to recover).
    pub rejected: Vec<(String, Diagnostic)>,
}

/// One newly admitted logical start handed to a [`StartSink`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartWork {
    /// Scheduler that admitted the start.
    pub scheduler: String,
    /// The admitted logical start; `logical_start_id` is the idempotency key.
    pub start: AdmittedLogicalStart,
    /// Repository named by the delivery itself (poller/webhook); `None` for
    /// ticks, forces and dependent starts.
    pub repository: Option<String>,
}

/// Durable consumer of newly admitted logical starts (the fleet work queue).
///
/// The coordinator calls [`StartSink::admit`] *before* it persists the new
/// ledger state, and the call MUST be idempotent per
/// `start.logical_start_id`. A refusal aborts the delivery with nothing
/// recorded, so the next delivery or poll retries the same admission; a crash
/// between a successful call and the persist replays the same idempotent call.
pub trait StartSink: Send + Sync + std::fmt::Debug {
    /// Admit the work item for `work`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic when the work item cannot be admitted.
    fn admit(&self, work: &StartWork) -> Result<(), String>;
}

#[derive(Default)]
struct Mutation {
    requests: Vec<LogicalStartRequest>,
    repository: Option<String>,
    cursor: Option<PollerCursor>,
    force_params: Option<(String, Params)>,
    parent: Option<ParentRecord>,
    tick_marks: Vec<(String, u64)>,
}

/// Ledger plus its logical-start index, rebuilt from the persisted journal.
type Replayed = (LogicalStartLedger, BTreeMap<String, AdmittedLogicalStart>);

/// The CI trigger authority: configured schedulers, the pure ledger and its
/// durable state.
///
/// The ledger, journal and parent-result table are bounded by
/// `start_capacity`; when a delivery would exceed a bound the oldest starts
/// are compacted away (see [`compact_journal`]) and the compacted snapshot is
/// persisted atomically together with the delivery.
#[derive(Debug)]
pub struct TriggerCoordinator {
    definitions: BTreeMap<String, SchedulerDefinition>,
    ledger: LogicalStartLedger,
    state: TriggerState,
    starts: BTreeMap<String, AdmittedLogicalStart>,
    file: Option<StateFile>,
    start_capacity: usize,
    sink: Option<Arc<dyn StartSink>>,
}

impl TriggerCoordinator {
    /// Admit `definitions`, load `file` (if any) and replay it into the ledger.
    ///
    /// # Errors
    /// Fails closed on an invalid or duplicate definition, a `Dependent`
    /// scheduler naming an unknown upstream, or corrupt persisted state.
    pub fn open(
        definitions: Vec<SchedulerDefinition>,
        file: Option<StateFile>,
    ) -> Result<Self, TriggerError> {
        Self::open_with_capacity(definitions, file, MAX_START_LEDGER_ENTRIES)
    }

    /// [`Self::open`] with an explicit start-ledger bound (at most
    /// [`MAX_START_LEDGER_ENTRIES`]); the journal and parent-result bounds
    /// derive from it.
    ///
    /// # Errors
    /// As [`Self::open`], and for a zero or oversized `start_capacity`.
    pub(super) fn open_with_capacity(
        definitions: Vec<SchedulerDefinition>,
        file: Option<StateFile>,
        start_capacity: usize,
    ) -> Result<Self, TriggerError> {
        let mut by_id = BTreeMap::new();
        for definition in definitions {
            definition.admit().map_err(TriggerError::Rejected)?;
            if by_id
                .insert(definition.id.as_str().to_owned(), definition)
                .is_some()
            {
                return Err(reject(
                    "duplicate_scheduler",
                    "scheduler.id",
                    "scheduler ids must be unique",
                ));
            }
        }
        for definition in by_id.values() {
            if let SchedulerRule::Dependent {
                upstream_scheduler, ..
            } = &definition.rule
                && !by_id.contains_key(upstream_scheduler.as_str())
            {
                return Err(reject(
                    "unknown_upstream_scheduler",
                    "scheduler.upstream_scheduler",
                    "dependent scheduler names an upstream scheduler that is not configured",
                ));
            }
        }
        let state = match &file {
            Some(file) => file.load().map_err(TriggerError::State)?,
            None => TriggerState::default(),
        };
        let (ledger, starts) = replay(start_capacity, &state)?;
        Ok(Self {
            definitions: by_id,
            ledger,
            state,
            starts,
            file,
            start_capacity,
            sink: None,
        })
    }

    /// Route every newly admitted logical start to `sink` before it is
    /// acknowledged (see [`StartSink`]).
    #[must_use]
    pub fn with_start_sink(mut self, sink: Arc<dyn StartSink>) -> Self {
        self.sink = Some(sink);
        self
    }

    /// Persisted cursor for `(repository, ref_name)`.
    #[must_use]
    pub fn poller_cursor(&self, repository: &ExternalRef, ref_name: &str) -> Option<&PollerCursor> {
        self.ledger.poller_cursor(repository, ref_name)
    }

    /// Number of distinct logical starts recorded.
    #[must_use]
    pub fn logical_start_count(&self) -> usize {
        self.ledger.len()
    }

    /// Recorded logical start by its id.
    #[must_use]
    pub fn logical_start(&self, id: &ContentId) -> Option<&AdmittedLogicalStart> {
        self.starts.get(id.as_str())
    }

    /// Configured scheduler definitions in id order.
    pub fn definitions(&self) -> impl Iterator<Item = &SchedulerDefinition> {
        self.definitions.values()
    }

    fn definition(&self, id: &str) -> Result<&SchedulerDefinition, TriggerError> {
        self.definitions
            .get(id)
            .ok_or_else(|| TriggerError::UnknownScheduler(id.to_owned()))
    }

    fn ref_schedulers(&self, only: &[String]) -> Result<Vec<SchedulerDefinition>, TriggerError> {
        if only.is_empty() {
            return Ok(self
                .definitions
                .values()
                .filter(|definition| is_ref_rule(&definition.rule))
                .cloned()
                .collect());
        }
        let mut selected = Vec::with_capacity(only.len());
        for id in only {
            let definition = self.definition(id)?;
            if !is_ref_rule(&definition.rule) {
                return Err(reject(
                    "scheduler_kind_mismatch",
                    "scheduler.rule",
                    "expected a single_branch, any_branch or change_filter scheduler",
                ));
            }
            selected.push(definition.clone());
        }
        Ok(selected)
    }

    // ---- change pollers -------------------------------------------------

    /// Admit one poller observation against `schedulers` (empty = every ref
    /// scheduler). The cursor is shared per `(repository, ref)`, advances
    /// exactly once per new revision, and survives restarts.
    ///
    /// # Errors
    /// Rejects unknown/mismatched schedulers, invalid input, cursor
    /// regression, and persistence failures (nothing is acknowledged).
    pub fn poll_ref(
        &mut self,
        change: &RefChange,
        schedulers: &[String],
    ) -> Result<Vec<(String, StartDecision)>, TriggerError> {
        let definitions = self.ref_schedulers(schedulers)?;
        let previous = self
            .ledger
            .poller_cursor(&change.repository, &change.ref_name)
            .cloned();
        if previous
            .as_ref()
            .is_some_and(|cursor| cursor.last_seen_revision == change.revision)
        {
            return Ok(definitions
                .iter()
                .map(|definition| (definition.id.as_str().to_owned(), StartDecision::NoChange))
                .collect());
        }
        let cursor = PollerCursor {
            repository: change.repository.clone(),
            ref_name: change.ref_name.clone(),
            last_seen_revision: change.revision.clone(),
            sequence: previous.map_or(1, |cursor| cursor.sequence.saturating_add(1)),
        };
        cursor.admit().map_err(TriggerError::Rejected)?;
        self.fan_out(
            &definitions,
            change,
            &|| DeliveryOrigin::Poller {
                cursor: cursor.clone(),
            },
            Some(cursor.clone()),
        )
    }

    // ---- webhooks -------------------------------------------------------

    /// Admit one webhook delivery against every ref scheduler. Repeated
    /// `delivery_id`s and poller observations of the same revision converge
    /// onto the same logical start per scheduler.
    ///
    /// # Errors
    /// Rejects an invalid delivery id/change, conflicting candidates and
    /// persistence failures.
    pub fn deliver_webhook(
        &mut self,
        delivery_id: &str,
        change: &RefChange,
    ) -> Result<Vec<(String, StartDecision)>, TriggerError> {
        validate_text(delivery_id, MAX_DELIVERY_ID_BYTES, "webhook.delivery_id")?;
        let definitions = self.ref_schedulers(&[])?;
        self.fan_out(
            &definitions,
            change,
            &|| DeliveryOrigin::Webhook {
                delivery_id: delivery_id.to_owned(),
            },
            None,
        )
    }

    fn fan_out(
        &mut self,
        definitions: &[SchedulerDefinition],
        change: &RefChange,
        origin: &dyn Fn() -> DeliveryOrigin,
        cursor: Option<PollerCursor>,
    ) -> Result<Vec<(String, StartDecision)>, TriggerError> {
        enum Slot {
            Filtered(ChangeFilterExclusion),
            Pending,
        }
        let mut slots = Vec::with_capacity(definitions.len());
        let mut requests = Vec::new();
        for definition in definitions {
            if let Some(by) = exclusion(&definition.rule, change) {
                slots.push((definition.id.as_str().to_owned(), Slot::Filtered(by)));
                continue;
            }
            let dedup_key = DedupKey::derive(
                definition.id.clone(),
                DedupWindowOrRev::Revision {
                    revision: change.revision.clone(),
                },
            )
            .map_err(TriggerError::Rejected)?;
            requests.push(LogicalStartRequest {
                dedup_key,
                candidate_id: change.candidate_id.clone(),
                origin: origin(),
                capability_tier: derive_capability_tier(&definition.rule, false),
            });
            slots.push((definition.id.as_str().to_owned(), Slot::Pending));
        }
        let mut decisions = self
            .commit(Mutation {
                requests,
                repository: Some(change.repository.native_id.as_str().to_owned()),
                cursor,
                ..Mutation::default()
            })?
            .into_iter();
        let mut out = Vec::with_capacity(slots.len());
        for (id, slot) in slots {
            let decision = match slot {
                Slot::Filtered(by) => StartDecision::Filtered(by),
                Slot::Pending => decisions
                    .next()
                    .ok_or_else(|| TriggerError::State("decision count mismatch".to_owned()))?,
            };
            out.push((id, decision));
        }
        Ok(out)
    }

    // ---- force ----------------------------------------------------------

    /// Admit a manual `Force`: parameters are validated against the scheduler
    /// schema *before* anything is recorded; a repeated nonce converges, but
    /// the same nonce with different resolved parameters is refused.
    ///
    /// # Errors
    /// Rejects unknown/mismatched schedulers, undeclared, mistyped,
    /// out-of-range or missing required parameters, an invalid actor/nonce,
    /// parameter conflicts, and persistence failures.
    pub fn submit_force(
        &mut self,
        scheduler: &str,
        request: &ForceRequest,
    ) -> Result<ForceAdmission, TriggerError> {
        let definition = self.definition(scheduler)?.clone();
        let SchedulerRule::Force { schema } = &definition.rule else {
            return Err(reject(
                "scheduler_kind_mismatch",
                "scheduler.rule",
                "expected a force scheduler definition",
            ));
        };
        validate_text(&request.actor, MAX_ACTOR_BYTES, "force.actor")?;
        let params = schema
            .validate_inputs(&request.params)
            .map_err(TriggerError::Rejected)?;
        let dedup_key = DedupKey::derive(
            definition.id.clone(),
            DedupWindowOrRev::ForceRequest {
                candidate_id: request.candidate_id.clone(),
                request_nonce: request.request_nonce.clone(),
            },
        )
        .map_err(TriggerError::Rejected)?;
        let digest = dedup_key.digest.as_str().to_owned();
        let bound = self.state.force_params.get(&digest);
        if bound.is_some_and(|existing| *existing != params) {
            return Err(reject(
                "force_params_conflict",
                "force.inputs",
                "force nonce was already admitted with different parameters",
            ));
        }
        let force_params = bound.is_none().then(|| (digest, params.clone()));
        let mut decisions = self.commit(Mutation {
            requests: vec![LogicalStartRequest {
                dedup_key,
                candidate_id: request.candidate_id.clone(),
                origin: DeliveryOrigin::ManualForce {
                    actor: request.actor.clone(),
                },
                capability_tier: derive_capability_tier(&definition.rule, false),
            }],
            force_params,
            ..Mutation::default()
        })?;
        let decision = decisions
            .pop()
            .ok_or_else(|| TriggerError::State("missing force decision".to_owned()))?;
        Ok(ForceAdmission { decision, params })
    }

    // ---- dependent ------------------------------------------------------

    /// Report an upstream evaluation's terminal result to a `Dependent`
    /// scheduler. Only a success fires the downstream start (bound to the
    /// exact parent evaluation + candidate); failure and cancellation block it
    /// regardless of `require_green`, and are remembered so a contradictory
    /// later report for the same evaluation is refused.
    ///
    /// # Errors
    /// Rejects unknown/mismatched schedulers or upstreams, contradictory
    /// parent reports, and persistence failures.
    pub fn on_parent_result(
        &mut self,
        scheduler: &str,
        parent: &ParentOutcome,
    ) -> Result<StartDecision, TriggerError> {
        let definition = self.definition(scheduler)?.clone();
        let SchedulerRule::Dependent {
            upstream_scheduler, ..
        } = &definition.rule
        else {
            return Err(reject(
                "scheduler_kind_mismatch",
                "scheduler.rule",
                "expected a dependent scheduler definition",
            ));
        };
        if parent.upstream_scheduler != *upstream_scheduler {
            return Err(reject(
                "upstream_scheduler_mismatch",
                "parent.upstream_scheduler",
                "parent result originated from a different upstream scheduler",
            ));
        }
        let record = ParentRecord {
            upstream_scheduler: parent.upstream_scheduler.as_str().to_owned(),
            evaluation_id: parent.evaluation_id.clone(),
            candidate_id: parent.candidate_id.clone(),
            status: parent.status,
        };
        let known = self.state.parent_results.iter().find(|existing| {
            existing.upstream_scheduler == record.upstream_scheduler
                && existing.evaluation_id == record.evaluation_id
        });
        if known.is_some_and(|existing| *existing != record) {
            return Err(reject(
                "parent_result_conflict",
                "parent.status",
                "a different terminal result was already recorded for this parent evaluation",
            ));
        }
        let parent_record = known.is_none().then_some(record);
        let block = match parent.status {
            ParentStatus::Succeeded => None,
            ParentStatus::Failed => Some(BlockReason::ParentFailed),
            ParentStatus::Cancelled => Some(BlockReason::ParentCancelled),
        };
        if let Some(reason) = block {
            self.commit(Mutation {
                parent: parent_record,
                ..Mutation::default()
            })?;
            return Ok(StartDecision::Blocked(reason));
        }
        let identity = ParentResultIdentity {
            upstream_scheduler: parent.upstream_scheduler.clone(),
            evaluation_id: parent.evaluation_id.clone(),
            candidate_id: parent.candidate_id.clone(),
            succeeded: true,
        };
        let dedup_key =
            admit_dependent_trigger(&definition, &identity).map_err(TriggerError::Rejected)?;
        let mut decisions = self.commit(Mutation {
            requests: vec![LogicalStartRequest {
                dedup_key,
                candidate_id: parent.candidate_id.clone(),
                origin: DeliveryOrigin::DependentParent {
                    evaluation_id: parent.evaluation_id.clone(),
                },
                capability_tier: derive_capability_tier(&definition.rule, false),
            }],
            parent: parent_record,
            ..Mutation::default()
        })?;
        decisions
            .pop()
            .ok_or_else(|| TriggerError::State("missing dependent decision".to_owned()))
    }

    // ---- scheduled ticks ------------------------------------------------

    /// Evaluate every periodic/nightly scheduler up to `now_secs`. A scheduler
    /// seen for the first time only records its mark (no retroactive starts);
    /// afterwards missed windows follow each scheduler's `MissedTickPolicy`,
    /// including across restarts because marks are persisted.
    ///
    /// # Errors
    /// Fails on persistence errors or ledger refusals.
    pub fn tick(&mut self, now_secs: u64) -> Result<TickReport, TriggerError> {
        let mut report = TickReport::default();
        let mut requests = Vec::new();
        let mut windows = Vec::new();
        let mut marks = Vec::new();
        let scheduled: Vec<SchedulerDefinition> = self
            .definitions
            .values()
            .filter(|definition| {
                matches!(
                    definition.rule,
                    SchedulerRule::Periodic { .. } | SchedulerRule::Nightly { .. }
                )
            })
            .cloned()
            .collect();
        for definition in scheduled {
            let id = definition.id.as_str().to_owned();
            let Some(last) = self.state.tick_marks.get(&id).copied() else {
                marks.push((id, now_secs));
                continue;
            };
            if now_secs < last {
                report.clock_regressions.push(id);
                continue;
            }
            let evaluated = match &definition.rule {
                SchedulerRule::Periodic { schedule } => {
                    evaluate_periodic_ticks(schedule, last, now_secs)
                }
                SchedulerRule::Nightly { schedule } => {
                    evaluate_nightly_ticks(schedule, last, now_secs)
                }
                _ => continue,
            };
            let decision = match evaluated {
                Ok(decision) => decision,
                Err(diagnostic) => {
                    marks.push((id.clone(), now_secs));
                    report.rejected.push((id, diagnostic));
                    continue;
                }
            };
            report.skipped_windows = report
                .skipped_windows
                .saturating_add(decision.skipped_windows);
            if decision.due_windows.is_empty() && decision.skipped_windows == 0 {
                continue;
            }
            marks.push((id.clone(), now_secs));
            for window in decision.due_windows {
                let dedup_key = DedupKey::derive(
                    definition.id.clone(),
                    DedupWindowOrRev::Window {
                        window_epoch_secs: window,
                    },
                )
                .map_err(TriggerError::Rejected)?;
                // A scheduled run resolves its head at execution time, so its
                // candidate is a deterministic window-scoped placeholder.
                let candidate_id =
                    CandidateId::new(format!("scheduled:{}", dedup_key.digest.as_str()))
                        .map_err(TriggerError::Rejected)?;
                requests.push(LogicalStartRequest {
                    dedup_key,
                    candidate_id,
                    origin: DeliveryOrigin::ScheduledTick {
                        window_epoch_secs: window,
                    },
                    capability_tier: CapabilityTier::TrustedCanonical,
                });
                windows.push((id.clone(), window));
            }
        }
        let decisions = self.commit(Mutation {
            requests,
            tick_marks: marks,
            ..Mutation::default()
        })?;
        report.admissions = windows
            .into_iter()
            .zip(decisions)
            .map(|((scheduler, window_epoch_secs), decision)| TickAdmission {
                scheduler,
                window_epoch_secs,
                decision,
            })
            .collect();
        Ok(report)
    }

    /// Earliest UTC second strictly after `now_secs` at which any
    /// periodic/nightly scheduler has a window, or `None` when none exist.
    #[must_use]
    pub fn next_scheduled_due(&self, now_secs: u64) -> Option<u64> {
        self.definitions
            .values()
            .filter_map(|definition| match &definition.rule {
                SchedulerRule::Periodic { schedule } => next_periodic_after(schedule, now_secs),
                SchedulerRule::Nightly { schedule } => next_nightly_after(schedule, now_secs),
                _ => None,
            })
            .min()
    }

    // ---- transaction ----------------------------------------------------

    fn commit(&mut self, mutation: Mutation) -> Result<Vec<StartDecision>, TriggerError> {
        let mut ledger = self.ledger.clone();
        let mut starts = self.starts.clone();
        let mut state = self.state.clone();
        let mut changed = false;
        let incoming = mutation.requests.len();
        if self.needs_compaction(&ledger, &state, incoming, mutation.parent.is_some()) {
            (ledger, starts) = self.compact(&mut state, incoming, mutation.parent.is_some())?;
            changed = true;
        }
        let mut decisions = Vec::with_capacity(incoming);
        let mut admitted = Vec::new();
        for request in mutation.requests {
            let known_origin = starts
                .get(request.dedup_key.digest.as_str())
                .is_some_and(|start| start.origins.contains(&request.origin));
            let outcome = ledger
                .admit_start(request.clone())
                .map_err(TriggerError::Rejected)?;
            let is_new = matches!(outcome, StartAdmissionOutcome::Admitted(_)) || !known_origin;
            if is_new {
                if state.journal.len() >= self.journal_capacity() {
                    return Err(TriggerError::JournalFull);
                }
                state.journal.push(request.clone());
                changed = true;
            }
            if let DeliveryOrigin::Poller { cursor } = &request.origin {
                changed |= upsert_cursor(&mut state.cursors, cursor);
            }
            record_outcome(&mut starts, &outcome, &request);
            decisions.push(match outcome {
                StartAdmissionOutcome::Admitted(start) => {
                    admitted.push(StartWork {
                        scheduler: start.dedup_key.scheduler_id.as_str().to_owned(),
                        start: start.clone(),
                        repository: mutation.repository.clone(),
                    });
                    StartDecision::Admitted(start)
                }
                StartAdmissionOutcome::Deduplicated {
                    logical_start_id,
                    observed_origins,
                } => StartDecision::Deduplicated {
                    logical_start_id,
                    observed_origins,
                },
            });
        }
        if let Some(cursor) = mutation.cursor {
            ledger
                .advance_poller_cursor(cursor.clone())
                .map_err(TriggerError::Rejected)?;
            changed |= upsert_cursor(&mut state.cursors, &cursor);
        }
        if let Some((digest, params)) = mutation.force_params
            && !state.force_params.contains_key(&digest)
        {
            state.force_params.insert(digest, params);
            changed = true;
        }
        if let Some(record) = mutation.parent {
            if state.parent_results.len() >= self.start_capacity {
                return Err(TriggerError::JournalFull);
            }
            state.parent_results.push(record);
            changed = true;
        }
        for (id, secs) in mutation.tick_marks {
            if state.tick_marks.get(&id) != Some(&secs) {
                state.tick_marks.insert(id, secs);
                changed = true;
            }
        }
        // The work item is admitted before the ledger is persisted: both steps
        // are idempotent per logical start, so a failure or crash anywhere
        // converges on the next delivery instead of losing the start.
        if let Some(sink) = &self.sink {
            for work in &admitted {
                sink.admit(work).map_err(TriggerError::WorkAdmission)?;
            }
        }
        if changed && let Some(file) = &self.file {
            file.persist(&state).map_err(TriggerError::Persist)?;
        }
        self.ledger = ledger;
        self.starts = starts;
        self.state = state;
        Ok(decisions)
    }

    const fn journal_capacity(&self) -> usize {
        self.start_capacity
            .saturating_mul(JOURNAL_ENTRIES_PER_START)
    }

    /// Would admitting `incoming` starts (and one parent record) overflow a bound?
    fn needs_compaction(
        &self,
        ledger: &LogicalStartLedger,
        state: &TriggerState,
        incoming: usize,
        has_parent: bool,
    ) -> bool {
        ledger.len().saturating_add(incoming) > self.start_capacity
            || state.journal.len().saturating_add(incoming) > self.journal_capacity()
            || state
                .parent_results
                .len()
                .saturating_add(usize::from(has_parent))
                > self.start_capacity
    }

    /// Deterministically drop the oldest starts, journal entries and parent
    /// results until half the capacity is free, then rebuild the ledger from
    /// what is retained. Operates on the transaction's working copy, so a
    /// later failure leaves the committed state untouched; success is
    /// persisted atomically together with the delivery that triggered it.
    /// Poller cursors and scheduler tick marks are never compacted: they are
    /// bounded by configuration and losing them would re-fire old revisions.
    fn compact(
        &self,
        state: &mut TriggerState,
        incoming: usize,
        has_parent: bool,
    ) -> Result<Replayed, TriggerError> {
        let capacity = self.start_capacity;
        let journal_capacity = self.journal_capacity();
        let keep_starts =
            (capacity / COMPACTION_KEEP_DIVISOR).min(capacity.saturating_sub(incoming));
        let keep_entries = (journal_capacity / COMPACTION_KEEP_DIVISOR)
            .min(journal_capacity.saturating_sub(incoming));
        let before = (state.journal.len(), state.parent_results.len());
        state.journal = compact_journal(&state.journal, keep_starts, keep_entries);
        let live: BTreeSet<&str> = state
            .journal
            .iter()
            .map(|request| request.dedup_key.digest.as_str())
            .collect();
        state
            .force_params
            .retain(|digest, _| live.contains(digest.as_str()));
        let keep_parents = (capacity / COMPACTION_KEEP_DIVISOR)
            .min(capacity.saturating_sub(usize::from(has_parent)));
        if state.parent_results.len() > keep_parents {
            let excess = state.parent_results.len() - keep_parents;
            state.parent_results.drain(..excess);
        }
        crate::log::info(
            "ci_trigger.state_compacted",
            serde_json::json!({
                "journal_before": before.0,
                "journal_after": state.journal.len(),
                "parents_before": before.1,
                "parents_after": state.parent_results.len(),
                "start_capacity": capacity,
            }),
        );
        replay(capacity, state)
    }
}

/// Rebuild the ledger and its start index from `state`'s journal and cursors.
fn replay(capacity: usize, state: &TriggerState) -> Result<Replayed, TriggerError> {
    let mut ledger = LogicalStartLedger::new(capacity).map_err(TriggerError::Rejected)?;
    let mut starts = BTreeMap::new();
    for request in &state.journal {
        let outcome = ledger.admit_start(request.clone()).map_err(|diagnostic| {
            TriggerError::State(format!("journal replay: {}", diagnostic.code))
        })?;
        record_outcome(&mut starts, &outcome, request);
    }
    for cursor in &state.cursors {
        ledger
            .advance_poller_cursor(cursor.clone())
            .map_err(|diagnostic| {
                TriggerError::State(format!("cursor replay: {}", diagnostic.code))
            })?;
    }
    Ok((ledger, starts))
}

/// Keep the newest journal entries of the newest `keep_starts` distinct logical
/// starts, at most `keep_entries` in total, in their original order. The
/// selection is a pure function of the journal, so every replica and every
/// restart compacts identically.
fn compact_journal(
    journal: &[LogicalStartRequest],
    keep_starts: usize,
    keep_entries: usize,
) -> Vec<LogicalStartRequest> {
    let mut kept_digests: BTreeSet<&str> = BTreeSet::new();
    let mut retained = Vec::new();
    for request in journal.iter().rev() {
        if retained.len() >= keep_entries {
            break;
        }
        let digest = request.dedup_key.digest.as_str();
        if !kept_digests.contains(digest) {
            if kept_digests.len() >= keep_starts {
                continue;
            }
            kept_digests.insert(digest);
        }
        retained.push(request.clone());
    }
    retained.reverse();
    retained
}

const fn is_ref_rule(rule: &SchedulerRule) -> bool {
    matches!(
        rule,
        SchedulerRule::SingleBranch { .. }
            | SchedulerRule::AnyBranch { .. }
            | SchedulerRule::ChangeFilter { .. }
    )
}

fn exclusion(rule: &SchedulerRule, change: &RefChange) -> Option<ChangeFilterExclusion> {
    let filter = match rule {
        SchedulerRule::SingleBranch { branch, filter } => {
            if change.branch != *branch {
                return Some(ChangeFilterExclusion::Branch);
            }
            filter.as_ref()
        }
        SchedulerRule::AnyBranch { filter } => filter.as_ref(),
        SchedulerRule::ChangeFilter { filter } => Some(filter),
        _ => None,
    }?;
    match filter.evaluate(&change.branch, &change.author, &change.changed) {
        ChangeFilterMatch::Matched { .. } => None,
        ChangeFilterMatch::Excluded { by } => Some(by),
    }
}

fn record_outcome(
    starts: &mut BTreeMap<String, AdmittedLogicalStart>,
    outcome: &StartAdmissionOutcome,
    request: &LogicalStartRequest,
) {
    match outcome {
        StartAdmissionOutcome::Admitted(start) => {
            starts.insert(start.logical_start_id.as_str().to_owned(), start.clone());
        }
        StartAdmissionOutcome::Deduplicated {
            logical_start_id, ..
        } => {
            if let Some(existing) = starts.get_mut(logical_start_id.as_str())
                && !existing.origins.contains(&request.origin)
            {
                existing.origins.push(request.origin.clone());
            }
        }
    }
}

/// Insert or replace the cursor for its `(repository, ref_name)`; reports change.
fn upsert_cursor(cursors: &mut Vec<PollerCursor>, cursor: &PollerCursor) -> bool {
    match cursors.iter_mut().find(|existing| {
        existing.repository == cursor.repository && existing.ref_name == cursor.ref_name
    }) {
        Some(existing) if existing == cursor => false,
        Some(existing) => {
            *existing = cursor.clone();
            true
        }
        None => {
            cursors.push(cursor.clone());
            true
        }
    }
}

fn next_periodic_after(schedule: &PeriodicSchedule, after_utc: u64) -> Option<u64> {
    if schedule.interval_seconds == 0 {
        return None;
    }
    let offset = i128::from(schedule.timezone.utc_offset_minutes).saturating_mul(60);
    let interval = i128::from(schedule.interval_seconds);
    let local = i128::from(after_utc).saturating_add(offset);
    let next_slot = local
        .div_euclid(interval)
        .saturating_add(1)
        .saturating_mul(interval);
    u64::try_from(next_slot.saturating_sub(offset)).ok()
}

fn next_nightly_after(schedule: &NightlySchedule, after_utc: u64) -> Option<u64> {
    let offset = i128::from(schedule.timezone.utc_offset_minutes).saturating_mul(60);
    let after_local = i128::from(after_utc).saturating_add(offset);
    let start_day = after_local.div_euclid(SECONDS_PER_DAY);
    let time_of_day = i128::from(schedule.hour)
        .saturating_mul(3_600)
        .saturating_add(i128::from(schedule.minute).saturating_mul(60));
    let mut day = start_day;
    while day <= start_day.saturating_add(NIGHTLY_LOOKAHEAD_DAYS) {
        // 1970-01-01 was a Thursday (bit 3 with Monday = bit 0).
        let weekday = u8::try_from(day.saturating_add(3).rem_euclid(7)).ok()?;
        let selected = schedule.day_of_week_mask & (1_u8 << weekday) != 0;
        let candidate_local = day
            .saturating_mul(SECONDS_PER_DAY)
            .saturating_add(time_of_day);
        if selected && candidate_local > after_local {
            return u64::try_from(candidate_local.saturating_sub(offset)).ok();
        }
        day = day.saturating_add(1);
    }
    None
}
