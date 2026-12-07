//! Durable fleet state: claims, interactive sessions and decisions.
//!
//! The state is one versioned JSON row, [`FleetState`], under kind
//! [`FLEET_STATE_KIND`] in `implementation_state`. Every mutating method loads
//! it, decides with the pure rules in `kiln_core::fleet` and saves it in one
//! immediate SQLite transaction, like the work and attempt ledgers. Methods
//! that need attempt facts read the work and attempt ledgers in that same
//! transaction; this module never writes them. Read-only methods use a
//! deferred transaction and save nothing.

use std::collections::{BTreeMap, BTreeSet};

use kiln_core::fleet::admission::{
    AdmissionContext, AdmissionMutationKind, AdmissionRejection, AdmissionRequest, admit_mutation,
};
use kiln_core::fleet::drift::{
    DEFAULT_STATUS_STALE_AFTER_MS, MachineDriftState, MachineObservedStatus, MachineSpec,
    SpecUpdateError, SpecUpdateRequest, apply_spec_update, classify_machine_drift,
};
use kiln_core::fleet::finalizers::{
    AttemptLifecyclePhase, FinalizerCommand, FinalizerEffect, FinalizerError, FinalizerState,
    retry_delay_ms, step_finalizers,
};
use kiln_core::fleet::scheduling::{FleetDisruptionBudget, MachineTaint, PauseState, TaintEffect};
use kiln_core::fleet::watch::{
    WatchError, WatchEvent, WatchEventKind, WatchResourceKind, WatchRing,
};
use kiln_core::fleet::{
    self, AttemptScope, AttemptView, AttemptViewState, BoardPost, BoardPostKind, BoardReadResult,
    ClaimCommand, ClaimContext, ClaimEffect, ClaimOutcome, ClaimState, ClaimWaiter, Decision,
    DecisionLedger, FleetClaim, FleetClaimRegistry, FleetEffect, FleetPolicy, FleetSession,
    ForeignClaim, MentionGraph, MentionTarget, Observation, Placement, QuotaFailoverRequest,
    ResourceLease, ResourceLeaseState, SessionLedger, SessionState, SpawnMemberRequest, SwarmBoard,
    SwarmBudget, SwarmLedger, SwarmMember, SwarmMemberState, SwarmRun, SwarmRunConfig,
    SwarmRunPhase, TickInput, VerdictDecision, VerdictOutcome, VerifierVerdict,
    WHOLE_REPOSITORY_PATH, WatchdogAction,
};
use kiln_core::implementation::{
    AttemptLedger, DEFAULT_LEASE_MS, INTERACTIVE_PROVIDER_PROFILE, ImplementationAttempt,
    TransportLaunches, WorkLedger,
};
use kiln_core::types::{ContentId, Diagnostic, EffectId};
use rusqlite::{Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::authority_bridge::{self, DispatchGate};
use crate::{
    ATTEMPT_KIND, Implementer, TRANSPORT_LAUNCH_KIND, WORK_KIND, diagnostic, i64_to_u64, load,
    load_version, save, text, u64_to_i64,
};

/// `implementation_state` row holding the fleet state.
pub const FLEET_STATE_KIND: &str = "fleet";
pub const FLEET_STATE_SCHEMA: &str = "kiln.fleet-state.v1";
/// Lease used only to probe whether ranked work could be claimed now. The
/// probe runs on a scratch copy of the attempt ledger; nothing is claimed.
const READINESS_PROBE_LEASE_MS: u64 = DEFAULT_LEASE_MS;
/// Maximum number of durable watch events retained in `fleet_watch_log`.
const MAX_DURABLE_WATCH_LOG_ROWS: u64 = 10_000;
/// Maximum number of watch events returned per `fleet_watch_since` query.
const WATCH_LOG_QUERY_LIMIT: usize = 512;
/// Maximum rows written to any single normalized fleet table in one sync transaction.
const MAX_NORMALIZED_TABLE_ROWS: usize = 10_000;

const META_KEY_SCHEMA: &str = "schema";
const META_KEY_HEAD_RV: &str = "head_rv";
const META_KEY_OLDEST_RETAINED_RV: &str = "oldest_retained_rv";
const META_KEY_BACKFILLED_AT_MS: &str = "backfilled_at_ms";
const META_KEY_MIGRATED_FROM_BLOB: &str = "migrated_from_blob";
const META_KEY_NEXT_FENCE: &str = "next_fence";
const META_KEY_STATE_VERSION: &str = "state_version";
const META_KEY_NORMALIZATION_VERSION: &str = "normalization_version";
const NORMALIZATION_VERSION_V2: &str = "2";

const NORMALIZED_FLEET_TABLES: [&str; 16] = [
    "fleet_claims",
    "fleet_claim_waiters",
    "fleet_resource_leases",
    "fleet_sessions",
    "fleet_session_placing",
    "fleet_decisions",
    "fleet_swarms",
    "fleet_swarm_members",
    "fleet_swarm_posts",
    "fleet_machine_specs",
    "fleet_machine_statuses",
    "fleet_pauses",
    "fleet_taints",
    "fleet_disruption_budgets",
    "fleet_finalizers",
    "fleet_meta",
];

/// Controls whether fleet mutations mirror state into both the legacy
/// `implementation_state` `"fleet"` blob and the normalized SQLite tables, or
/// write only the normalized tables.
// r[impl kiln.storage.dual_write] r[impl kiln.storage.retire_blob_dual_write]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DualWriteMode {
    Enabled,
    #[default]
    NormalizedOnly,
}

/// Summary returned by [`Implementer::backfill_normalized_fleet_tables`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NormalizedBackfillReport {
    pub schema: String,
    pub head_rv: u64,
    pub backfilled_at_ms: u64,
    pub claims: usize,
    #[serde(default)]
    pub sessions: usize,
    #[serde(default)]
    pub decisions: usize,
    #[serde(default)]
    pub swarms: usize,
    #[serde(default)]
    pub disruption_budgets: usize,
    pub machine_specs: usize,
    pub machine_statuses: usize,
    pub pauses: usize,
    pub taints: usize,
    pub finalizers: usize,
    pub watch_events: usize,
    pub already_migrated: bool,
}

/// One domain-level mismatch detected by [`Implementer::verify_normalized_fleet_parity`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NormalizedParityMismatch {
    pub domain: String,
    pub detail: String,
}

/// Comparison report between the legacy `implementation_state` `"fleet"` blob
/// and the normalized fleet tables read in one consistent transaction.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NormalizedParityReport {
    pub in_sync: bool,
    pub legacy_head_rv: u64,
    pub normalized_head_rv: u64,
    pub claims_count: usize,
    #[serde(default)]
    pub sessions_count: usize,
    #[serde(default)]
    pub decisions_count: usize,
    #[serde(default)]
    pub swarms_count: usize,
    #[serde(default)]
    pub disruption_budgets_count: usize,
    pub machine_specs_count: usize,
    pub machine_statuses_count: usize,
    pub pauses_count: usize,
    pub taints_count: usize,
    pub finalizers_count: usize,
    pub mismatches: Vec<NormalizedParityMismatch>,
}

/// Fleet claims, sessions, decisions, swarm runs, drift, scheduling, finalizers and watch ring,
/// persisted as one versioned blob.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetState {
    pub schema: String,
    pub claims: FleetClaimRegistry,
    pub sessions: SessionLedger,
    pub decisions: DecisionLedger,
    #[serde(default)]
    pub swarms: SwarmLedger,
    #[serde(default)]
    pub machine_specs: BTreeMap<String, MachineSpec>,
    #[serde(default)]
    pub machine_statuses: BTreeMap<String, MachineObservedStatus>,
    #[serde(default)]
    pub machine_pauses: BTreeMap<String, PauseState>,
    #[serde(default)]
    pub machine_taints: BTreeMap<String, Vec<MachineTaint>>,
    #[serde(default)]
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
    #[serde(default)]
    pub finalizers: BTreeMap<String, FinalizerState>,
    #[serde(default)]
    pub watch: WatchRing,
}

impl Default for FleetState {
    fn default() -> Self {
        Self {
            schema: FLEET_STATE_SCHEMA.to_string(),
            claims: FleetClaimRegistry::default(),
            sessions: SessionLedger::default(),
            decisions: DecisionLedger::default(),
            swarms: SwarmLedger::default(),
            machine_specs: BTreeMap::new(),
            machine_statuses: BTreeMap::new(),
            machine_pauses: BTreeMap::new(),
            machine_taints: BTreeMap::new(),
            disruption_budgets: Vec::new(),
            finalizers: BTreeMap::new(),
            watch: WatchRing::default(),
        }
    }
}

/// Consistent single-transaction read snapshot of fleet, work, and attempt state.
#[derive(Clone, Debug)]
pub struct FleetSnapshot {
    pub observation_version: String,
    pub head_rv: u64,
    pub fleet: FleetState,
    pub work: WorkLedger,
    pub attempts: AttemptLedger,
    pub ready_work: u32,
    pub attempt_views: Vec<AttemptView>,
}

/// Combined spec, observed status, and deterministic drift classification for one machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MachineDriftReport {
    pub machine: String,
    pub spec: Option<MachineSpec>,
    pub status: Option<MachineObservedStatus>,
    pub drift: MachineDriftState,
}

/// Persisted scheduling controls snapshot (pauses, static taints, disruption budgets).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetSchedulingState {
    pub pauses: BTreeMap<String, PauseState>,
    pub taints: BTreeMap<String, Vec<MachineTaint>>,
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
}

/// Work and attempt ledgers read beside the fleet state.
struct Ledgers {
    work: WorkLedger,
    attempts: AttemptLedger,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Access {
    Read,
    Write,
}

impl Implementer {
    /// Configure whether fleet mutations mirror state into both the legacy
    /// `implementation_state` `"fleet"` blob and the normalized SQLite tables
    /// (`DualWriteMode::Enabled`), or write only to the normalized tables
    /// (`DualWriteMode::NormalizedOnly`).
    // r[impl kiln.storage.dual_write]
    pub fn set_dual_write_mode(&mut self, mode: DualWriteMode) {
        self.dual_write_mode = mode;
    }

    /// Currently active [`DualWriteMode`] for fleet state persistence.
    #[must_use]
    pub const fn dual_write_mode(&self) -> DualWriteMode {
        self.dual_write_mode
    }

    /// Idempotently backfill all normalized fleet tables (`fleet_claims`,
    /// `fleet_sessions`, `fleet_session_placing`, `fleet_decisions`,
    /// `fleet_swarms`, `fleet_swarm_members`, `fleet_swarm_posts`,
    /// `fleet_machine_specs`, `fleet_machine_statuses`, `fleet_pauses`,
    /// `fleet_taints`, `fleet_disruption_budgets`, `fleet_finalizers`,
    /// `fleet_meta`) and any unmirrored watch ring entries from the legacy
    /// `implementation_state` (`kind = 'fleet'`) blob in a single `IMMEDIATE`
    /// SQLite transaction.
    ///
    /// # Errors
    /// Returns a store or schema diagnostic if the legacy blob is unsupported,
    /// normalized tables are missing, or row counts exceed bounds.
    // r[impl kiln.storage.migration] r[impl kiln.storage.normalized_tables]
    // r[impl kiln.storage.fleet_full_normalization] r[impl kiln.storage.fleet_row_delta]
    pub fn backfill_normalized_fleet_tables(&mut self) -> Result<NormalizedBackfillReport, String> {
        let now_ms = self.now_ms();
        let transaction = begin(&mut self.connection, Access::Write)?;
        ensure_normalized_tables_exist(&transaction)?;
        let (fleet, legacy_version) = load_fleet(&transaction)?;
        let already_migrated =
            read_fleet_meta(&transaction, META_KEY_MIGRATED_FROM_BLOB)?.as_deref() == Some("1");
        let counts = reconcile_normalized_fleet_tables(&transaction, &fleet)?;
        let mut watch_events: usize = 0;
        for event in &fleet.watch.events {
            let inserted = insert_watch_log_row_if_missing(&transaction, event)?;
            if inserted {
                watch_events = watch_events.saturating_add(1);
            }
        }
        if read_meta_u64(&transaction, META_KEY_STATE_VERSION)?.is_none() {
            upsert_fleet_meta(
                &transaction,
                META_KEY_STATE_VERSION,
                &legacy_version.to_string(),
            )?;
        }
        upsert_fleet_meta(&transaction, META_KEY_BACKFILLED_AT_MS, &now_ms.to_string())?;
        upsert_fleet_meta(&transaction, META_KEY_MIGRATED_FROM_BLOB, "1")?;
        upsert_fleet_meta(
            &transaction,
            META_KEY_NORMALIZATION_VERSION,
            NORMALIZATION_VERSION_V2,
        )?;
        transaction.commit().map_err(text)?;
        Ok(NormalizedBackfillReport {
            schema: fleet.schema,
            head_rv: fleet.watch.head_rv(),
            backfilled_at_ms: now_ms,
            claims: counts.claims,
            sessions: counts.sessions,
            decisions: counts.decisions,
            swarms: counts.swarms,
            disruption_budgets: counts.disruption_budgets,
            machine_specs: counts.machine_specs,
            machine_statuses: counts.machine_statuses,
            pauses: counts.pauses,
            taints: counts.taints,
            finalizers: counts.finalizers,
            watch_events,
            already_migrated,
        })
    }

    /// Verify exact parity between the legacy `implementation_state` `"fleet"`
    /// blob and all normalized fleet tables inside one consistent read
    /// transaction.
    ///
    /// Checks claims (and `next_fence`), sessions, placing, decisions, swarms
    /// (runs, members, posts), disruption budgets, machine specs, machine
    /// statuses, pauses, taints, finalizers, indexed columns against
    /// `payload_json`, and `head_rv`.
    ///
    /// # Errors
    /// Returns a store or schema diagnostic when normalized tables are missing
    /// or SQLite cannot read the snapshot.
    // r[impl kiln.storage.dual_write] r[impl kiln.storage.normalized_tables]
    pub fn verify_normalized_fleet_parity(&self) -> Result<NormalizedParityReport, String> {
        let transaction = self.connection.unchecked_transaction().map_err(text)?;
        ensure_normalized_tables_exist(&transaction)?;
        let (legacy, _) = load_fleet(&transaction)?;
        let report = compute_normalized_parity(&transaction, &legacy)?;
        transaction.commit().map_err(text)?;
        Ok(report)
    }

    /// The persisted fleet state; empty before the first fleet write.
    ///
    /// # Errors
    /// Returns the store diagnostic, or `fleet_state_schema` for a row written
    /// under another schema.
    pub fn fleet_state(&mut self) -> Result<FleetState, String> {
        self.with_fleet(Access::Read, |fleet| Ok(fleet.clone()))
    }

    /// Monotonic version of the persisted fleet state row. Readers use it to
    /// observe changes without copying or deserializing the registry blob.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_version(&mut self) -> Result<u64, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let version = load_fleet_version(&transaction, mode)?;
        transaction.commit().map_err(text)?;
        Ok(version)
    }

    /// BLAKE3 identity of the fleet, work and attempt row versions. A change in
    /// any projection the console reads changes this value, even when the
    /// fleet claim registry itself is untouched. Reads only the integer version
    /// columns without deserializing any ledger blobs.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_observation_version(&mut self) -> Result<String, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let fleet = load_fleet_version(&transaction, mode)?;
        let work = load_version(&transaction, WORK_KIND)?;
        let attempts = load_version(&transaction, ATTEMPT_KIND)?;
        transaction.commit().map_err(text)?;
        Ok(
            blake3::hash(format!("{fleet}:{work}:{attempts}").as_bytes())
                .to_hex()
                .to_string(),
        )
    }

    /// Single-transaction consistent snapshot of fleet, work, and attempt ledgers
    /// plus derived observation version, ready count, and attempt views.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_snapshot(&mut self, now_ms: u64) -> Result<FleetSnapshot, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let (fleet, fleet_ver) = load_fleet_with_mode(&transaction, mode)?;
        let (work, work_ver) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, attempts_ver) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        transaction.commit().map_err(text)?;
        let observation_version =
            blake3::hash(format!("{fleet_ver}:{work_ver}:{attempts_ver}").as_bytes())
                .to_hex()
                .to_string();
        let ready = ready_work(&work, &attempts, now_ms);
        let views = attempt_views(&attempts, &fleet.sessions, now_ms);
        let head_rv = fleet.watch.head_rv();
        Ok(FleetSnapshot {
            observation_version,
            head_rv,
            fleet,
            work,
            attempts,
            ready_work: ready,
            attempt_views: views,
        })
    }

    /// Current monotonic `resourceVersion` head of the fleet watch ring.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_head_rv(&mut self) -> Result<u64, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        if let Some((_, head_rv)) = watch_log_bounds(&transaction)? {
            transaction.commit().map_err(text)?;
            return Ok(head_rv);
        }
        if let Some(meta_oldest) = read_meta_u64(&transaction, META_KEY_OLDEST_RETAINED_RV)?
            && meta_oldest > 1
            && let Some(meta_head) = read_meta_u64(&transaction, META_KEY_HEAD_RV)?
        {
            transaction.commit().map_err(text)?;
            return Ok(meta_head);
        }
        if mode == DualWriteMode::NormalizedOnly
            && read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
                == Some(NORMALIZATION_VERSION_V2)
        {
            let head_rv = read_meta_u64(&transaction, META_KEY_HEAD_RV)?.unwrap_or(0);
            transaction.commit().map_err(text)?;
            return Ok(head_rv);
        }
        let (fleet, _) = load_fleet(&transaction)?;
        transaction.commit().map_err(text)?;
        Ok(fleet.watch.head_rv())
    }

    /// Return all watch events strictly after `cursor_rv`, or a [`WatchError`]
    /// if the cursor has been evicted (`TooOld`) or is ahead of `head_rv`.
    ///
    /// # Errors
    /// Returns the store diagnostic on SQLite/decoding failure.
    // r[impl kiln.storage.watch_log] r[impl kiln.storage.watch_log.too_old]
    pub fn fleet_watch_since(
        &mut self,
        cursor_rv: u64,
    ) -> Result<Result<(u64, Vec<WatchEvent>), WatchError>, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, Access::Read)?;
        let Some((log_oldest_rv, log_head_rv)) = watch_log_bounds(&transaction)? else {
            if let Some(meta_oldest) = read_meta_u64(&transaction, META_KEY_OLDEST_RETAINED_RV)?
                && meta_oldest > 1
            {
                let head_rv = match read_meta_u64(&transaction, META_KEY_HEAD_RV)? {
                    Some(head) => head,
                    None => load_fleet(&transaction)?.0.watch.head_rv(),
                };
                transaction.commit().map_err(text)?;
                if cursor_rv > head_rv {
                    return Ok(Err(WatchError::CursorAhead {
                        cursor_rv,
                        current_head_rv: head_rv,
                    }));
                }
                if cursor_rv > 0 && cursor_rv.saturating_add(1) < meta_oldest {
                    return Ok(Err(WatchError::TooOld {
                        cursor_rv,
                        oldest_rv: meta_oldest,
                        current_head_rv: head_rv,
                    }));
                }
                return Ok(Ok((head_rv, Vec::new())));
            }
            if mode == DualWriteMode::NormalizedOnly
                && read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
                    == Some(NORMALIZATION_VERSION_V2)
            {
                let head_rv = read_meta_u64(&transaction, META_KEY_HEAD_RV)?.unwrap_or(0);
                transaction.commit().map_err(text)?;
                if cursor_rv > head_rv {
                    return Ok(Err(WatchError::CursorAhead {
                        cursor_rv,
                        current_head_rv: head_rv,
                    }));
                }
                return Ok(Ok((head_rv, Vec::new())));
            }
            let (fleet, _) = load_fleet(&transaction)?;
            transaction.commit().map_err(text)?;
            let head_rv = fleet.watch.head_rv();
            return Ok(fleet
                .watch
                .watch_since(cursor_rv)
                .map(|events| (head_rv, events)));
        };

        let meta_oldest = read_meta_u64(&transaction, META_KEY_OLDEST_RETAINED_RV)?;
        let oldest_rv = meta_oldest.map_or(log_oldest_rv, |meta| log_oldest_rv.max(meta));
        let head_rv = log_head_rv;

        if cursor_rv > head_rv {
            transaction.commit().map_err(text)?;
            return Ok(Err(WatchError::CursorAhead {
                cursor_rv,
                current_head_rv: head_rv,
            }));
        }
        if cursor_rv > 0 && cursor_rv.saturating_add(1) < oldest_rv {
            transaction.commit().map_err(text)?;
            return Ok(Err(WatchError::TooOld {
                cursor_rv,
                oldest_rv,
                current_head_rv: head_rv,
            }));
        }
        if cursor_rv == head_rv {
            transaction.commit().map_err(text)?;
            return Ok(Ok((head_rv, Vec::new())));
        }

        let events = query_watch_log_since(&transaction, cursor_rv, WATCH_LOG_QUERY_LIMIT)?;
        transaction.commit().map_err(text)?;
        Ok(Ok((head_rv, events)))
    }

    /// Update one machine's desired `MachineSpec` with optimistic generation CAS
    /// and validating admission.
    ///
    /// # Errors
    /// Returns a diagnostic string (`fleet_drift_generation_stale`, `fleet_resource_version_conflict`,
    /// `fleet_operator_required`, `fleet_drift_invalid`, or store error).
    pub fn fleet_set_machine_spec(
        &mut self,
        request: &SpecUpdateRequest,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(MachineSpec, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineSpecUpdate,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            let current = fleet.machine_specs.get(&request.machine);
            let next = apply_spec_update(current, request, now_ms).map_err(spec_error)?;
            let kind = if current.is_some() {
                WatchEventKind::Modified
            } else {
                WatchEventKind::Added
            };
            fleet
                .machine_specs
                .insert(request.machine.clone(), next.clone());
            let payload = serde_json::to_string(&next).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                kind,
                WatchResourceKind::MachineDrift,
                request.machine.clone(),
                now_ms,
                payload,
            )?;
            Ok((next, event.rv))
        })
    }

    /// Record a machine's observed NixOS status and conditions.
    ///
    /// # Errors
    /// Returns a diagnostic string on invalid input or store error.
    pub fn fleet_report_machine_status(
        &mut self,
        status: MachineObservedStatus,
        now_ms: u64,
    ) -> Result<(MachineDriftReport, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let machine = status.machine.clone();
            let existed = fleet.machine_statuses.contains_key(&machine);
            fleet
                .machine_statuses
                .insert(machine.clone(), status.clone());
            let spec = fleet.machine_specs.get(&machine).cloned();
            let drift = classify_machine_drift(
                spec.as_ref(),
                Some(&status),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            );
            let report = MachineDriftReport {
                machine: machine.clone(),
                spec,
                status: Some(status),
                drift,
            };
            let payload = serde_json::to_string(&report).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                if existed {
                    WatchEventKind::Modified
                } else {
                    WatchEventKind::Added
                },
                WatchResourceKind::MachineDrift,
                machine,
                now_ms,
                payload,
            )?;
            Ok((report, event.rv))
        })
    }

    /// Compute deterministic drift classifications across all known machines.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_machine_drift(
        &mut self,
        machines: &[String],
        stale_after_ms: u64,
        now_ms: u64,
    ) -> Result<BTreeMap<String, MachineDriftReport>, String> {
        self.with_fleet(Access::Read, |fleet| {
            let mut names: BTreeSet<String> = machines.iter().cloned().collect();
            names.extend(fleet.machine_specs.keys().cloned());
            names.extend(fleet.machine_statuses.keys().cloned());
            let mut reports = BTreeMap::new();
            for machine in names {
                let spec = fleet.machine_specs.get(&machine).cloned();
                let status = fleet.machine_statuses.get(&machine).cloned();
                let drift =
                    classify_machine_drift(spec.as_ref(), status.as_ref(), stale_after_ms, now_ms);
                reports.insert(
                    machine.clone(),
                    MachineDriftReport {
                        machine,
                        spec,
                        status,
                        drift,
                    },
                );
            }
            Ok(reports)
        })
    }

    /// Pause a machine for maintenance/deploy after checking validating admission
    /// and every applicable [`FleetDisruptionBudget`].
    ///
    /// # Errors
    /// Returns `fleet_disruption_budget_exceeded`, `fleet_operator_required`,
    /// `fleet_resource_version_conflict`, or a store error.
    #[allow(clippy::too_many_arguments)]
    pub fn fleet_pause_machine(
        &mut self,
        machine: &str,
        reason: String,
        drain_deadline_ms: u64,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(PauseState, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachinePause,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: Some(machine.to_owned()),
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            let state = PauseState::Paused {
                reason,
                since_ms: now_ms,
                drain_deadline_ms,
            };
            fleet
                .machine_pauses
                .insert(machine.to_owned(), state.clone());
            let payload = serde_json::to_string(&state).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                machine.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((state, event.rv))
        })
    }

    /// Resume a machine back into active scheduling, refusing degraded machines.
    ///
    /// # Errors
    /// Returns `fleet_machine_degraded`, `fleet_operator_required`,
    /// `fleet_resource_version_conflict`, or a store error.
    pub fn fleet_resume_machine(
        &mut self,
        machine: &str,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(PauseState, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let drift = classify_machine_drift(
                fleet.machine_specs.get(machine),
                fleet.machine_statuses.get(machine),
                DEFAULT_STATUS_STALE_AFTER_MS,
                now_ms,
            );
            let is_degraded = matches!(drift, MachineDriftState::Degraded { .. });
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineResume,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: is_degraded,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            fleet
                .machine_pauses
                .insert(machine.to_owned(), PauseState::Active);
            let payload = serde_json::to_string(&PauseState::Active).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                machine.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((PauseState::Active, event.rv))
        })
    }

    /// Replace static scheduling taints on one machine.
    ///
    /// # Errors
    /// Returns admission or store diagnostics.
    pub fn fleet_set_machine_taints(
        &mut self,
        machine: &str,
        taints: Vec<MachineTaint>,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(Vec<MachineTaint>, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::MachineTaintUpdate,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            fleet
                .machine_taints
                .insert(machine.to_owned(), taints.clone());
            let payload = serde_json::to_string(&taints).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                machine.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((taints, event.rv))
        })
    }

    /// Replace active [`FleetDisruptionBudget`] policies.
    ///
    /// # Errors
    /// Returns admission or store diagnostics.
    pub fn fleet_set_disruption_budgets(
        &mut self,
        budgets: Vec<FleetDisruptionBudget>,
        expected_resource_version: Option<u64>,
        actor: &str,
        actor_is_operator: bool,
        now_ms: u64,
    ) -> Result<(Vec<FleetDisruptionBudget>, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let admission_req = AdmissionRequest {
                kind: AdmissionMutationKind::DisruptionBudgetUpdate,
                actor: actor.to_owned(),
                expected_resource_version,
                require_operator: true,
                actor_is_operator,
                disruption_candidate: None,
                target_machine_degraded: false,
            };
            let ctx = admission_context(fleet);
            admit_mutation(&admission_req, &ctx).map_err(admission_error)?;
            fleet.disruption_budgets = budgets.clone();
            let payload = serde_json::to_string(&budgets).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                WatchEventKind::Modified,
                WatchResourceKind::DisruptionBudget,
                "disruption_budgets".to_owned(),
                now_ms,
                payload,
            )?;
            Ok((budgets, event.rv))
        })
    }

    /// Read persisted scheduling controls (pauses, taints, disruption budgets).
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_scheduling_state(&mut self) -> Result<FleetSchedulingState, String> {
        self.with_fleet(Access::Read, |fleet| {
            Ok(FleetSchedulingState {
                pauses: fleet.machine_pauses.clone(),
                taints: fleet.machine_taints.clone(),
                disruption_budgets: fleet.disruption_budgets.clone(),
            })
        })
    }

    /// Apply one pure [`FinalizerCommand`] to `attempt_id`'s lifecycle finalizer state
    /// and record the resulting watch event.
    ///
    /// # Errors
    /// Returns a formatted `fleet_finalizer_*` diagnostic or store error.
    pub fn fleet_step_finalizer(
        &mut self,
        attempt_id: &str,
        command: FinalizerCommand,
        now_ms: u64,
    ) -> Result<(FinalizerState, Vec<FinalizerEffect>, u64), String> {
        self.with_fleet_tx(Access::Write, |transaction, fleet| {
            let current = fleet
                .finalizers
                .get(attempt_id)
                .cloned()
                .unwrap_or_default();
            let existed = fleet.finalizers.contains_key(attempt_id);
            let (next, effects) = step_finalizers(&current, command).map_err(finalizer_error)?;
            fleet.finalizers.insert(attempt_id.to_owned(), next.clone());
            let payload = serde_json::to_string(&next).ok();
            let event = record_watch_event(
                transaction,
                fleet,
                if existed {
                    WatchEventKind::Modified
                } else {
                    WatchEventKind::Added
                },
                WatchResourceKind::Finalizer,
                attempt_id.to_owned(),
                now_ms,
                payload,
            )?;
            Ok((next, effects, event.rv))
        })
    }

    /// Read all tracked attempt finalizer states.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_finalizers(&mut self) -> Result<BTreeMap<String, FinalizerState>, String> {
        self.with_fleet(Access::Read, |fleet| Ok(fleet.finalizers.clone()))
    }

    /// The repository and permitted paths of every current, unexpired attempt
    /// in a claimed, executing, candidate-produced or verifying phase.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_attempt_scopes(&mut self, now_ms: u64) -> Result<Vec<AttemptScope>, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, _| {
            Ok(attempt_scopes(&ledgers.work, &ledgers.attempts, now_ms))
        })
    }

    // r[impl kiln.fleet.claims]
    /// Decide one claim command against the fleet claims, the live attempts'
    /// scopes (derived in the same transaction) and the caller's open foreign
    /// swarm claims. A conflict is an `Ok` outcome with no effects.
    ///
    /// # Errors
    /// Returns the claim diagnostic (`fleet_claim_stale`, `fleet_claim_lease`,
    /// ...) or the store diagnostic; nothing is saved then.
    pub fn fleet_claim(
        &mut self,
        command: ClaimCommand,
        now_ms: u64,
        coordinator: &str,
        foreign: &[ForeignClaim],
    ) -> Result<(ClaimOutcome, Vec<ClaimEffect>), String> {
        self.with_fleet_ledgers_tx(Access::Write, |transaction, ledgers, fleet| {
            // Enforce Fleet Disruption Budgets on whole-machine (`<host> system`) claims.
            let whole_machine = match command {
                ClaimCommand::Acquire { ref scope, .. } => {
                    Some(scope).filter(|scope| scope.is_whole_machine())
                }
                ClaimCommand::AcquireSet { ref scopes, .. } => {
                    scopes.iter().find(|scope| scope.is_whole_machine())
                }
                _ => None,
            };
            if let Some(scope) = whole_machine {
                let host = scope.target_text();
                let mut unavailable = unavailable_hosts(fleet, now_ms);
                // Re-claiming a host already paused/unavailable is idempotent;
                // only reject if adding `host` exceeds a budget.
                let ctx = AdmissionContext {
                    head_rv: fleet.watch.head_rv(),
                    budgets: fleet.disruption_budgets.clone(),
                    unavailable_hosts: std::mem::take(&mut unavailable),
                };
                let req = AdmissionRequest {
                    kind: AdmissionMutationKind::ClaimAcquire,
                    actor: coordinator.to_owned(),
                    expected_resource_version: None,
                    require_operator: false,
                    actor_is_operator: true,
                    disruption_candidate: Some(host.to_owned()),
                    target_machine_degraded: false,
                };
                admit_mutation(&req, &ctx).map_err(admission_error)?;
            }
            let attempts = attempt_scopes(&ledgers.work, &ledgers.attempts, now_ms);
            let context = ClaimContext {
                now_ms,
                attempts: &attempts,
                foreign,
                coordinator,
            };
            let (claims, outcome, effects) =
                fleet::decide(&fleet.claims, command, &context).map_err(diagnostic)?;
            fleet.claims = claims;
            record_claim_watch_outcome(transaction, fleet, &outcome, now_ms)?;
            Ok((outcome, effects))
        })
    }

    // r[impl kiln.fleet.mirror]
    /// Claim and release articles still pending, rendered again for posting.
    ///
    /// # Errors
    /// Returns the rendering or store diagnostic.
    pub fn fleet_pending_mirror(&mut self, coordinator: &str) -> Result<Vec<ClaimEffect>, String> {
        self.with_fleet(Access::Read, |fleet| {
            fleet::pending_mirror_effects(&fleet.claims, coordinator).map_err(diagnostic)
        })
    }

    // r[impl kiln.fleet.dispatch] r[impl kiln.implementation.authority.dispatch]
    /// Bind a new `Placing` session for a placed attempt: the durable launch
    /// record every later launch effect of the fleet tick needs.
    ///
    /// After the fence, work and session refusals, the launch's exact
    /// `Dispatch` request (the attempt's reservation effect, plan, machine and
    /// agent kind) is admitted in the same transaction, before the session is
    /// saved; a denial binds nothing.
    ///
    /// # Errors
    /// Refuses an attempt and fence that do not own the current unexpired
    /// claim (`implementation_fence_stale`), a placement whose work is not the
    /// attempt's frozen work, an attempt that already has a live session,
    /// every `session::bind` refusal and the redacted authority denial.
    pub fn fleet_bind_session(
        &mut self,
        placement: Placement,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.bind_session(placement, None, now_ms)
    }

    /// Bind only if the dispatcher still holds the exact reservation it selected.
    pub fn fleet_bind_reserved_session(
        &mut self,
        placement: Placement,
        expected: &EffectId,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.bind_session(placement, Some(expected), now_ms)
    }

    fn bind_session(
        &mut self,
        placement: Placement,
        expected: Option<&EffectId>,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.with_fleet_dispatch(Access::Write, now_ms, |tx, ledgers, fleet, gate| {
            let attempt = ledgers
                .attempts
                .get(&placement.attempt)
                .filter(|attempt| {
                    ledgers
                        .attempts
                        .is_current(&attempt.identity, placement.fence, now_ms)
                })
                .ok_or_else(fence_stale)?;
            let reserved = attempt.dispatch.as_ref().map(|reservation| &reservation.effect_id);
            if expected.is_some() && expected != reserved {
                return Err("fleet_placement_stale: reservation changed before session bind".into());
            }
            let (moved, _) = load::<Option<kiln_core::fleet::placement::MovePlan>>(
                tx, &crate::admission::moved_attempt_row(&placement.attempt),
            )?;
            if let Some(moved) = moved
                && (expected != Some(&moved.new_reservation) || placement.machine != moved.request.destination)
            {
                return Err("fleet_placement_stale: session bind must match the moved reservation and destination".into());
            }
            if attempt.work_identity != placement.work
                || attempt.work_revision != placement.work_revision
            {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_session_bind",
                    "placement.work",
                    "placement work is not the attempt's frozen work",
                )));
            }
            if fleet
                .sessions
                .sessions
                .values()
                .any(|session| session.attempt == placement.attempt && !session.state.is_ended())
            {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_session_bind",
                    "session.attempt",
                    "the attempt already has a live session",
                )));
            }
            let session = FleetSession::placing(placement, now_ms).map_err(diagnostic)?;
            let sessions = fleet::bind(&fleet.sessions, session.clone()).map_err(diagnostic)?;
            authorize_launch(gate, ledgers, attempt, &session)?;
            fleet.sessions = sessions;
            Ok(session)
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Admit a bound session's exact `Dispatch` request again, immediately
    /// before each launch effect: worktree creation and agent start, adopting
    /// an agent found already created after a restart, and the first prompt.
    /// It saves nothing. In the process that bound the session this
    /// revalidates the bind's session; a revoked grant, a stale revocation
    /// view or a replaced fence therefore starts and prompts nothing.
    ///
    /// # Errors
    /// Returns `fleet_session_unknown`, `implementation_fence_stale` or the
    /// redacted authority denial.
    pub fn fleet_authorize_launch(
        &mut self,
        session: &ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        self.with_fleet_dispatch(Access::Read, now_ms, |_, ledgers, fleet, gate| {
            let session = fleet
                .sessions
                .sessions
                .get(session)
                .ok_or_else(|| unknown_session("session"))?;
            let attempt = ledgers
                .attempts
                .get(&session.attempt)
                .filter(|attempt| {
                    ledgers
                        .attempts
                        .is_current(&attempt.identity, session.fence, now_ms)
                })
                .ok_or_else(fence_stale)?;
            authorize_launch(gate, ledgers, attempt, session)
        })
    }

    /// Forget an issued `Place` that could not bind a session.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_clear_placing(&mut self, attempt: &ContentId) -> Result<(), String> {
        self.with_fleet(Access::Write, |fleet| {
            fleet.sessions = fleet::clear_placing(&fleet.sessions, attempt);
            Ok(())
        })
    }

    // r[impl kiln.fleet.dispatch] r[impl kiln.fleet.decisions]
    /// Admit one observation of a session. When the session has ended, its
    /// open decisions close without delivery in the same transaction. When a
    /// fresh observation arrives for a live session, any open
    /// stale-observation decision closes automatically without operator action.
    ///
    /// # Errors
    /// Returns the `session::observe` refusal or the store diagnostic.
    pub fn fleet_observe(
        &mut self,
        session: &ContentId,
        observation: Observation,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        let fresh_observation = matches!(
            observation,
            Observation::Started { .. }
                | Observation::Prompted
                | Observation::Status { .. }
                | Observation::Handoff { .. }
        );
        self.with_fleet(Access::Write, |fleet| {
            fleet.sessions = fleet::observe(&fleet.sessions, session, observation, now_ms)
                .map_err(diagnostic)?;
            let observed = fleet
                .sessions
                .sessions
                .get(session)
                .cloned()
                .ok_or_else(|| unknown_session("session"))?;
            if observed.state.is_ended() {
                let (decisions, _) =
                    fleet::close_for_ended_sessions(&fleet.decisions, &fleet.sessions, now_ms);
                fleet.decisions = decisions;
            } else if fresh_observation {
                let (decisions, _) =
                    fleet::close_stale_for_session(&fleet.decisions, session, now_ms);
                fleet.decisions = decisions;
            }
            Ok(observed)
        })
    }

    // r[impl kiln.fleet.decisions]
    /// Raise an operator decision for a live session.
    ///
    /// # Errors
    /// Refuses an unknown or ended session (an ended session's decision would
    /// close at once without delivery), and every `decision::raise` refusal.
    pub fn fleet_raise_decision(
        &mut self,
        session: &ContentId,
        question: String,
        now_ms: u64,
    ) -> Result<Decision, String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet
                .sessions
                .sessions
                .get(session)
                .ok_or_else(|| unknown_session("session"))?;
            if current.state.is_ended() {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_decision_session",
                    "session",
                    "the session has ended",
                )));
            }
            let (decisions, decision) = fleet::raise(
                &fleet.decisions,
                session,
                &current.attempt,
                &question,
                now_ms,
            )
            .map_err(diagnostic)?;
            fleet.decisions = decisions;
            Ok(decision)
        })
    }

    // r[impl kiln.fleet.decisions]
    /// Record the one answer to a decision and return the prompt that
    /// delivers it. The dispatch tick issues that prompt to the session.
    ///
    /// # Errors
    /// Returns every `decision::answer` refusal, including a non-operator
    /// answerer, or the store diagnostic.
    pub fn fleet_answer_decision(
        &mut self,
        decision: &ContentId,
        text: String,
        by: &str,
        operator: bool,
        now_ms: u64,
    ) -> Result<String, String> {
        self.with_fleet(Access::Write, |fleet| {
            let (decisions, prompt) = fleet::answer(
                &fleet.decisions,
                &fleet::DecisionAnswerInput {
                    identity: decision,
                    text: &text,
                    by,
                    is_operator: operator,
                    now_ms,
                },
            )
            .map_err(diagnostic)?;
            fleet.decisions = decisions;
            Ok(prompt)
        })
    }

    /// One view per attempt that owns its work's current unexpired claim, and
    /// one per attempt a fleet session follows, so the tick sees an ended
    /// attempt as `Terminal`.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_attempt_views(&mut self, now_ms: u64) -> Result<Vec<AttemptView>, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, fleet| {
            Ok(attempt_views(&ledgers.attempts, &fleet.sessions, now_ms))
        })
    }

    /// Ranked ready work that a claim would admit now.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_ready_work(&mut self, now_ms: u64) -> Result<u32, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, _| {
            Ok(ready_work(&ledgers.work, &ledgers.attempts, now_ms))
        })
    }

    // r[impl kiln.fleet.dispatch]
    /// Plan one dispatch tick over a read-only snapshot.
    ///
    /// # Errors
    /// Refuses a policy outside its bounds, or returns the store diagnostic.
    pub fn fleet_plan(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        policy: &FleetPolicy,
    ) -> Result<Vec<FleetEffect>, String> {
        policy.validate().map_err(diagnostic)?;
        self.with_fleet_ledgers(Access::Read, |ledgers, fleet| {
            let views = attempt_views(&ledgers.attempts, &fleet.sessions, now_ms);
            let input = TickInput {
                now_ms,
                ledger: &fleet.sessions,
                attempts: &views,
                free_slots,
                ready_work: ready_work(&ledgers.work, &ledgers.attempts, now_ms),
                decisions: &fleet.decisions,
            };
            Ok(fleet::plan_tick(&input, policy))
        })
    }

    // r[impl kiln.fleet.dispatch]
    /// Record performed effects so the next tick does not repeat them. The
    /// tick input is rebuilt from the current state in this transaction.
    ///
    /// # Errors
    /// Returns the `session::record_issued` refusal or the store diagnostic.
    pub fn fleet_record_issued(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        effects: &[FleetEffect],
    ) -> Result<(), String> {
        self.fleet_record_issued_with_policy(now_ms, free_slots, effects, &FleetPolicy::default())
    }

    // r[impl kiln.fleet.dispatch]
    /// Record performed effects under `policy` so the next tick does not
    /// repeat them and bounded stale-observation extensions follow the
    /// configured policy.
    ///
    /// # Errors
    /// Returns the policy or `session::record_issued_with_policy` refusal, or
    /// the store diagnostic.
    pub fn fleet_record_issued_with_policy(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        effects: &[FleetEffect],
        policy: &FleetPolicy,
    ) -> Result<(), String> {
        policy.validate().map_err(diagnostic)?;
        self.with_fleet_ledgers(Access::Write, |ledgers, fleet| {
            let views = attempt_views(&ledgers.attempts, &fleet.sessions, now_ms);
            let input = TickInput {
                now_ms,
                ledger: &fleet.sessions,
                attempts: &views,
                free_slots,
                ready_work: ready_work(&ledgers.work, &ledgers.attempts, now_ms),
                decisions: &fleet.decisions,
            };
            let sessions =
                fleet::record_issued_with_policy(&input, effects, policy).map_err(diagnostic)?;
            fleet.sessions = sessions;
            Ok(())
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// List all persisted swarm runs in deterministic identity order.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_swarms(&mut self) -> Result<Vec<SwarmRun>, String> {
        self.with_fleet(Access::Read, |fleet| {
            Ok(fleet.swarms.runs.values().cloned().collect())
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Read one swarm run by identity.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_swarm(&mut self, identity: &ContentId) -> Result<Option<SwarmRun>, String> {
        self.with_fleet(Access::Read, |fleet| {
            Ok(fleet.swarms.runs.get(identity).cloned())
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Create and persist a new swarm run.
    ///
    /// # Errors
    /// Returns the swarm configuration/limit diagnostic or store diagnostic.
    pub fn fleet_swarm_create(
        &mut self,
        config: SwarmRunConfig,
        now_ms: u64,
    ) -> Result<SwarmRun, String> {
        self.with_fleet(Access::Write, |fleet| {
            let (swarms, run) =
                fleet::create_swarm_run(&fleet.swarms, config, now_ms).map_err(diagnostic)?;
            fleet.swarms = swarms;
            Ok(run)
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.delegation]
    /// Admit and persist one bounded member spawn inside a swarm run, checked
    /// atomically against the live `FleetClaimRegistry`.
    ///
    /// # Errors
    /// Returns the delegation/conflict diagnostic or store diagnostic.
    pub fn fleet_swarm_spawn(
        &mut self,
        identity: &ContentId,
        requester: Option<&str>,
        request: SpawnMemberRequest,
        now_ms: u64,
    ) -> Result<(SwarmMember, BoardPost), String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, member, post) =
                fleet::admit_spawn(current, requester, request, &fleet.claims, now_ms)
                    .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok((member, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Update one swarm member's state and measured budget draw.
    ///
    /// # Errors
    /// Returns the member/state diagnostic or store diagnostic.
    pub fn fleet_swarm_update_member(
        &mut self,
        identity: &ContentId,
        member: &str,
        state: SwarmMemberState,
        budget_draw_delta: u64,
        now_ms: u64,
    ) -> Result<SwarmMember, String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, member) =
                fleet::update_member_state(current, member, state, budget_draw_delta, now_ms)
                    .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok(member)
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.model]
    /// Append one untrusted board post to a swarm run.
    ///
    /// # Errors
    /// Returns the board diagnostic or store diagnostic.
    #[allow(clippy::too_many_arguments)]
    pub fn fleet_swarm_post(
        &mut self,
        identity: &ContentId,
        sender: &str,
        kind: BoardPostKind,
        mentions: Vec<MentionTarget>,
        body: String,
        in_reply_to: Option<u64>,
        candidate_commit: Option<String>,
        now_ms: u64,
    ) -> Result<BoardPost, String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, post) = fleet::post_to_board(
                current,
                fleet::BoardPostInput {
                    sender: sender.to_owned(),
                    kind,
                    mentions,
                    body,
                    in_reply_to,
                    candidate_commit,
                    now_ms,
                },
            )
            .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok(post)
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Read posts and unread mentions from a swarm run board without mutating state.
    ///
    /// # Errors
    /// Returns `fleet_swarm_unknown`, `fleet_swarm_member_unknown`, or the store diagnostic.
    pub fn fleet_swarm_read_board(
        &mut self,
        identity: &ContentId,
        member: Option<&str>,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: Option<usize>,
    ) -> Result<BoardReadResult, String> {
        self.with_fleet(Access::Read, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let limit = limit.map(|value| u64::try_from(value).unwrap_or(u64::MAX));
            fleet::read_board(current, member, since, seqs, limit).map_err(diagnostic)
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.verdict]
    /// Submit and persist a separated `@verifier` verdict bound to an exact commit.
    ///
    /// # Errors
    /// Returns the verdict diagnostic or store diagnostic.
    pub fn fleet_swarm_verdict(
        &mut self,
        identity: &ContentId,
        verifier: &str,
        author: &str,
        commit: String,
        decision: VerdictDecision,
        now_ms: u64,
    ) -> Result<(VerifierVerdict, VerdictOutcome, BoardPost), String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, verdict, outcome, post) = fleet::submit_verdict(
                current,
                fleet::SubmitVerdictInput {
                    verifier: verifier.to_owned(),
                    author: author.to_owned(),
                    commit,
                    decision,
                    now_ms,
                },
            )
            .map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok((verdict, outcome, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    /// Run deterministic watchdog evaluation (and optionally wake waiting members
    /// and record one auditable `Watchdog` board entry).
    ///
    /// # Errors
    /// Returns `fleet_swarm_unknown`, a board bound diagnostic, or the store diagnostic.
    pub fn fleet_swarm_watchdog(
        &mut self,
        identity: &ContentId,
        apply: bool,
        now_ms: u64,
    ) -> Result<(Vec<WatchdogAction>, Option<BoardPost>), String> {
        let access = if apply { Access::Write } else { Access::Read };
        self.with_fleet(access, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, actions, post) =
                fleet::record_watchdog_pass(current, &fleet.claims, apply, now_ms)
                    .map_err(diagnostic)?;
            if apply && post.is_some() {
                fleet.swarms.runs.insert(identity.clone(), updated);
            }
            Ok((actions, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.watchdog]
    /// Apply quota failover to a `PausedQuota` member, preserving its board
    /// cursor, checkpoint commit, and attempt lineage.
    ///
    /// # Errors
    /// Returns the failover diagnostic or store diagnostic.
    pub fn fleet_swarm_failover(
        &mut self,
        identity: &ContentId,
        request: QuotaFailoverRequest,
        now_ms: u64,
    ) -> Result<(SwarmMember, BoardPost), String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            let (updated, member, post) =
                fleet::apply_quota_failover(current, request, now_ms).map_err(diagnostic)?;
            fleet.swarms.runs.insert(identity.clone(), updated);
            Ok((member, post))
        })
    }

    // r[impl kiln.fleet.swarm.surface]
    /// Compute the deterministic replayable mention graph up to `up_to_seq`.
    ///
    /// # Errors
    /// Returns `fleet_swarm_unknown` or the store diagnostic.
    pub fn fleet_swarm_graph(
        &mut self,
        identity: &ContentId,
        up_to_seq: Option<u64>,
    ) -> Result<MentionGraph, String> {
        self.with_fleet(Access::Read, |fleet| {
            let current = fleet.swarms.runs.get(identity).ok_or_else(unknown_swarm)?;
            Ok(current.mention_graph(up_to_seq))
        })
    }

    fn with_fleet<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_fleet_tx(access, |_, state| apply(state))
    }

    fn with_fleet_tx<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Transaction<'_>, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, access)?;
        let (mut state, version) = load_fleet_with_mode(&transaction, mode)?;
        let before = (access == Access::Write).then(|| state.clone());
        let result = apply(&transaction, &mut state)?;
        finish(transaction, access, version, before.as_ref(), &state, mode)?;
        Ok(result)
    }

    fn with_fleet_ledgers<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Ledgers, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_fleet_ledgers_tx(access, |_, ledgers, state| apply(ledgers, state))
    }

    fn with_fleet_ledgers_tx<T>(
        &mut self,
        access: Access,
        apply: impl FnOnce(&Transaction<'_>, &Ledgers, &mut FleetState) -> Result<T, String>,
    ) -> Result<T, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, access)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (mut state, version) = load_fleet_with_mode(&transaction, mode)?;
        let before = (access == Access::Write).then(|| state.clone());
        let result = apply(&transaction, &Ledgers { work, attempts }, &mut state)?;
        finish(transaction, access, version, before.as_ref(), &state, mode)?;
        Ok(result)
    }

    /// `with_fleet_ledgers` plus a [`DispatchGate`] over the selected
    /// authority and the attempts' recorded launches, read in the same
    /// transaction. An error from `apply`, including an authority denial,
    /// saves nothing.
    fn with_fleet_dispatch<T>(
        &mut self,
        access: Access,
        now_ms: u64,
        apply: impl FnOnce(
            &Transaction<'_>,
            &Ledgers,
            &mut FleetState,
            &mut DispatchGate<'_>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        let mode = self.dual_write_mode;
        let transaction = begin(&mut self.connection, access)?;
        let (work, _) = load::<WorkLedger>(&transaction, WORK_KIND)?;
        let (attempts, _) = load::<AttemptLedger>(&transaction, ATTEMPT_KIND)?;
        let (launches, _) = load::<TransportLaunches>(&transaction, TRANSPORT_LAUNCH_KIND)?;
        let (mut state, version) = load_fleet_with_mode(&transaction, mode)?;
        let before = (access == Access::Write).then(|| state.clone());
        let mut gate = DispatchGate {
            authority: &mut self.authority,
            profile: &self.authority_profile,
            last: &mut self.authority_last,
            launches: &launches,
            now_ms,
        };
        let result = apply(
            &transaction,
            &Ledgers { work, attempts },
            &mut state,
            &mut gate,
        )?;
        finish(transaction, access, version, before.as_ref(), &state, mode)?;
        Ok(result)
    }
}

fn begin(connection: &mut rusqlite::Connection, access: Access) -> Result<Transaction<'_>, String> {
    let behavior = match access {
        Access::Read => TransactionBehavior::Deferred,
        Access::Write => TransactionBehavior::Immediate,
    };
    connection.transaction_with_behavior(behavior).map_err(text)
}

fn finish(
    transaction: Transaction<'_>,
    access: Access,
    version: u64,
    before: Option<&FleetState>,
    state: &FleetState,
    mode: DualWriteMode,
) -> Result<(), String> {
    if access == Access::Write
        && let Some(before) = before
    {
        save_fleet_with_mode(&transaction, version, before, state, mode)?;
    }
    transaction.commit().map_err(text)
}

pub(crate) fn save_fleet_with_mode(
    transaction: &Transaction<'_>,
    version: u64,
    before: &FleetState,
    state: &FleetState,
    mode: DualWriteMode,
) -> Result<(), String> {
    if all_normalized_tables_exist(transaction)? {
        let _ = sync_normalized_fleet_tables_delta(transaction, before, state)?;
    }
    if mode == DualWriteMode::Enabled {
        save(transaction, FLEET_STATE_KIND, version, state)?;
    }
    Ok(())
}

pub(crate) fn load_fleet_with_mode(
    transaction: &Transaction<'_>,
    mode: DualWriteMode,
) -> Result<(FleetState, u64), String> {
    if mode == DualWriteMode::NormalizedOnly
        && all_normalized_tables_exist(transaction)?
        && read_fleet_meta(transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
            == Some(NORMALIZATION_VERSION_V2)
    {
        let normalized = load_normalized_domain_rows(transaction)?;
        let version = load_fleet_version(transaction, mode)?;
        let mut state = FleetState::default();
        if let Some(schema) = read_fleet_meta(transaction, META_KEY_SCHEMA)? {
            if schema != FLEET_STATE_SCHEMA {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_state_schema",
                    "fleet.schema",
                    "fleet state schema is unsupported",
                )));
            }
            state.schema = schema;
        }
        apply_normalized_domain_rows(&mut state, normalized);
        return Ok((state, version));
    }

    let (mut state, legacy_version) = load_fleet(transaction)?;
    if mode == DualWriteMode::NormalizedOnly && all_normalized_tables_exist(transaction)? {
        overlay_normalized_fleet_tables(transaction, &mut state)?;
    }
    let version = if mode == DualWriteMode::NormalizedOnly {
        read_meta_u64(transaction, META_KEY_STATE_VERSION)?.unwrap_or(legacy_version)
    } else {
        legacy_version
    };
    Ok((state, version))
}

fn load_fleet_version(transaction: &Transaction<'_>, mode: DualWriteMode) -> Result<u64, String> {
    if mode == DualWriteMode::NormalizedOnly
        && let Some(version) = read_meta_u64(transaction, META_KEY_STATE_VERSION)?
    {
        return Ok(version);
    }
    let legacy_version = load_version(transaction, FLEET_STATE_KIND)?;
    if legacy_version > 0 {
        return Ok(legacy_version);
    }
    Ok(read_meta_u64(transaction, META_KEY_STATE_VERSION)?.unwrap_or(0))
}

pub(crate) fn auto_migrate_legacy_fleet_if_needed(
    connection: &mut rusqlite::Connection,
) -> Result<(), String> {
    {
        let transaction = begin(connection, Access::Read)?;
        if !all_normalized_tables_exist(&transaction)? {
            transaction.commit().map_err(text)?;
            return Ok(());
        }
        if read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
            == Some(NORMALIZATION_VERSION_V2)
        {
            transaction.commit().map_err(text)?;
            return Ok(());
        }
        let legacy_version = load_version(&transaction, FLEET_STATE_KIND)?;
        transaction.commit().map_err(text)?;
        if legacy_version == 0 {
            return Ok(());
        }
    }

    let transaction = begin(connection, Access::Write)?;
    if !all_normalized_tables_exist(&transaction)?
        || read_fleet_meta(&transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
            == Some(NORMALIZATION_VERSION_V2)
    {
        transaction.commit().map_err(text)?;
        return Ok(());
    }
    let (mut target, legacy_version) = load_fleet(&transaction)?;
    if legacy_version == 0 {
        transaction.commit().map_err(text)?;
        return Ok(());
    }

    if read_fleet_meta(&transaction, META_KEY_SCHEMA)?.is_some() {
        overlay_normalized_fleet_tables(&transaction, &mut target)?;
    }

    let _ = reconcile_normalized_fleet_tables(&transaction, &target)?;
    for event in &target.watch.events {
        let _ = insert_watch_log_row_if_missing(&transaction, event)?;
    }
    if read_meta_u64(&transaction, META_KEY_STATE_VERSION)?.is_none() {
        upsert_fleet_meta(
            &transaction,
            META_KEY_STATE_VERSION,
            &legacy_version.max(1).to_string(),
        )?;
    }
    upsert_fleet_meta(&transaction, META_KEY_MIGRATED_FROM_BLOB, "1")?;
    upsert_fleet_meta(
        &transaction,
        META_KEY_NORMALIZATION_VERSION,
        NORMALIZATION_VERSION_V2,
    )?;
    transaction.commit().map_err(text)?;
    Ok(())
}

fn load_fleet(transaction: &Transaction<'_>) -> Result<(FleetState, u64), String> {
    let (state, version) = load::<FleetState>(transaction, FLEET_STATE_KIND)?;
    if state.schema != FLEET_STATE_SCHEMA {
        return Err(diagnostic(Diagnostic::new(
            "fleet_state_schema",
            "fleet.schema",
            "fleet state schema is unsupported",
        )));
    }
    Ok((state, version))
}

fn unknown_session(field: &str) -> String {
    diagnostic(Diagnostic::new(
        "fleet_session_unknown",
        field,
        "no such fleet session",
    ))
}

fn unknown_swarm() -> String {
    diagnostic(Diagnostic::new(
        "fleet_swarm_unknown",
        "swarm",
        "no such swarm run",
    ))
}

fn fence_stale() -> String {
    diagnostic(Diagnostic::new(
        "implementation_fence_stale",
        "attempt.fence",
        "attempt does not own the current unexpired claim",
    ))
}

/// Admit the exact `Dispatch` request of one session's launch: the
/// attempt's reservation effect and plan, and the session's machine and
/// agent kind, over the attempt's frozen work.
fn authorize_launch(
    gate: &mut DispatchGate<'_>,
    ledgers: &Ledgers,
    attempt: &ImplementationAttempt,
    session: &FleetSession,
) -> Result<(), String> {
    let work = authority_bridge::frozen_work(&ledgers.work, attempt).ok_or_else(|| {
        diagnostic(Diagnostic::new(
            "fleet_session_bind",
            "placement.work",
            "the attempt's frozen work is not retained",
        ))
    })?;
    let plan = attempt
        .dispatch
        .as_ref()
        .map(|dispatch| dispatch.plan.as_str())
        .unwrap_or_default();
    authority_bridge::authorize_dispatch(
        gate,
        work,
        attempt,
        &[plan, session.machine.as_str(), session.kind.as_str()],
    )
}

/// Scopes of every current, unexpired, active attempt.
///
/// Implementation paths are admitted under the implementation path rules,
/// which allow text the fleet scope grammar refuses (whitespace, non-ASCII, a
/// subject over the swarm bound). Such a path cannot be compared by
/// containment, so it is widened to the whole repository rather than dropped:
/// a fleet claim must never be granted inside a live attempt's paths. A
/// repository the fleet grammar refuses is skipped, because no fleet scope can
/// name it and so none can overlap it.
fn attempt_scopes(work: &WorkLedger, attempts: &AttemptLedger, now_ms: u64) -> Vec<AttemptScope> {
    let mut scopes = Vec::new();
    for attempt in attempts
        .attempts()
        .filter(|attempt| attempts.is_current(&attempt.identity, attempt.fence, now_ms))
    {
        let Some(frozen) = authority_bridge::frozen_work(work, attempt) else {
            continue;
        };
        let defaults = [WHOLE_REPOSITORY_PATH]
            .into_iter()
            .filter(|_| frozen.permitted_paths.is_empty());
        for path in frozen
            .permitted_paths
            .iter()
            .map(String::as_str)
            .chain(defaults)
        {
            let Ok(scope) = fleet::parse_scope(&frozen.repository, path)
                .or_else(|_| fleet::parse_scope(&frozen.repository, WHOLE_REPOSITORY_PATH))
            else {
                continue;
            };
            scopes.push(AttemptScope {
                attempt: attempt.identity.clone(),
                scope,
            });
        }
    }
    scopes
}

fn attempt_views(
    attempts: &AttemptLedger,
    sessions: &SessionLedger,
    now_ms: u64,
) -> Vec<AttemptView> {
    attempts
        .attempts()
        .filter_map(|attempt| {
            let followed = sessions.for_attempt(&attempt.identity).is_some();
            if !followed && !attempts.is_current(&attempt.identity, attempt.fence, now_ms) {
                return None;
            }
            let interactive = attempts
                .dispatch_plan(&attempt.identity)
                .is_some_and(|plan| plan.provider_profile.as_str() == INTERACTIVE_PROVIDER_PROFILE);
            Some(AttemptView {
                attempt: attempt.identity.clone(),
                fence: attempt.fence,
                state: AttemptViewState::from_phase(attempt.phase),
                lease_expires_ms: attempt.lease_until_ms,
                held_by_fleet: interactive || followed,
            })
        })
        .collect()
}

/// Count ranked ready work whose claim would be admitted now. Each candidate
/// is probed with the ledger's own claim rule on one scratch copy, so held,
/// budget-exhausted, verified and unreconciled work is excluded exactly as
/// `claim_next` skips it. Candidates are distinct canonical keys, so earlier
/// probes cannot change a later one's outcome.
fn ready_work(work: &WorkLedger, attempts: &AttemptLedger, now_ms: u64) -> u32 {
    let mut probe = attempts.clone();
    let mut ready: u32 = 0;
    for row in work.ranked() {
        let Some(candidate) = work.get(&row.canonical_key) else {
            continue;
        };
        if probe
            .claim(candidate, now_ms, READINESS_PROBE_LEASE_MS)
            .is_ok()
        {
            ready = ready.saturating_add(1);
        }
    }
    ready
}

fn unavailable_hosts(fleet: &FleetState, now_ms: u64) -> BTreeSet<String> {
    let mut unavailable = BTreeSet::new();
    for (host, pause) in &fleet.machine_pauses {
        if matches!(pause, PauseState::Paused { .. }) {
            unavailable.insert(host.clone());
        }
    }
    for claim in fleet.claims.live(now_ms) {
        if claim.scope.is_whole_machine() {
            unavailable.insert(claim.scope.target_text().to_owned());
        }
    }
    unavailable
}

fn admission_context(fleet: &FleetState) -> AdmissionContext {
    let mut unavailable = BTreeSet::new();
    for (host, pause) in &fleet.machine_pauses {
        if matches!(pause, PauseState::Paused { .. }) {
            unavailable.insert(host.clone());
        }
    }
    AdmissionContext {
        head_rv: fleet.watch.head_rv(),
        budgets: fleet.disruption_budgets.clone(),
        unavailable_hosts: unavailable,
    }
}

fn admission_error(rejection: AdmissionRejection) -> String {
    format!("{}: {}", rejection.code, rejection.message)
}

fn spec_error(error: SpecUpdateError) -> String {
    match error {
        SpecUpdateError::GenerationConflict { expected, actual } => {
            format!(
                "fleet_drift_generation_stale: spec generation conflict: expected {expected}, actual {actual}"
            )
        }
        SpecUpdateError::InvalidInput { field, message } => {
            format!("fleet_drift_invalid: {field}: {message}")
        }
    }
}

fn finalizer_error(error: FinalizerError) -> String {
    match error {
        FinalizerError::InvalidPhaseForAttach
        | FinalizerError::InvalidPhaseForComplete
        | FinalizerError::InvalidPhaseForFailAttempt
        | FinalizerError::InvalidPhaseForForceClear => {
            format!("fleet_finalizer_phase: {error}")
        }
        FinalizerError::FinalizerNotPending { .. } => {
            format!("fleet_finalizer_not_pending: {error}")
        }
        FinalizerError::InvalidErrorMessage
        | FinalizerError::InvalidForceClearOperator
        | FinalizerError::InvalidForceClearReason => {
            format!("fleet_finalizer_invalid: {error}")
        }
    }
}

fn encode_watch_kind(kind: WatchEventKind) -> Result<String, String> {
    match serde_json::to_value(kind).map_err(text)? {
        serde_json::Value::String(value) => Ok(value),
        other => Err(format!("unexpected serialized watch kind: {other}")),
    }
}

fn decode_watch_kind(raw: &str) -> Result<WatchEventKind, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

fn encode_watch_resource(resource: WatchResourceKind) -> Result<String, String> {
    match serde_json::to_value(resource).map_err(text)? {
        serde_json::Value::String(value) => Ok(value),
        other => Err(format!("unexpected serialized watch resource: {other}")),
    }
}

fn decode_watch_resource(raw: &str) -> Result<WatchResourceKind, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned())).map_err(text)
}

fn append_watch_log_row(transaction: &Transaction<'_>, event: &WatchEvent) -> Result<(), String> {
    let rv = u64_to_i64(event.rv)?;
    let observed_ms = u64_to_i64(event.observed_ms)?;
    let kind = encode_watch_kind(event.kind)?;
    let resource = encode_watch_resource(event.resource)?;
    transaction
        .execute(
            "INSERT OR REPLACE INTO fleet_watch_log (rv, kind, resource, key, observed_ms, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                rv,
                kind,
                resource,
                event.key,
                observed_ms,
                event.payload_json
            ],
        )
        .map_err(text)?;
    let has_meta = table_exists(transaction, "fleet_meta")?;
    if has_meta {
        let current_head = read_meta_u64(transaction, META_KEY_HEAD_RV)?.unwrap_or(0);
        if event.rv > current_head {
            upsert_fleet_meta(transaction, META_KEY_HEAD_RV, &event.rv.to_string())?;
        }
    }
    if event.rv > MAX_DURABLE_WATCH_LOG_ROWS {
        let prune_through_u64 = event.rv.saturating_sub(MAX_DURABLE_WATCH_LOG_ROWS);
        let prune_through = u64_to_i64(prune_through_u64)?;
        transaction
            .execute(
                "DELETE FROM fleet_watch_log WHERE rv <= ?1",
                rusqlite::params![prune_through],
            )
            .map_err(text)?;
        if has_meta {
            let min_rv: Option<i64> = transaction
                .query_row("SELECT MIN(rv) FROM fleet_watch_log", [], |row| row.get(0))
                .map_err(text)?;
            let oldest_retained = match min_rv {
                Some(rv) => i64_to_u64(rv)?,
                None => prune_through_u64.saturating_add(1),
            };
            upsert_fleet_meta(
                transaction,
                META_KEY_OLDEST_RETAINED_RV,
                &oldest_retained.to_string(),
            )?;
        }
    }
    Ok(())
}

fn insert_watch_log_row_if_missing(
    transaction: &Transaction<'_>,
    event: &WatchEvent,
) -> Result<bool, String> {
    let rv = u64_to_i64(event.rv)?;
    let observed_ms = u64_to_i64(event.observed_ms)?;
    let kind = encode_watch_kind(event.kind)?;
    let resource = encode_watch_resource(event.resource)?;
    let changed = transaction
        .execute(
            "INSERT OR IGNORE INTO fleet_watch_log (rv, kind, resource, key, observed_ms, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                rv,
                kind,
                resource,
                event.key,
                observed_ms,
                event.payload_json
            ],
        )
        .map_err(text)?;
    Ok(changed > 0)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct NormalizedSyncCounts {
    claims: usize,
    sessions: usize,
    decisions: usize,
    swarms: usize,
    disruption_budgets: usize,
    machine_specs: usize,
    machine_statuses: usize,
    pauses: usize,
    taints: usize,
    finalizers: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct SwarmRunHeader {
    identity: ContentId,
    config: SwarmRunConfig,
    budget: SwarmBudget,
    phase: SwarmRunPhase,
    board_next_seq: u64,
    verdicts: Vec<VerifierVerdict>,
    repair_round: u32,
    approved_commit: Option<String>,
    escalation_reason: Option<String>,
    created_ms: u64,
    updated_ms: u64,
}

impl SwarmRunHeader {
    fn from_run(run: &SwarmRun) -> Self {
        Self {
            identity: run.identity.clone(),
            config: run.config.clone(),
            budget: run.budget,
            phase: run.phase,
            board_next_seq: run.board.next_seq,
            verdicts: run.verdicts.clone(),
            repair_round: run.repair_round,
            approved_commit: run.approved_commit.clone(),
            escalation_reason: run.escalation_reason.clone(),
            created_ms: run.created_ms,
            updated_ms: run.updated_ms,
        }
    }
}

fn table_exists(transaction: &Transaction<'_>, name: &str) -> Result<bool, String> {
    match transaction.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        rusqlite::params![name],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(_) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(error) => Err(text(error)),
    }
}

fn all_normalized_tables_exist(transaction: &Transaction<'_>) -> Result<bool, String> {
    for table in NORMALIZED_FLEET_TABLES {
        if !table_exists(transaction, table)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn ensure_normalized_tables_exist(transaction: &Transaction<'_>) -> Result<(), String> {
    for table in NORMALIZED_FLEET_TABLES {
        if !table_exists(transaction, table)? {
            return Err(format!(
                "fleet_normalized_schema: normalized table `{table}` does not exist"
            ));
        }
    }
    Ok(())
}

fn upsert_fleet_meta(transaction: &Transaction<'_>, key: &str, value: &str) -> Result<(), String> {
    transaction
        .execute(
            "INSERT INTO fleet_meta (meta_key, meta_value) VALUES (?1, ?2)
             ON CONFLICT(meta_key) DO UPDATE SET meta_value = excluded.meta_value",
            rusqlite::params![key, value],
        )
        .map_err(text)?;
    Ok(())
}

fn upsert_fleet_meta_if_changed(
    transaction: &Transaction<'_>,
    key: &str,
    value: &str,
) -> Result<bool, String> {
    if read_fleet_meta(transaction, key)?.as_deref() == Some(value) {
        return Ok(false);
    }
    upsert_fleet_meta(transaction, key, value)?;
    Ok(true)
}

fn read_fleet_meta(transaction: &Transaction<'_>, key: &str) -> Result<Option<String>, String> {
    if !table_exists(transaction, "fleet_meta")? {
        return Ok(None);
    }
    match transaction.query_row(
        "SELECT meta_value FROM fleet_meta WHERE meta_key = ?1",
        rusqlite::params![key],
        |row| row.get::<_, String>(0),
    ) {
        Ok(value) => Ok(Some(value)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(text(error)),
    }
}

fn read_meta_u64(transaction: &Transaction<'_>, key: &str) -> Result<Option<u64>, String> {
    let Some(raw) = read_fleet_meta(transaction, key)? else {
        return Ok(None);
    };
    let parsed = raw
        .parse::<u64>()
        .map_err(|error| format!("fleet_meta.{key}: invalid integer `{raw}`: {error}"))?;
    Ok(Some(parsed))
}

const fn claim_state_tag(state: &ClaimState) -> &'static str {
    match state {
        ClaimState::Open => "open",
        ClaimState::Released { .. } => "released",
        ClaimState::Expired { .. } => "expired",
    }
}

const fn resource_lease_state_tag(state: &ResourceLeaseState) -> &'static str {
    match state {
        ResourceLeaseState::Open => "open",
        ResourceLeaseState::Released { .. } => "released",
        ResourceLeaseState::Expired { .. } => "expired",
    }
}

const fn session_state_tag(state: &SessionState) -> &'static str {
    match state {
        SessionState::Placing => "placing",
        SessionState::Starting => "starting",
        SessionState::Prompted => "prompted",
        SessionState::Working => "working",
        SessionState::Blocked { .. } => "blocked",
        SessionState::Ready { .. } => "ready",
        SessionState::HandoffReceived { .. } => "handoff_received",
        SessionState::Captured => "captured",
        SessionState::Failed { .. } => "failed",
        SessionState::Cancelled { .. } => "cancelled",
    }
}

const fn swarm_phase_tag(phase: SwarmRunPhase) -> &'static str {
    match phase {
        SwarmRunPhase::Active => "active",
        SwarmRunPhase::ReadyForPublication => "ready_for_publication",
        SwarmRunPhase::Escalated => "escalated",
        SwarmRunPhase::Completed => "completed",
        SwarmRunPhase::Cancelled => "cancelled",
    }
}

const fn taint_effect_tag(effect: TaintEffect) -> &'static str {
    match effect {
        TaintEffect::NoSchedule => "NoSchedule",
        TaintEffect::PreferNoSchedule => "PreferNoSchedule",
        TaintEffect::NoExecute => "NoExecute",
    }
}

const fn finalizer_phase_tag(phase: &AttemptLifecyclePhase) -> &'static str {
    match phase {
        AttemptLifecyclePhase::Running => "running",
        AttemptLifecyclePhase::Terminating { .. } => "terminating",
        AttemptLifecyclePhase::FinalizerStuck { .. } => "finalizer_stuck",
        AttemptLifecyclePhase::Terminal { .. } => "terminal",
    }
}

fn finalizer_index_fields(state: &FinalizerState) -> (String, i64, i64) {
    let status = finalizer_phase_tag(&state.phase).to_owned();
    let total_attempts: u32 = state
        .attempts
        .values()
        .copied()
        .fold(0_u32, u32::saturating_add);
    let max_attempts = state.attempts.values().copied().max().unwrap_or(0);
    let next_retry_u64 = match state.phase {
        AttemptLifecyclePhase::Terminating { started_ms, .. } if !state.pending.is_empty() => {
            if max_attempts == 0 {
                started_ms
            } else {
                started_ms.saturating_add(retry_delay_ms(max_attempts))
            }
        }
        _ => 0,
    };
    let attempt_count = i64::from(total_attempts);
    let next_retry_ms = i64::try_from(next_retry_u64).unwrap_or(i64::MAX);
    (status, attempt_count, next_retry_ms)
}

fn check_normalized_bound(table: &str, count: usize) -> Result<(), String> {
    if count > MAX_NORMALIZED_TABLE_ROWS {
        return Err(format!(
            "fleet_normalized_bound: {table} row count {count} exceeds limit {MAX_NORMALIZED_TABLE_ROWS}"
        ));
    }
    Ok(())
}

fn diff_map_delta<K: Ord, V: PartialEq>(
    before: &BTreeMap<K, V>,
    after: &BTreeMap<K, V>,
    force_keys: Option<&BTreeSet<K>>,
    mut delete_one: impl FnMut(&K) -> Result<(), String>,
    mut upsert_one: impl FnMut(&K, &V) -> Result<(), String>,
) -> Result<bool, String> {
    let mut changed = false;
    for key in before.keys() {
        if !after.contains_key(key) {
            delete_one(key)?;
            changed = true;
        }
    }
    for (key, value) in after {
        let forced = force_keys.is_some_and(|keys| keys.contains(key));
        if forced || before.get(key) != Some(value) {
            upsert_one(key, value)?;
            changed = true;
        }
    }
    Ok(changed)
}

#[derive(Default)]
struct CorruptedKeys {
    claims: BTreeSet<ContentId>,
    claim_waiters: BTreeSet<usize>,
    resource_leases: BTreeSet<ContentId>,
    sessions: BTreeSet<ContentId>,
    decisions: BTreeSet<ContentId>,
    swarms: BTreeSet<ContentId>,
    swarm_members: BTreeSet<(ContentId, String)>,
    swarm_posts: BTreeSet<(ContentId, u64)>,
    machine_specs: BTreeSet<String>,
    machine_statuses: BTreeSet<String>,
    machine_pauses: BTreeSet<String>,
    taint_hosts: BTreeSet<String>,
    disruption_budgets: BTreeSet<usize>,
    finalizers: BTreeSet<String>,
}

// r[impl kiln.storage.normalized_tables] r[impl kiln.storage.fleet_full_normalization]
// r[impl kiln.storage.fleet_row_delta]
fn sync_normalized_fleet_tables_delta(
    transaction: &Transaction<'_>,
    before: &FleetState,
    after: &FleetState,
) -> Result<NormalizedSyncCounts, String> {
    sync_normalized_fleet_tables_with_corrupted(transaction, before, after, None)
}

fn reconcile_normalized_fleet_tables(
    transaction: &Transaction<'_>,
    target: &FleetState,
) -> Result<NormalizedSyncCounts, String> {
    let mut normalized = load_normalized_domain_rows(transaction)?;
    let corrupted = std::mem::take(&mut normalized.corrupted);
    let mut current = FleetState::default();
    apply_normalized_domain_rows(&mut current, normalized);
    sync_normalized_fleet_tables_with_corrupted(transaction, &current, target, Some(&corrupted))
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
struct TaintRowKey {
    key: String,
    effect: &'static str,
    value: String,
    ordinal: i64,
}

fn taint_row_key(ordinal: usize, taint: &MachineTaint) -> Result<TaintRowKey, String> {
    Ok(TaintRowKey {
        key: taint.key.clone(),
        effect: taint_effect_tag(taint.effect),
        value: taint.value.clone(),
        ordinal: i64::try_from(ordinal).map_err(text)?,
    })
}

fn sync_taints_delta(
    transaction: &Transaction<'_>,
    before: &BTreeMap<String, Vec<MachineTaint>>,
    after: &BTreeMap<String, Vec<MachineTaint>>,
    forced_hosts: Option<&BTreeSet<String>>,
) -> Result<bool, String> {
    let mut hosts: BTreeSet<&String> = before.keys().collect();
    hosts.extend(after.keys());
    let mut changed = false;

    for host in hosts {
        let prev = before.get(host).map(Vec::as_slice).unwrap_or(&[]);
        let next = after.get(host).map(Vec::as_slice).unwrap_or(&[]);
        let forced = forced_hosts.is_some_and(|set| set.contains(host));
        if !forced && prev == next {
            continue;
        }
        changed = true;

        if forced {
            transaction
                .execute(
                    "DELETE FROM fleet_taints WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            if !next.is_empty() {
                let mut stmt = transaction
                    .prepare(
                        "INSERT INTO fleet_taints (
                            host, taint_key, taint_effect, taint_value, ordinal, payload_json
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )
                    .map_err(text)?;
                for (ordinal, taint) in next.iter().enumerate() {
                    let row_key = taint_row_key(ordinal, taint)?;
                    let payload_json = serde_json::to_string(taint).map_err(text)?;
                    stmt.execute(rusqlite::params![
                        host,
                        row_key.key,
                        row_key.effect,
                        row_key.value,
                        row_key.ordinal,
                        payload_json,
                    ])
                    .map_err(text)?;
                }
            }
            continue;
        }

        let mut prev_keys = BTreeSet::new();
        for (ordinal, taint) in prev.iter().enumerate() {
            prev_keys.insert(taint_row_key(ordinal, taint)?);
        }
        let mut next_entries = Vec::with_capacity(next.len());
        let mut next_keys = BTreeSet::new();
        for (ordinal, taint) in next.iter().enumerate() {
            let row_key = taint_row_key(ordinal, taint)?;
            next_keys.insert(row_key.clone());
            next_entries.push((row_key, taint));
        }

        for old_key in prev_keys.difference(&next_keys) {
            transaction
                .execute(
                    "DELETE FROM fleet_taints
                     WHERE host = ?1 AND taint_key = ?2 AND taint_effect = ?3
                       AND taint_value = ?4 AND ordinal = ?5",
                    rusqlite::params![
                        host,
                        old_key.key,
                        old_key.effect,
                        old_key.value,
                        old_key.ordinal,
                    ],
                )
                .map_err(text)?;
        }

        let mut insert_stmt: Option<rusqlite::Statement<'_>> = None;
        for (row_key, taint) in next_entries {
            if prev_keys.contains(&row_key) {
                continue;
            }
            if insert_stmt.is_none() {
                insert_stmt = Some(
                    transaction
                        .prepare(
                            "INSERT INTO fleet_taints (
                                host, taint_key, taint_effect, taint_value, ordinal, payload_json
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                             ON CONFLICT(host, taint_key, taint_effect, taint_value, ordinal)
                             DO UPDATE SET payload_json = excluded.payload_json",
                        )
                        .map_err(text)?,
                );
            }
            if let Some(stmt) = insert_stmt.as_mut() {
                let payload_json = serde_json::to_string(taint).map_err(text)?;
                stmt.execute(rusqlite::params![
                    host,
                    row_key.key,
                    row_key.effect,
                    row_key.value,
                    row_key.ordinal,
                    payload_json,
                ])
                .map_err(text)?;
            }
        }
    }
    Ok(changed)
}

fn sync_swarms_delta(
    transaction: &Transaction<'_>,
    before: &BTreeMap<ContentId, SwarmRun>,
    after: &BTreeMap<ContentId, SwarmRun>,
    corrupted: Option<&CorruptedKeys>,
) -> Result<bool, String> {
    let mut changed = false;

    for swarm_id in before.keys() {
        if !after.contains_key(swarm_id) {
            let id_str = swarm_id.as_str();
            transaction
                .execute(
                    "DELETE FROM fleet_swarm_posts WHERE swarm_id = ?1",
                    rusqlite::params![id_str],
                )
                .map_err(text)?;
            transaction
                .execute(
                    "DELETE FROM fleet_swarm_members WHERE swarm_id = ?1",
                    rusqlite::params![id_str],
                )
                .map_err(text)?;
            transaction
                .execute(
                    "DELETE FROM fleet_swarms WHERE swarm_id = ?1",
                    rusqlite::params![id_str],
                )
                .map_err(text)?;
            changed = true;
        }
    }

    for (swarm_id, next_run) in after {
        let prev_opt = before.get(swarm_id);
        let forced_header = corrupted.is_some_and(|c| c.swarms.contains(swarm_id));
        let forced_members = corrupted
            .map(|c| {
                c.swarm_members
                    .iter()
                    .filter(|(id, _)| id == swarm_id)
                    .map(|(_, name)| name.clone())
                    .collect::<BTreeSet<String>>()
            })
            .filter(|set| !set.is_empty());
        let forced_posts = corrupted
            .map(|c| {
                c.swarm_posts
                    .iter()
                    .filter(|(id, _)| id == swarm_id)
                    .map(|(_, seq)| *seq)
                    .collect::<BTreeSet<u64>>()
            })
            .filter(|set| !set.is_empty());

        if !forced_header
            && forced_members.is_none()
            && forced_posts.is_none()
            && prev_opt == Some(next_run)
        {
            continue;
        }

        let next_header = SwarmRunHeader::from_run(next_run);
        let header_changed = forced_header
            || prev_opt.is_none_or(|prev| SwarmRunHeader::from_run(prev) != next_header);
        if header_changed {
            let payload_json = serde_json::to_string(&next_header).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_swarms (
                        swarm_id, phase, repair_round, board_next_seq, created_ms, updated_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(swarm_id) DO UPDATE SET
                        phase = excluded.phase,
                        repair_round = excluded.repair_round,
                        board_next_seq = excluded.board_next_seq,
                        created_ms = excluded.created_ms,
                        updated_ms = excluded.updated_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        swarm_id.as_str(),
                        swarm_phase_tag(next_run.phase),
                        i64::from(next_run.repair_round),
                        u64_to_i64(next_run.board.next_seq)?,
                        u64_to_i64(next_run.created_ms)?,
                        u64_to_i64(next_run.updated_ms)?,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            changed = true;
        }

        let empty_members = BTreeMap::new();
        let prev_members = prev_opt.map_or(&empty_members, |prev| &prev.members);
        if diff_map_delta(
            prev_members,
            &next_run.members,
            forced_members.as_ref(),
            |member_name| {
                transaction
                    .execute(
                        "DELETE FROM fleet_swarm_members WHERE swarm_id = ?1 AND member_name = ?2",
                        rusqlite::params![swarm_id.as_str(), member_name],
                    )
                    .map_err(text)?;
                Ok(())
            },
            |member_name, member| {
                let payload_json = serde_json::to_string(member).map_err(text)?;
                transaction
                    .execute(
                        "INSERT INTO fleet_swarm_members (
                            swarm_id, member_name, role, state_label, last_read_seq, observed_ms, payload_json
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT(swarm_id, member_name) DO UPDATE SET
                            role = excluded.role,
                            state_label = excluded.state_label,
                            last_read_seq = excluded.last_read_seq,
                            observed_ms = excluded.observed_ms,
                            payload_json = excluded.payload_json",
                        rusqlite::params![
                            swarm_id.as_str(),
                            member_name,
                            member.role.as_str(),
                            member.state.label(),
                            u64_to_i64(member.last_read_seq)?,
                            u64_to_i64(member.observed_ms)?,
                            payload_json,
                        ],
                    )
                    .map_err(text)?;
                Ok(())
            },
        )? {
            changed = true;
        }

        let prev_posts_slice = prev_opt.map_or(&[][..], |prev| prev.board.posts.as_slice());
        let next_posts_slice = next_run.board.posts.as_slice();
        if forced_posts.is_some() || prev_posts_slice != next_posts_slice {
            let prev_posts_map: BTreeMap<u64, &BoardPost> =
                prev_posts_slice.iter().map(|p| (p.seq, p)).collect();
            let next_posts_map: BTreeMap<u64, &BoardPost> =
                next_posts_slice.iter().map(|p| (p.seq, p)).collect();
            if diff_map_delta(
                &prev_posts_map,
                &next_posts_map,
                forced_posts.as_ref(),
                |seq| {
                    transaction
                        .execute(
                            "DELETE FROM fleet_swarm_posts WHERE swarm_id = ?1 AND seq = ?2",
                            rusqlite::params![swarm_id.as_str(), u64_to_i64(*seq)?],
                        )
                        .map_err(text)?;
                    Ok(())
                },
                |seq, post| {
                    let payload_json = serde_json::to_string(post).map_err(text)?;
                    transaction
                        .execute(
                            "INSERT INTO fleet_swarm_posts (
                                swarm_id, seq, sender, kind, posted_ms, payload_json
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                             ON CONFLICT(swarm_id, seq) DO UPDATE SET
                                sender = excluded.sender,
                                kind = excluded.kind,
                                posted_ms = excluded.posted_ms,
                                payload_json = excluded.payload_json",
                            rusqlite::params![
                                swarm_id.as_str(),
                                u64_to_i64(*seq)?,
                                post.sender,
                                post.kind.as_str(),
                                u64_to_i64(post.posted_ms)?,
                                payload_json,
                            ],
                        )
                        .map_err(text)?;
                    Ok(())
                },
            )? {
                changed = true;
            }
        }
    }

    Ok(changed)
}

fn sync_disruption_budgets_delta(
    transaction: &Transaction<'_>,
    before: &[FleetDisruptionBudget],
    after: &[FleetDisruptionBudget],
    forced_ordinals: Option<&BTreeSet<usize>>,
) -> Result<bool, String> {
    let mut changed = false;
    if after.len() < before.len() {
        let cutoff = i64::try_from(after.len()).map_err(text)?;
        let deleted = transaction
            .execute(
                "DELETE FROM fleet_disruption_budgets WHERE ordinal >= ?1",
                rusqlite::params![cutoff],
            )
            .map_err(text)?;
        if deleted > 0 {
            changed = true;
        }
    }
    for (ordinal, budget) in after.iter().enumerate() {
        let forced = forced_ordinals.is_some_and(|set| set.contains(&ordinal));
        if !forced && before.get(ordinal) == Some(budget) {
            continue;
        }
        let payload_json = serde_json::to_string(budget).map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_disruption_budgets (
                    ordinal, budget_name, max_unavailable, payload_json
                 ) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(ordinal) DO UPDATE SET
                    budget_name = excluded.budget_name,
                    max_unavailable = excluded.max_unavailable,
                    payload_json = excluded.payload_json",
                rusqlite::params![
                    i64::try_from(ordinal).map_err(text)?,
                    budget.name,
                    i64::try_from(budget.max_unavailable).map_err(text)?,
                    payload_json,
                ],
            )
            .map_err(text)?;
        changed = true;
    }
    Ok(changed)
}

fn sync_claim_waiters_delta(
    transaction: &Transaction<'_>,
    before: &[ClaimWaiter],
    after: &[ClaimWaiter],
    forced_ordinals: Option<&BTreeSet<usize>>,
) -> Result<bool, String> {
    let mut changed = false;
    if after.len() < before.len() {
        let cutoff = i64::try_from(after.len()).map_err(text)?;
        let deleted = transaction
            .execute(
                "DELETE FROM fleet_claim_waiters WHERE ordinal >= ?1",
                rusqlite::params![cutoff],
            )
            .map_err(text)?;
        if deleted > 0 {
            changed = true;
        }
    }
    for (ordinal, waiter) in after.iter().enumerate() {
        let forced = forced_ordinals.is_some_and(|set| set.contains(&ordinal));
        if !forced && before.get(ordinal) == Some(waiter) {
            continue;
        }
        let payload_json = serde_json::to_string(waiter).map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_claim_waiters (
                    ordinal, waiter_id, claim_id, requested_at_ms, auto_carve_at_ms, payload_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(ordinal) DO UPDATE SET
                    waiter_id = excluded.waiter_id,
                    claim_id = excluded.claim_id,
                    requested_at_ms = excluded.requested_at_ms,
                    auto_carve_at_ms = excluded.auto_carve_at_ms,
                    payload_json = excluded.payload_json",
                rusqlite::params![
                    i64::try_from(ordinal).map_err(text)?,
                    waiter.id.as_str(),
                    waiter.claim_identity.as_str(),
                    u64_to_i64(waiter.requested_at_ms)?,
                    u64_to_i64(waiter.auto_carve_at_ms)?,
                    payload_json,
                ],
            )
            .map_err(text)?;
        changed = true;
    }
    Ok(changed)
}

fn sync_normalized_fleet_tables_with_corrupted(
    transaction: &Transaction<'_>,
    before: &FleetState,
    after: &FleetState,
    corrupted: Option<&CorruptedKeys>,
) -> Result<NormalizedSyncCounts, String> {
    let total_taints: usize = after.machine_taints.values().map(Vec::len).sum();
    let total_swarm_members: usize = after.swarms.runs.values().map(|r| r.members.len()).sum();
    let total_swarm_posts: usize = after.swarms.runs.values().map(|r| r.board.posts.len()).sum();
    check_normalized_bound("fleet_claims", after.claims.claims.len())?;
    check_normalized_bound("fleet_claim_waiters", after.claims.waiters.len())?;
    check_normalized_bound("fleet_resource_leases", after.claims.resource_leases.len())?;
    check_normalized_bound("fleet_sessions", after.sessions.sessions.len())?;
    check_normalized_bound("fleet_session_placing", after.sessions.placing.len())?;
    check_normalized_bound("fleet_decisions", after.decisions.decisions.len())?;
    check_normalized_bound("fleet_swarms", after.swarms.runs.len())?;
    check_normalized_bound("fleet_swarm_members", total_swarm_members)?;
    check_normalized_bound("fleet_swarm_posts", total_swarm_posts)?;
    check_normalized_bound("fleet_machine_specs", after.machine_specs.len())?;
    check_normalized_bound("fleet_machine_statuses", after.machine_statuses.len())?;
    check_normalized_bound("fleet_pauses", after.machine_pauses.len())?;
    check_normalized_bound("fleet_taints", total_taints)?;
    check_normalized_bound("fleet_disruption_budgets", after.disruption_budgets.len())?;
    check_normalized_bound("fleet_finalizers", after.finalizers.len())?;

    let mut any_changed = false;

    if diff_map_delta(
        &before.claims.claims,
        &after.claims.claims,
        corrupted.map(|c| &c.claims),
        |claim_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_claims WHERE claim_id = ?1",
                    rusqlite::params![claim_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |claim_id, claim| {
            let payload_json = serde_json::to_string(claim).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_claims (
                        claim_id, target, scope_path, state, fence, expires_ms, holder_tool, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(claim_id) DO UPDATE SET
                        target = excluded.target,
                        scope_path = excluded.scope_path,
                        state = excluded.state,
                        fence = excluded.fence,
                        expires_ms = excluded.expires_ms,
                        holder_tool = excluded.holder_tool,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        claim_id.as_str(),
                        claim.scope.target_text(),
                        claim.scope.path_text(),
                        claim_state_tag(&claim.state),
                        u64_to_i64(claim.fence)?,
                        u64_to_i64(claim.expires_ms)?,
                        claim.holder.tool,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if sync_claim_waiters_delta(
        transaction,
        &before.claims.waiters,
        &after.claims.waiters,
        corrupted.map(|c| &c.claim_waiters),
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.claims.resource_leases,
        &after.claims.resource_leases,
        corrupted.map(|c| &c.resource_leases),
        |lease_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_resource_leases WHERE lease_id = ?1",
                    rusqlite::params![lease_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |lease_id, lease| {
            let payload_json = serde_json::to_string(lease).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_resource_leases (
                        lease_id, state, fence, expires_ms, holder_tool, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(lease_id) DO UPDATE SET
                        state = excluded.state,
                        fence = excluded.fence,
                        expires_ms = excluded.expires_ms,
                        holder_tool = excluded.holder_tool,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        lease_id.as_str(),
                        resource_lease_state_tag(&lease.state),
                        u64_to_i64(lease.fence)?,
                        u64_to_i64(lease.expires_ms)?,
                        lease.holder.tool,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.sessions.sessions,
        &after.sessions.sessions,
        corrupted.map(|c| &c.sessions),
        |session_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_sessions WHERE session_id = ?1",
                    rusqlite::params![session_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |session_id, session| {
            let payload_json = serde_json::to_string(session).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_sessions (
                        session_id, attempt_id, fence, work_id, machine, kind, state_tag, ended, observed_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(session_id) DO UPDATE SET
                        attempt_id = excluded.attempt_id,
                        fence = excluded.fence,
                        work_id = excluded.work_id,
                        machine = excluded.machine,
                        kind = excluded.kind,
                        state_tag = excluded.state_tag,
                        ended = excluded.ended,
                        observed_ms = excluded.observed_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        session_id.as_str(),
                        session.attempt.as_str(),
                        u64_to_i64(session.fence)?,
                        session.work.as_str(),
                        session.machine,
                        session.kind,
                        session_state_tag(&session.state),
                        i64::from(session.state.is_ended()),
                        u64_to_i64(session.observed_ms)?,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.sessions.placing,
        &after.sessions.placing,
        None,
        |attempt_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_session_placing WHERE attempt_id = ?1",
                    rusqlite::params![attempt_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |attempt_id, fence| {
            transaction
                .execute(
                    "INSERT INTO fleet_session_placing (attempt_id, fence)
                     VALUES (?1, ?2)
                     ON CONFLICT(attempt_id) DO UPDATE SET fence = excluded.fence",
                    rusqlite::params![attempt_id.as_str(), u64_to_i64(*fence)?],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.decisions.decisions,
        &after.decisions.decisions,
        corrupted.map(|c| &c.decisions),
        |decision_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_decisions WHERE decision_id = ?1",
                    rusqlite::params![decision_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |decision_id, decision| {
            let payload_json = serde_json::to_string(decision).map_err(text)?;
            let closed_ms = decision.closed_ms.map(u64_to_i64).transpose()?;
            transaction
                .execute(
                    "INSERT INTO fleet_decisions (
                        decision_id, session_id, attempt_id, is_open, raised_ms, closed_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(decision_id) DO UPDATE SET
                        session_id = excluded.session_id,
                        attempt_id = excluded.attempt_id,
                        is_open = excluded.is_open,
                        raised_ms = excluded.raised_ms,
                        closed_ms = excluded.closed_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        decision_id.as_str(),
                        decision.session.as_str(),
                        decision.attempt.as_str(),
                        i64::from(decision.is_open()),
                        u64_to_i64(decision.raised_ms)?,
                        closed_ms,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if sync_swarms_delta(transaction, &before.swarms.runs, &after.swarms.runs, corrupted)? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.machine_specs,
        &after.machine_specs,
        corrupted.map(|c| &c.machine_specs),
        |host| {
            transaction
                .execute(
                    "DELETE FROM fleet_machine_specs WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            Ok(())
        },
        |host, spec| {
            let payload_json = serde_json::to_string(spec).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_machine_specs (
                        host, spec_generation, target_rev, payload_json
                     ) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(host) DO UPDATE SET
                        spec_generation = excluded.spec_generation,
                        target_rev = excluded.target_rev,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        host,
                        u64_to_i64(spec.spec_generation)?,
                        spec.target_rev,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.machine_statuses,
        &after.machine_statuses,
        corrupted.map(|c| &c.machine_statuses),
        |host| {
            transaction
                .execute(
                    "DELETE FROM fleet_machine_statuses WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            Ok(())
        },
        |host, status| {
            let payload_json = serde_json::to_string(status).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_machine_statuses (
                        host, observed_generation, observed_rev, updated_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(host) DO UPDATE SET
                        observed_generation = excluded.observed_generation,
                        observed_rev = excluded.observed_rev,
                        updated_ms = excluded.updated_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        host,
                        u64_to_i64(status.observed_generation)?,
                        status.observed_rev,
                        u64_to_i64(status.reported_ms)?,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.machine_pauses,
        &after.machine_pauses,
        corrupted.map(|c| &c.machine_pauses),
        |host| {
            transaction
                .execute(
                    "DELETE FROM fleet_pauses WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            Ok(())
        },
        |host, pause| {
            let (paused, updated_ms) = match pause {
                PauseState::Active => (0_i64, 0_i64),
                PauseState::Paused { since_ms, .. } => (1_i64, u64_to_i64(*since_ms)?),
            };
            let payload_json = serde_json::to_string(pause).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_pauses (
                        host, paused, updated_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(host) DO UPDATE SET
                        paused = excluded.paused,
                        updated_ms = excluded.updated_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![host, paused, updated_ms, payload_json],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if sync_taints_delta(
        transaction,
        &before.machine_taints,
        &after.machine_taints,
        corrupted.map(|c| &c.taint_hosts),
    )? {
        any_changed = true;
    }

    if sync_disruption_budgets_delta(
        transaction,
        &before.disruption_budgets,
        &after.disruption_budgets,
        corrupted.map(|c| &c.disruption_budgets),
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.finalizers,
        &after.finalizers,
        corrupted.map(|c| &c.finalizers),
        |attempt_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_finalizers WHERE attempt_id = ?1",
                    rusqlite::params![attempt_id],
                )
                .map_err(text)?;
            Ok(())
        },
        |attempt_id, finalizer| {
            let (status, attempt_count, next_retry_ms) = finalizer_index_fields(finalizer);
            let payload_json = serde_json::to_string(finalizer).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_finalizers (
                        attempt_id, status, attempt_count, next_retry_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(attempt_id) DO UPDATE SET
                        status = excluded.status,
                        attempt_count = excluded.attempt_count,
                        next_retry_ms = excluded.next_retry_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        attempt_id,
                        status,
                        attempt_count,
                        next_retry_ms,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    let _ = upsert_fleet_meta_if_changed(transaction, META_KEY_SCHEMA, &after.schema)?;
    if upsert_fleet_meta_if_changed(
        transaction,
        META_KEY_HEAD_RV,
        &after.watch.head_rv().to_string(),
    )? {
        any_changed = true;
    }
    if upsert_fleet_meta_if_changed(
        transaction,
        META_KEY_NEXT_FENCE,
        &after.claims.next_fence.to_string(),
    )? {
        any_changed = true;
    }
    let _ = upsert_fleet_meta_if_changed(
        transaction,
        META_KEY_NORMALIZATION_VERSION,
        NORMALIZATION_VERSION_V2,
    )?;

    let current_version = read_meta_u64(transaction, META_KEY_STATE_VERSION)?;
    if any_changed {
        let next_version = current_version
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("fleet state version exhausted")?;
        upsert_fleet_meta(transaction, META_KEY_STATE_VERSION, &next_version.to_string())?;
    } else if current_version.is_none() {
        upsert_fleet_meta(transaction, META_KEY_STATE_VERSION, "0")?;
    }

    Ok(NormalizedSyncCounts {
        claims: after.claims.claims.len(),
        sessions: after.sessions.sessions.len(),
        decisions: after.decisions.decisions.len(),
        swarms: after.swarms.runs.len(),
        disruption_budgets: after.disruption_budgets.len(),
        machine_specs: after.machine_specs.len(),
        machine_statuses: after.machine_statuses.len(),
        pauses: after.machine_pauses.len(),
        taints: total_taints,
        finalizers: after.finalizers.len(),
    })
}

struct NormalizedDomainRows {
    claims: BTreeMap<ContentId, FleetClaim>,
    claim_waiters: Vec<ClaimWaiter>,
    resource_leases: BTreeMap<ContentId, ResourceLease>,
    sessions: BTreeMap<ContentId, FleetSession>,
    session_placing: BTreeMap<ContentId, u64>,
    decisions: BTreeMap<ContentId, Decision>,
    swarms: BTreeMap<ContentId, SwarmRun>,
    machine_specs: BTreeMap<String, MachineSpec>,
    machine_statuses: BTreeMap<String, MachineObservedStatus>,
    machine_pauses: BTreeMap<String, PauseState>,
    machine_taints: BTreeMap<String, Vec<MachineTaint>>,
    disruption_budgets: Vec<FleetDisruptionBudget>,
    finalizers: BTreeMap<String, FinalizerState>,
    head_rv: Option<u64>,
    next_fence: Option<u64>,
    index_mismatches: Vec<NormalizedParityMismatch>,
    corrupted: CorruptedKeys,
}

fn load_normalized_domain_rows(
    transaction: &Transaction<'_>,
) -> Result<NormalizedDomainRows, String> {
    let mut index_mismatches = Vec::new();
    let mut corrupted = CorruptedKeys::default();

    let mut claims = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT claim_id, target, scope_path, state, fence, expires_ms, holder_tool, payload_json
                 FROM fleet_claims
                 ORDER BY claim_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let claim_id_raw: String = row.get(0).map_err(text)?;
            let target: String = row.get(1).map_err(text)?;
            let scope_path: String = row.get(2).map_err(text)?;
            let state_tag: String = row.get(3).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let expires_ms = i64_to_u64(row.get::<_, i64>(5).map_err(text)?)?;
            let holder_tool: String = row.get(6).map_err(text)?;
            let payload_json: String = row.get(7).map_err(text)?;
            let claim: FleetClaim = serde_json::from_str(&payload_json).map_err(text)?;
            if claim_id_raw != claim.identity.as_str()
                || target != claim.scope.target_text()
                || scope_path != claim.scope.path_text()
                || state_tag != claim_state_tag(&claim.state)
                || fence != claim.fence
                || expires_ms != claim.expires_ms
                || holder_tool != claim.holder.tool
            {
                corrupted.claims.insert(claim.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_claims".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for claim `{claim_id_raw}`"
                    ),
                });
            }
            claims.insert(claim.identity.clone(), claim);
        }
    }

    let mut claim_waiters = Vec::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT ordinal, waiter_id, claim_id, requested_at_ms, auto_carve_at_ms, payload_json
                 FROM fleet_claim_waiters
                 ORDER BY ordinal ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let ordinal = usize::try_from(row.get::<_, i64>(0).map_err(text)?).map_err(text)?;
            let waiter_id_raw: String = row.get(1).map_err(text)?;
            let claim_id_raw: String = row.get(2).map_err(text)?;
            let requested_at_ms = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let auto_carve_at_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let payload_json: String = row.get(5).map_err(text)?;
            let waiter: ClaimWaiter = serde_json::from_str(&payload_json).map_err(text)?;
            if ordinal != claim_waiters.len()
                || waiter_id_raw != waiter.id.as_str()
                || claim_id_raw != waiter.claim_identity.as_str()
                || requested_at_ms != waiter.requested_at_ms
                || auto_carve_at_ms != waiter.auto_carve_at_ms
            {
                corrupted.claim_waiters.insert(ordinal);
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_claim_waiters".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for waiter `{waiter_id_raw}`"
                    ),
                });
            }
            claim_waiters.push(waiter);
        }
    }

    let mut resource_leases = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT lease_id, state, fence, expires_ms, holder_tool, payload_json
                 FROM fleet_resource_leases
                 ORDER BY lease_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let lease_id_raw: String = row.get(0).map_err(text)?;
            let state_tag: String = row.get(1).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(2).map_err(text)?)?;
            let expires_ms = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let holder_tool: String = row.get(4).map_err(text)?;
            let payload_json: String = row.get(5).map_err(text)?;
            let lease: ResourceLease = serde_json::from_str(&payload_json).map_err(text)?;
            if lease_id_raw != lease.identity.as_str()
                || state_tag != resource_lease_state_tag(&lease.state)
                || fence != lease.fence
                || expires_ms != lease.expires_ms
                || holder_tool != lease.holder.tool
            {
                corrupted.resource_leases.insert(lease.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_resource_leases".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for resource lease `{lease_id_raw}`"
                    ),
                });
            }
            resource_leases.insert(lease.identity.clone(), lease);
        }
    }

    let mut sessions = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT session_id, attempt_id, fence, work_id, machine, kind, state_tag, ended, observed_ms, payload_json
                 FROM fleet_sessions
                 ORDER BY session_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let session_id_raw: String = row.get(0).map_err(text)?;
            let attempt_id_raw: String = row.get(1).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(2).map_err(text)?)?;
            let work_id_raw: String = row.get(3).map_err(text)?;
            let machine: String = row.get(4).map_err(text)?;
            let kind: String = row.get(5).map_err(text)?;
            let state_tag: String = row.get(6).map_err(text)?;
            let ended: i64 = row.get(7).map_err(text)?;
            let observed_ms = i64_to_u64(row.get::<_, i64>(8).map_err(text)?)?;
            let payload_json: String = row.get(9).map_err(text)?;
            let session: FleetSession = serde_json::from_str(&payload_json).map_err(text)?;
            if session_id_raw != session.identity.as_str()
                || attempt_id_raw != session.attempt.as_str()
                || fence != session.fence
                || work_id_raw != session.work.as_str()
                || machine != session.machine
                || kind != session.kind
                || state_tag != session_state_tag(&session.state)
                || ended != i64::from(session.state.is_ended())
                || observed_ms != session.observed_ms
            {
                corrupted.sessions.insert(session.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_sessions".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for session `{session_id_raw}`"
                    ),
                });
            }
            sessions.insert(session.identity.clone(), session);
        }
    }

    let mut session_placing = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT attempt_id, fence
                 FROM fleet_session_placing
                 ORDER BY attempt_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let attempt_id_raw: String = row.get(0).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let attempt_id = ContentId::from_blake3_hex(attempt_id_raw).map_err(diagnostic)?;
            session_placing.insert(attempt_id, fence);
        }
    }

    let mut decisions = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT decision_id, session_id, attempt_id, is_open, raised_ms, closed_ms, payload_json
                 FROM fleet_decisions
                 ORDER BY decision_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let decision_id_raw: String = row.get(0).map_err(text)?;
            let session_id_raw: String = row.get(1).map_err(text)?;
            let attempt_id_raw: String = row.get(2).map_err(text)?;
            let is_open: i64 = row.get(3).map_err(text)?;
            let raised_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let closed_ms = row
                .get::<_, Option<i64>>(5)
                .map_err(text)?
                .map(i64_to_u64)
                .transpose()?;
            let payload_json: String = row.get(6).map_err(text)?;
            let decision: Decision = serde_json::from_str(&payload_json).map_err(text)?;
            if decision_id_raw != decision.identity.as_str()
                || session_id_raw != decision.session.as_str()
                || attempt_id_raw != decision.attempt.as_str()
                || is_open != i64::from(decision.is_open())
                || raised_ms != decision.raised_ms
                || closed_ms != decision.closed_ms
            {
                corrupted.decisions.insert(decision.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_decisions".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for decision `{decision_id_raw}`"
                    ),
                });
            }
            decisions.insert(decision.identity.clone(), decision);
        }
    }

    let mut swarms = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT swarm_id, phase, repair_round, board_next_seq, created_ms, updated_ms, payload_json
                 FROM fleet_swarms
                 ORDER BY swarm_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let swarm_id_raw: String = row.get(0).map_err(text)?;
            let phase: String = row.get(1).map_err(text)?;
            let repair_round = u32::try_from(row.get::<_, i64>(2).map_err(text)?).map_err(text)?;
            let board_next_seq = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let created_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let updated_ms = i64_to_u64(row.get::<_, i64>(5).map_err(text)?)?;
            let payload_json: String = row.get(6).map_err(text)?;
            let header: SwarmRunHeader = serde_json::from_str(&payload_json).map_err(text)?;
            if swarm_id_raw != header.identity.as_str()
                || phase != swarm_phase_tag(header.phase)
                || repair_round != header.repair_round
                || board_next_seq != header.board_next_seq
                || created_ms != header.created_ms
                || updated_ms != header.updated_ms
            {
                corrupted.swarms.insert(header.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarms".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for swarm `{swarm_id_raw}`"
                    ),
                });
            }
            let run = SwarmRun {
                identity: header.identity.clone(),
                config: header.config,
                budget: header.budget,
                phase: header.phase,
                members: BTreeMap::new(),
                board: SwarmBoard {
                    next_seq: header.board_next_seq,
                    posts: Vec::new(),
                },
                verdicts: header.verdicts,
                repair_round: header.repair_round,
                approved_commit: header.approved_commit,
                escalation_reason: header.escalation_reason,
                created_ms: header.created_ms,
                updated_ms: header.updated_ms,
            };
            swarms.insert(header.identity, run);
        }
    }
    {
        let mut stmt = transaction
            .prepare(
                "SELECT swarm_id, member_name, role, state_label, last_read_seq, observed_ms, payload_json
                 FROM fleet_swarm_members
                 ORDER BY swarm_id ASC, member_name ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let swarm_id_raw: String = row.get(0).map_err(text)?;
            let member_name: String = row.get(1).map_err(text)?;
            let role: String = row.get(2).map_err(text)?;
            let state_label: String = row.get(3).map_err(text)?;
            let last_read_seq = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let observed_ms = i64_to_u64(row.get::<_, i64>(5).map_err(text)?)?;
            let payload_json: String = row.get(6).map_err(text)?;
            let member: SwarmMember = serde_json::from_str(&payload_json).map_err(text)?;
            let swarm_id = ContentId::from_blake3_hex(swarm_id_raw.clone()).map_err(diagnostic)?;
            if member_name != member.name
                || role != member.role.as_str()
                || state_label != member.state.label()
                || last_read_seq != member.last_read_seq
                || observed_ms != member.observed_ms
            {
                corrupted
                    .swarm_members
                    .insert((swarm_id.clone(), member.name.clone()));
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_members".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for swarm `{swarm_id_raw}` member `{member_name}`"
                    ),
                });
            }
            if let Some(run) = swarms.get_mut(&swarm_id) {
                run.members.insert(member.name.clone(), member);
            } else {
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_members".to_owned(),
                    detail: format!(
                        "orphan member `{member_name}` references missing swarm `{swarm_id_raw}`"
                    ),
                });
            }
        }
    }
    {
        let mut stmt = transaction
            .prepare(
                "SELECT swarm_id, seq, sender, kind, posted_ms, payload_json
                 FROM fleet_swarm_posts
                 ORDER BY swarm_id ASC, seq ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let swarm_id_raw: String = row.get(0).map_err(text)?;
            let seq = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let sender: String = row.get(2).map_err(text)?;
            let kind: String = row.get(3).map_err(text)?;
            let posted_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let payload_json: String = row.get(5).map_err(text)?;
            let post: BoardPost = serde_json::from_str(&payload_json).map_err(text)?;
            let swarm_id = ContentId::from_blake3_hex(swarm_id_raw.clone()).map_err(diagnostic)?;
            if seq != post.seq
                || sender != post.sender
                || kind != post.kind.as_str()
                || posted_ms != post.posted_ms
            {
                corrupted.swarm_posts.insert((swarm_id.clone(), post.seq));
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_posts".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for swarm `{swarm_id_raw}` seq `{seq}`"
                    ),
                });
            }
            if let Some(run) = swarms.get_mut(&swarm_id) {
                run.board.posts.push(post);
            } else {
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_posts".to_owned(),
                    detail: format!(
                        "orphan post seq `{seq}` references missing swarm `{swarm_id_raw}`"
                    ),
                });
            }
        }
    }

    let mut machine_specs = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, spec_generation, target_rev, payload_json
                 FROM fleet_machine_specs
                 ORDER BY host ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let spec_generation = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let target_rev: String = row.get(2).map_err(text)?;
            let payload_json: String = row.get(3).map_err(text)?;
            let spec: MachineSpec = serde_json::from_str(&payload_json).map_err(text)?;
            if host != spec.machine
                || spec_generation != spec.spec_generation
                || target_rev != spec.target_rev
            {
                corrupted.machine_specs.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_machine_specs".to_owned(),
                    detail: format!("indexed columns disagree with payload_json for host `{host}`"),
                });
            }
            machine_specs.insert(host, spec);
        }
    }

    let mut machine_statuses = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, observed_generation, observed_rev, updated_ms, payload_json
                 FROM fleet_machine_statuses
                 ORDER BY host ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let observed_generation = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let observed_rev: Option<String> = row.get(2).map_err(text)?;
            let updated_ms = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let payload_json: String = row.get(4).map_err(text)?;
            let status: MachineObservedStatus =
                serde_json::from_str(&payload_json).map_err(text)?;
            if host != status.machine
                || observed_generation != status.observed_generation
                || observed_rev != status.observed_rev
                || updated_ms != status.reported_ms
            {
                corrupted.machine_statuses.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_machine_statuses".to_owned(),
                    detail: format!("indexed columns disagree with payload_json for host `{host}`"),
                });
            }
            machine_statuses.insert(host, status);
        }
    }

    let mut machine_pauses = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, paused, updated_ms, payload_json
                 FROM fleet_pauses
                 ORDER BY host ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let paused: i64 = row.get(1).map_err(text)?;
            let updated_ms = i64_to_u64(row.get::<_, i64>(2).map_err(text)?)?;
            let payload_json: String = row.get(3).map_err(text)?;
            let pause: PauseState = serde_json::from_str(&payload_json).map_err(text)?;
            let (expected_paused, expected_updated_ms) = match pause {
                PauseState::Active => (0_i64, 0_u64),
                PauseState::Paused { since_ms, .. } => (1_i64, since_ms),
            };
            if paused != expected_paused || updated_ms != expected_updated_ms {
                corrupted.machine_pauses.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_pauses".to_owned(),
                    detail: format!("indexed columns disagree with payload_json for host `{host}`"),
                });
            }
            machine_pauses.insert(host, pause);
        }
    }

    let mut machine_taints: BTreeMap<String, Vec<MachineTaint>> = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, taint_key, taint_effect, taint_value, payload_json
                 FROM fleet_taints
                 ORDER BY host ASC, ordinal ASC, taint_key ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let taint_key: String = row.get(1).map_err(text)?;
            let taint_effect: String = row.get(2).map_err(text)?;
            let taint_value: String = row.get(3).map_err(text)?;
            let payload_json: String = row.get(4).map_err(text)?;
            let taint: MachineTaint = serde_json::from_str(&payload_json).map_err(text)?;
            if taint_key != taint.key
                || taint_effect != taint_effect_tag(taint.effect)
                || taint_value != taint.value
            {
                corrupted.taint_hosts.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_taints".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for host `{host}` taint `{taint_key}`"
                    ),
                });
            }
            machine_taints.entry(host).or_default().push(taint);
        }
    }

    let mut disruption_budgets = Vec::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT ordinal, budget_name, max_unavailable, payload_json
                 FROM fleet_disruption_budgets
                 ORDER BY ordinal ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let ordinal = usize::try_from(row.get::<_, i64>(0).map_err(text)?).map_err(text)?;
            let budget_name: String = row.get(1).map_err(text)?;
            let max_unavailable =
                usize::try_from(row.get::<_, i64>(2).map_err(text)?).map_err(text)?;
            let payload_json: String = row.get(3).map_err(text)?;
            let budget: FleetDisruptionBudget = serde_json::from_str(&payload_json).map_err(text)?;
            if ordinal != disruption_budgets.len()
                || budget_name != budget.name
                || max_unavailable != budget.max_unavailable
            {
                corrupted.disruption_budgets.insert(ordinal);
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_disruption_budgets".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for budget `{budget_name}`"
                    ),
                });
            }
            disruption_budgets.push(budget);
        }
    }

    let mut finalizers = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT attempt_id, status, payload_json
                 FROM fleet_finalizers
                 ORDER BY attempt_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let attempt_id: String = row.get(0).map_err(text)?;
            let status: String = row.get(1).map_err(text)?;
            let payload_json: String = row.get(2).map_err(text)?;
            let finalizer: FinalizerState = serde_json::from_str(&payload_json).map_err(text)?;
            if status != finalizer_phase_tag(&finalizer.phase) {
                corrupted.finalizers.insert(attempt_id.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_finalizers".to_owned(),
                    detail: format!(
                        "indexed status `{status}` disagrees with payload_json for attempt `{attempt_id}`"
                    ),
                });
            }
            finalizers.insert(attempt_id, finalizer);
        }
    }

    let head_rv = read_meta_u64(transaction, META_KEY_HEAD_RV)?;
    let next_fence = read_meta_u64(transaction, META_KEY_NEXT_FENCE)?;

    Ok(NormalizedDomainRows {
        claims,
        claim_waiters,
        resource_leases,
        sessions,
        session_placing,
        decisions,
        swarms,
        machine_specs,
        machine_statuses,
        machine_pauses,
        machine_taints,
        disruption_budgets,
        finalizers,
        head_rv,
        next_fence,
        index_mismatches,
        corrupted,
    })
}

fn apply_normalized_domain_rows(state: &mut FleetState, normalized: NormalizedDomainRows) {
    state.claims.claims = normalized.claims;
    state.claims.waiters = normalized.claim_waiters;
    state.claims.resource_leases = normalized.resource_leases;
    if let Some(next_fence) = normalized.next_fence {
        state.claims.next_fence = next_fence;
    }
    state.sessions.sessions = normalized.sessions;
    state.sessions.placing = normalized.session_placing;
    state.decisions.decisions = normalized.decisions;
    state.swarms.runs = normalized.swarms;
    state.machine_specs = normalized.machine_specs;
    state.machine_statuses = normalized.machine_statuses;
    state.machine_pauses = normalized.machine_pauses;
    state.machine_taints = normalized.machine_taints;
    state.disruption_budgets = normalized.disruption_budgets;
    state.finalizers = normalized.finalizers;
    if let Some(head_rv) = normalized.head_rv
        && head_rv > state.watch.head_rv
    {
        state.watch.head_rv = head_rv;
    }
}

fn overlay_normalized_fleet_tables(
    transaction: &Transaction<'_>,
    state: &mut FleetState,
) -> Result<(), String> {
    if read_fleet_meta(transaction, META_KEY_SCHEMA)?.is_none() {
        return Ok(());
    }
    let normalized = load_normalized_domain_rows(transaction)?;
    let is_v2 = read_fleet_meta(transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
        == Some(NORMALIZATION_VERSION_V2);
    if is_v2 {
        apply_normalized_domain_rows(state, normalized);
        return Ok(());
    }
    state.claims.claims = normalized.claims;
    if let Some(next_fence) = normalized.next_fence {
        state.claims.next_fence = next_fence;
    }
    state.machine_specs = normalized.machine_specs;
    state.machine_statuses = normalized.machine_statuses;
    state.machine_pauses = normalized.machine_pauses;
    state.machine_taints = normalized.machine_taints;
    state.finalizers = normalized.finalizers;
    if let Some(head_rv) = normalized.head_rv
        && head_rv > state.watch.head_rv
    {
        state.watch.head_rv = head_rv;
    }
    Ok(())
}

fn compute_normalized_parity(
    transaction: &Transaction<'_>,
    legacy: &FleetState,
) -> Result<NormalizedParityReport, String> {
    let normalized = load_normalized_domain_rows(transaction)?;
    let mut mismatches = normalized.index_mismatches;

    if legacy.claims.claims != normalized.claims {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_claims".to_owned(),
            detail: format!(
                "claims differ (legacy={}, normalized={})",
                legacy.claims.claims.len(),
                normalized.claims.len()
            ),
        });
    }
    if legacy.claims.waiters != normalized.claim_waiters {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_claim_waiters".to_owned(),
            detail: format!(
                "claim waiters differ (legacy={}, normalized={})",
                legacy.claims.waiters.len(),
                normalized.claim_waiters.len()
            ),
        });
    }
    if legacy.claims.resource_leases != normalized.resource_leases {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_resource_leases".to_owned(),
            detail: format!(
                "resource leases differ (legacy={}, normalized={})",
                legacy.claims.resource_leases.len(),
                normalized.resource_leases.len()
            ),
        });
    }
    if let Some(normalized_next_fence) = normalized.next_fence
        && normalized_next_fence != legacy.claims.next_fence
    {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_meta.next_fence".to_owned(),
            detail: format!(
                "next_fence differs (legacy={}, normalized={normalized_next_fence})",
                legacy.claims.next_fence
            ),
        });
    }
    if legacy.sessions.sessions != normalized.sessions {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_sessions".to_owned(),
            detail: format!(
                "sessions differ (legacy={}, normalized={})",
                legacy.sessions.sessions.len(),
                normalized.sessions.len()
            ),
        });
    }
    if legacy.sessions.placing != normalized.session_placing {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_session_placing".to_owned(),
            detail: format!(
                "session placing differs (legacy={}, normalized={})",
                legacy.sessions.placing.len(),
                normalized.session_placing.len()
            ),
        });
    }
    if legacy.decisions.decisions != normalized.decisions {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_decisions".to_owned(),
            detail: format!(
                "decisions differ (legacy={}, normalized={})",
                legacy.decisions.decisions.len(),
                normalized.decisions.len()
            ),
        });
    }
    if legacy.swarms.runs != normalized.swarms {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_swarms".to_owned(),
            detail: format!(
                "swarms differ (legacy={}, normalized={})",
                legacy.swarms.runs.len(),
                normalized.swarms.len()
            ),
        });
    }
    if legacy.disruption_budgets != normalized.disruption_budgets {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_disruption_budgets".to_owned(),
            detail: format!(
                "disruption budgets differ (legacy={}, normalized={})",
                legacy.disruption_budgets.len(),
                normalized.disruption_budgets.len()
            ),
        });
    }
    if legacy.machine_specs != normalized.machine_specs {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_machine_specs".to_owned(),
            detail: format!(
                "machine specs differ (legacy={}, normalized={})",
                legacy.machine_specs.len(),
                normalized.machine_specs.len()
            ),
        });
    }
    if legacy.machine_statuses != normalized.machine_statuses {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_machine_statuses".to_owned(),
            detail: format!(
                "machine statuses differ (legacy={}, normalized={})",
                legacy.machine_statuses.len(),
                normalized.machine_statuses.len()
            ),
        });
    }
    if legacy.machine_pauses != normalized.machine_pauses {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_pauses".to_owned(),
            detail: format!(
                "machine pauses differ (legacy={}, normalized={})",
                legacy.machine_pauses.len(),
                normalized.machine_pauses.len()
            ),
        });
    }
    let legacy_non_empty_taints: BTreeMap<String, Vec<MachineTaint>> = legacy
        .machine_taints
        .iter()
        .filter(|(_, taints)| !taints.is_empty())
        .map(|(host, taints)| (host.clone(), taints.clone()))
        .collect();
    if legacy_non_empty_taints != normalized.machine_taints {
        let legacy_taint_count: usize = legacy_non_empty_taints.values().map(Vec::len).sum();
        let norm_taint_count: usize = normalized.machine_taints.values().map(Vec::len).sum();
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_taints".to_owned(),
            detail: format!(
                "machine taints differ (legacy={legacy_taint_count}, normalized={norm_taint_count})"
            ),
        });
    }
    if legacy.finalizers != normalized.finalizers {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_finalizers".to_owned(),
            detail: format!(
                "finalizers differ (legacy={}, normalized={})",
                legacy.finalizers.len(),
                normalized.finalizers.len()
            ),
        });
    }

    let legacy_head_rv = legacy.watch.head_rv();
    let normalized_head_rv = normalized.head_rv.unwrap_or(0);
    if legacy_head_rv != normalized_head_rv {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_meta.head_rv".to_owned(),
            detail: format!(
                "head_rv differs (legacy={legacy_head_rv}, normalized={normalized_head_rv})"
            ),
        });
    }

    let taints_count: usize = normalized.machine_taints.values().map(Vec::len).sum();
    Ok(NormalizedParityReport {
        in_sync: mismatches.is_empty(),
        legacy_head_rv,
        normalized_head_rv,
        claims_count: normalized.claims.len(),
        sessions_count: normalized.sessions.len(),
        decisions_count: normalized.decisions.len(),
        swarms_count: normalized.swarms.len(),
        disruption_budgets_count: normalized.disruption_budgets.len(),
        machine_specs_count: normalized.machine_specs.len(),
        machine_statuses_count: normalized.machine_statuses.len(),
        pauses_count: normalized.machine_pauses.len(),
        taints_count,
        finalizers_count: normalized.finalizers.len(),
        mismatches,
    })
}

fn record_watch_event(
    transaction: &Transaction<'_>,
    fleet: &mut FleetState,
    kind: WatchEventKind,
    resource: WatchResourceKind,
    key: String,
    observed_ms: u64,
    payload_json: Option<String>,
) -> Result<WatchEvent, String> {
    let event = fleet
        .watch
        .record(kind, resource, key, observed_ms, payload_json)
        .map_err(|error| format!("fleet_watch_record: {error}"))?;
    append_watch_log_row(transaction, &event)?;
    Ok(event)
}

fn record_claim_watch_outcome(
    transaction: &Transaction<'_>,
    fleet: &mut FleetState,
    outcome: &ClaimOutcome,
    now_ms: u64,
) -> Result<(), String> {
    let single = match outcome {
        ClaimOutcome::Granted(claim) => Some((
            WatchEventKind::Added,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Renewed(claim)
        | ClaimOutcome::Widened(claim)
        | ClaimOutcome::Narrowed(claim)
        | ClaimOutcome::Touched(claim) => Some((
            WatchEventKind::Modified,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Released(claim) => Some((
            WatchEventKind::Deleted,
            claim.identity.as_str().to_owned(),
            serde_json::to_string(claim).ok(),
        )),
        ClaimOutcome::Swept(swept) => {
            for claim_id in swept {
                if let Ok(event) = fleet.watch.record(
                    WatchEventKind::Deleted,
                    WatchResourceKind::Claim,
                    claim_id.as_str().to_owned(),
                    now_ms,
                    None,
                ) {
                    append_watch_log_row(transaction, &event)?;
                }
            }
            None
        }
        _ => None,
    };
    if let Some((kind, key, payload)) = single
        && let Ok(event) = fleet
            .watch
            .record(kind, WatchResourceKind::Claim, key, now_ms, payload)
    {
        append_watch_log_row(transaction, &event)?;
    }
    Ok(())
}

fn watch_log_table_exists(transaction: &Transaction<'_>) -> Result<bool, String> {
    match transaction.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fleet_watch_log' LIMIT 1",
        [],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(_) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(error) => Err(text(error)),
    }
}

fn watch_log_bounds(transaction: &Transaction<'_>) -> Result<Option<(u64, u64)>, String> {
    if !watch_log_table_exists(transaction)? {
        return Ok(None);
    }
    let (oldest, head): (Option<i64>, Option<i64>) = transaction
        .query_row("SELECT MIN(rv), MAX(rv) FROM fleet_watch_log", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(text)?;
    match (oldest, head) {
        (Some(oldest), Some(head)) => Ok(Some((
            u64::try_from(oldest).map_err(text)?,
            u64::try_from(head).map_err(text)?,
        ))),
        (None, None) => Ok(None),
        _ => Err("fleet_watch_log bounds were inconsistent".to_owned()),
    }
}

fn query_watch_log_since(
    transaction: &Transaction<'_>,
    cursor_rv: u64,
    limit: usize,
) -> Result<Vec<WatchEvent>, String> {
    let cursor = i64::try_from(cursor_rv).map_err(text)?;
    let limit = i64::try_from(limit).map_err(text)?;
    let mut statement = transaction
        .prepare(
            "SELECT rv, kind, resource, key, observed_ms, payload_json
             FROM fleet_watch_log
             WHERE rv > ?1
             ORDER BY rv ASC
             LIMIT ?2",
        )
        .map_err(text)?;
    let mut rows = statement
        .query(rusqlite::params![cursor, limit])
        .map_err(text)?;
    let mut events = Vec::new();
    while let Some(row) = rows.next().map_err(text)? {
        let rv = u64::try_from(row.get::<_, i64>(0).map_err(text)?).map_err(text)?;
        let kind_raw: String = row.get(1).map_err(text)?;
        let resource_raw: String = row.get(2).map_err(text)?;
        let key: String = row.get(3).map_err(text)?;
        let observed_ms = u64::try_from(row.get::<_, i64>(4).map_err(text)?).map_err(text)?;
        let payload_json: Option<String> = row.get(5).map_err(text)?;
        events.push(WatchEvent {
            rv,
            kind: decode_watch_kind(&kind_raw)?,
            resource: decode_watch_resource(&resource_raw)?,
            key,
            observed_ms,
            payload_json,
        });
    }
    Ok(events)
}

#[cfg(test)]
mod watch_log_tests {
    use std::collections::BTreeSet;

    use kiln_core::fleet::finalizers::FinalizerKey;
    use kiln_core::implementation::Enrollment;

    use super::*;

    fn test_enrollment() -> Enrollment {
        Enrollment {
            repositories: BTreeSet::new(),
            actors: BTreeSet::new(),
        }
    }

    #[test]
    fn fleet_watch_log_persists_across_reopen_and_resumes_in_order() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");

        {
            let mut implementer = Implementer::open(&db_path, test_enrollment())?;
            assert_eq!(implementer.fleet_head_rv()?, 0);
            assert_eq!(implementer.fleet_watch_since(0)?, Ok((0, Vec::new())));

            let (_, rv1) = implementer.fleet_set_machine_spec(
                &SpecUpdateRequest {
                    machine: "aspen3".to_owned(),
                    target_rev: "rev-1".to_owned(),
                    target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
                    expected_generation: None,
                },
                None,
                "operator",
                true,
                1_000,
            )?;
            assert_eq!(rv1, 1);

            let (_, rv2) = implementer.fleet_pause_machine(
                "aspen3",
                "deploy maintenance".to_owned(),
                5_000,
                Some(rv1),
                "operator",
                true,
                2_000,
            )?;
            assert_eq!(rv2, 2);

            let (_, _, rv3) = implementer.fleet_step_finalizer(
                "attempt-1",
                FinalizerCommand::Attach {
                    key: FinalizerKey::WorktreePruned,
                },
                3_000,
            )?;
            assert_eq!(rv3, 3);

            let row_count: i64 = implementer
                .connection
                .query_row("SELECT COUNT(*) FROM fleet_watch_log", [], |row| row.get(0))
                .map_err(text)?;
            assert_eq!(row_count, 3);
        }

        let mut reopened = Implementer::open(&db_path, test_enrollment())?;
        assert_eq!(reopened.fleet_head_rv()?, 3);

        let (head_rv, all_events) = reopened
            .fleet_watch_since(0)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head_rv, 3);
        let rvs: Vec<u64> = all_events.iter().map(|event| event.rv).collect();
        assert_eq!(rvs, vec![1, 2, 3]);
        assert_eq!(
            all_events.first().map(|event| (
                event.kind,
                event.resource,
                event.key.as_str(),
                event.observed_ms
            )),
            Some((
                WatchEventKind::Added,
                WatchResourceKind::MachineDrift,
                "aspen3",
                1_000
            ))
        );
        assert_eq!(
            all_events.get(1).map(|event| (
                event.kind,
                event.resource,
                event.key.as_str(),
                event.observed_ms
            )),
            Some((
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                "aspen3",
                2_000
            ))
        );
        assert_eq!(
            all_events.get(2).map(|event| (
                event.kind,
                event.resource,
                event.key.as_str(),
                event.observed_ms
            )),
            Some((
                WatchEventKind::Added,
                WatchResourceKind::Finalizer,
                "attempt-1",
                3_000
            ))
        );
        assert!(all_events.iter().all(|event| event.payload_json.is_some()));

        let (head_after_1, resumed) = reopened
            .fleet_watch_since(1)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head_after_1, 3);
        let resumed_rvs: Vec<u64> = resumed.iter().map(|event| event.rv).collect();
        assert_eq!(resumed_rvs, vec![2, 3]);
        assert_eq!(reopened.fleet_watch_since(3)?, Ok((3, Vec::new())));
        Ok(())
    }

    #[test]
    fn fleet_watch_since_rejects_cursor_ahead_and_evicted_cursor() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;

        let (_, rv1) = implementer.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: "aspen1".to_owned(),
                target_rev: "rev-1".to_owned(),
                target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
                expected_generation: None,
            },
            None,
            "operator",
            true,
            1_000,
        )?;
        let (_, rv2) = implementer.fleet_pause_machine(
            "aspen1",
            "drain".to_owned(),
            4_000,
            Some(rv1),
            "operator",
            true,
            2_000,
        )?;
        let (_, _, rv3) = implementer.fleet_step_finalizer(
            "attempt-2",
            FinalizerCommand::Attach {
                key: FinalizerKey::ClaimReleased,
            },
            3_000,
        )?;
        assert_eq!(rv2, 2);
        assert_eq!(rv3, 3);

        assert_eq!(
            implementer.fleet_watch_since(4)?,
            Err(WatchError::CursorAhead {
                cursor_rv: 4,
                current_head_rv: 3,
            })
        );

        let pruned_head = MAX_DURABLE_WATCH_LOG_ROWS.saturating_add(2);
        {
            let transaction = begin(&mut implementer.connection, Access::Write)?;
            append_watch_log_row(
                &transaction,
                &WatchEvent {
                    rv: pruned_head,
                    kind: WatchEventKind::Modified,
                    resource: WatchResourceKind::MachineDrift,
                    key: "aspen1".to_owned(),
                    observed_ms: 9_000,
                    payload_json: None,
                },
            )?;
            transaction.commit().map_err(text)?;
        }

        assert_eq!(
            implementer.fleet_watch_since(1)?,
            Err(WatchError::TooOld {
                cursor_rv: 1,
                oldest_rv: 3,
                current_head_rv: pruned_head,
            })
        );

        let (head, tail) = implementer
            .fleet_watch_since(2)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head, pruned_head);
        let tail_rvs: Vec<u64> = tail.iter().map(|event| event.rv).collect();
        assert_eq!(tail_rvs, vec![3, pruned_head]);
        Ok(())
    }

    #[test]
    fn fleet_watch_since_falls_back_to_blob_ring_when_watch_log_is_empty() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(text)?;
        let db_path = dir.path().join("ledger.sqlite");
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;
        implementer.set_dual_write_mode(DualWriteMode::Enabled);

        let _ = implementer.fleet_set_machine_spec(
            &SpecUpdateRequest {
                machine: "aspen2".to_owned(),
                target_rev: "rev-1".to_owned(),
                target_flake_ref: "github:OnixResearch/onix-core/rev-1".to_owned(),
                expected_generation: None,
            },
            None,
            "operator",
            true,
            1_000,
        )?;
        let _ = implementer.fleet_pause_machine(
            "aspen2",
            "maintenance".to_owned(),
            5_000,
            None,
            "operator",
            true,
            2_000,
        )?;

        implementer
            .connection
            .execute("DELETE FROM fleet_watch_log", [])
            .map_err(text)?;

        assert_eq!(implementer.fleet_head_rv()?, 2);
        let (head, events) = implementer
            .fleet_watch_since(1)?
            .map_err(|error| format!("unexpected watch error: {error}"))?;
        assert_eq!(head, 2);
        let rvs: Vec<u64> = events.iter().map(|event| event.rv).collect();
        assert_eq!(rvs, vec![2]);
        Ok(())
    }
}
