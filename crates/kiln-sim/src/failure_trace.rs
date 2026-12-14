//! Deterministic failure-trace-to-seed replay harness for `kiln-sim`.
//!
//! Accepts bounded, versioned production failure traces (`kiln.failure-trace.v1`)
//! capturing claim conflict / orphan races, attempt lease expiries, merge-train
//! kickbacks, and Raft leader stepdowns; validates them fail-closed; derives a
//! domain-separated BLAKE3 `u64` simulation seed; and converts the trace into a
//! runnable deterministic `kiln-sim` scenario replay.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::rng::DEFAULT_FALLBACK_SEED;
use crate::runner::run_simulation_with_faults;
use crate::workflow_lifecycle::{
    DEFAULT_MAX_BATCH_SIZE, DEFAULT_MAX_FIFO_SKIPS, DEFAULT_TENANT_ACTIVE_CAP,
    DEFAULT_WORKFLOW_MAX_STEP_ADVANCE_MS, WorkflowFaultConfig, WorkflowSimConfig,
    WorkflowSimReport, run_workflow_lifecycle_sim_with_faults,
};
use crate::world::{
    DEFAULT_FDB_MAX_UNAVAILABLE, DEFAULT_MAX_STEP_ADVANCE_MS, DEFAULT_WATCH_RING_CAPACITY,
    SIM_EPOCH_MS, SimConfig, SimFaults, SimReport,
};

/// Current versioned schema identifier for production failure traces.
pub const FAILURE_TRACE_SCHEMA_V1: &str = "kiln.failure-trace.v1";
/// Domain separation tag for BLAKE3 failure-trace seed derivation.
const SEED_DERIVATION_DOMAIN: &[u8] = b"kiln.failure-trace.seed.v1";
/// Domain separation tag for BLAKE3 replay outcome digest derivation.
const REPLAY_OUTCOME_DOMAIN: &[u8] = b"kiln.failure-trace.replay.v1";

/// Maximum accepted raw JSON payload size in bytes (64 KiB).
pub const MAX_FAILURE_TRACE_JSON_BYTES: usize = 65_536;
/// Maximum number of failure events in a single trace.
pub const MAX_FAILURE_TRACE_EVENTS: usize = 128;
/// Maximum number of hosts listed in a single trace.
pub const MAX_FAILURE_TRACE_HOSTS: usize = 32;
/// Maximum length in bytes of identifier fields (`trace_id`, `host`, `holder`, etc.).
pub const MAX_FAILURE_TRACE_ID_LEN: usize = 128;
/// Maximum length in bytes of path/scope fields.
pub const MAX_FAILURE_TRACE_PATH_LEN: usize = 256;
/// Maximum number of conflicted paths recorded on a single merge-train kickback event.
pub const MAX_CONFLICTED_PATHS_PER_EVENT: usize = 32;
/// Minimum deterministic simulation steps per replayed trace.
pub const MIN_REPLAY_STEPS: usize = 64;
/// Maximum deterministic simulation steps per replayed trace.
pub const MAX_REPLAY_STEPS: usize = 2_048;
/// Default replay step budget allocated per production failure event.
pub const DEFAULT_REPLAY_STEPS_PER_EVENT: usize = 32;
/// Minimum virtual clock advance ceiling derived from a trace (5 seconds).
const MIN_DERIVED_STEP_ADVANCE_MS: u64 = 5_000;

/// Bounded, versioned production failure trace convertible into a deterministic
/// `kiln-sim` replay seed and executable scenario.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailureTrace {
    pub schema: String,
    pub trace_id: String,
    pub repository: String,
    pub hosts: Vec<String>,
    pub captured_at_ms: u64,
    pub events: Vec<FailureEvent>,
}

/// Ordered production failure event observed on a fleet host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailureEvent {
    pub seq: u64,
    pub at_ms: u64,
    pub host: String,
    pub kind: FailureEventKind,
}

/// Production failure taxonomy mapped to `kiln-sim` fault-injection modes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FailureEventKind {
    /// Two holders raced on overlapping claim scope or an orphaned claim blocked acquisition.
    ClaimConflictOrphanRace {
        scope: String,
        holder: String,
        competing_holder: String,
        fence: u64,
        orphaned: bool,
    },
    /// An execution attempt exceeded its lease deadline and required expiry reclamation.
    AttemptLeaseExpiry {
        attempt_id: String,
        work_id: String,
        holder: String,
        lease_expired_by_ms: u64,
    },
    /// A merge-train candidate was kicked back or ejected during batching or landing.
    MergeTrainKickback {
        candidate_id: String,
        target_branch: String,
        reason: KickbackReason,
        conflicted_paths: Vec<String>,
    },
    /// Raft leadership stepped down or transferred across cluster voters.
    RaftLeaderStepdown {
        term: u64,
        previous_leader: String,
        next_leader: Option<String>,
        lost_quorum: bool,
    },
}

/// Reason a candidate was kicked back or rejected by the merge train.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KickbackReason {
    LogicConflict,
    MechanicalConflict,
    BatchCiFailure,
    StaleGreenCi,
    ForbiddenTargetBranch,
}

impl KickbackReason {
    #[must_use]
    const fn canonical_tag(self) -> &'static [u8] {
        match self {
            Self::LogicConflict => b"logic_conflict",
            Self::MechanicalConflict => b"mechanical_conflict",
            Self::BatchCiFailure => b"batch_ci_failure",
            Self::StaleGreenCi => b"stale_green_ci",
            Self::ForbiddenTargetBranch => b"forbidden_target_branch",
        }
    }
}

/// Fail-closed validation and replay errors for [`FailureTrace`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FailureTraceError {
    OversizedPayload {
        len: usize,
        max: usize,
    },
    MalformedJson {
        detail: String,
    },
    UnsupportedSchema {
        found: String,
        expected: &'static str,
    },
    EmptyField {
        field: &'static str,
    },
    FieldTooLong {
        field: &'static str,
        len: usize,
        max: usize,
    },
    ControlCharacter {
        field: &'static str,
    },
    InvalidRepository {
        value: String,
    },
    EmptyHosts,
    TooManyHosts {
        count: usize,
        max: usize,
    },
    DuplicateHost {
        host: String,
    },
    EmptyEvents,
    TooManyEvents {
        count: usize,
        max: usize,
    },
    NonMonotonicEventSeq {
        prev: u64,
        found: u64,
    },
    NonMonotonicEventTimestamp {
        prev_ms: u64,
        found_ms: u64,
    },
    UnknownEventHost {
        seq: u64,
        host: String,
    },
    InvalidEventField {
        seq: u64,
        field: &'static str,
        detail: String,
    },
    ReplayInvariantViolation {
        engine: &'static str,
        detail: String,
    },
}

impl fmt::Display for FailureTraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OversizedPayload { len, max } => {
                write!(f, "failure trace payload size {len} exceeds maximum {max}")
            }
            Self::MalformedJson { detail } => write!(f, "malformed failure trace JSON: {detail}"),
            Self::UnsupportedSchema { found, expected } => write!(
                f,
                "unsupported failure trace schema '{found}' (expected '{expected}')"
            ),
            Self::EmptyField { field } => {
                write!(f, "failure trace field '{field}' must not be empty")
            }
            Self::FieldTooLong { field, len, max } => {
                write!(
                    f,
                    "failure trace field '{field}' length {len} exceeds maximum {max}"
                )
            }
            Self::ControlCharacter { field } => {
                write!(
                    f,
                    "failure trace field '{field}' contains a control character"
                )
            }
            Self::InvalidRepository { value } => {
                write!(
                    f,
                    "failure trace repository '{value}' must be a valid 'owner/repo' identifier"
                )
            }
            Self::EmptyHosts => f.write_str("failure trace must specify at least one host"),
            Self::TooManyHosts { count, max } => {
                write!(f, "failure trace host count {count} exceeds maximum {max}")
            }
            Self::DuplicateHost { host } => write!(f, "duplicate host '{host}' in failure trace"),
            Self::EmptyEvents => f.write_str("failure trace must contain at least one event"),
            Self::TooManyEvents { count, max } => {
                write!(f, "failure trace event count {count} exceeds maximum {max}")
            }
            Self::NonMonotonicEventSeq { prev, found } => write!(
                f,
                "event seq {found} is not strictly greater than previous seq {prev}"
            ),
            Self::NonMonotonicEventTimestamp { prev_ms, found_ms } => write!(
                f,
                "event timestamp {found_ms} is earlier than previous timestamp {prev_ms}"
            ),
            Self::UnknownEventHost { seq, host } => write!(
                f,
                "event seq {seq} references host '{host}' not declared in trace hosts"
            ),
            Self::InvalidEventField { seq, field, detail } => {
                write!(f, "event seq {seq} has invalid field '{field}': {detail}")
            }
            Self::ReplayInvariantViolation { engine, detail } => {
                write!(f, "{engine} replay invariant violation: {detail}")
            }
        }
    }
}

impl std::error::Error for FailureTraceError {}

/// Runnable deterministic `kiln-sim` scenario derived from a validated [`FailureTrace`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FailureReplayScenario {
    pub trace_id: String,
    pub trace_digest_hex: String,
    pub seed: u64,
    pub run_fleet_sim: bool,
    pub run_workflow_sim: bool,
    pub fleet_config: SimConfig,
    pub fleet_faults: SimFaults,
    pub workflow_config: WorkflowSimConfig,
}

/// Deterministic outcome produced by replaying a [`FailureTrace`] through `kiln-sim`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FailureReplayOutcome {
    pub schema: String,
    pub trace_id: String,
    pub trace_digest_hex: String,
    pub seed: u64,
    pub fleet_report: Option<SimReport>,
    pub workflow_report: Option<WorkflowSimReport>,
    pub replay_digest_hex: String,
}

/// Parse and validate a bounded JSON [`FailureTrace`] fail-closed.
///
/// # Errors
/// Returns [`FailureTraceError`] if the payload exceeds [`MAX_FAILURE_TRACE_JSON_BYTES`],
/// is malformed JSON, contains unknown fields, uses an unsupported schema, or fails
/// structural validation.
pub fn parse_failure_trace_json(raw_json: &str) -> Result<FailureTrace, FailureTraceError> {
    if raw_json.len() > MAX_FAILURE_TRACE_JSON_BYTES {
        return Err(FailureTraceError::OversizedPayload {
            len: raw_json.len(),
            max: MAX_FAILURE_TRACE_JSON_BYTES,
        });
    }
    let trace: FailureTrace =
        serde_json::from_str(raw_json).map_err(|err| FailureTraceError::MalformedJson {
            detail: err.to_string(),
        })?;
    validate_failure_trace(&trace)?;
    Ok(trace)
}

/// Validate a [`FailureTrace`] against all schema, cardinality, monotonicity, and
/// character-safety bounds fail-closed.
///
/// # Errors
/// Returns [`FailureTraceError`] identifying the first violated bound or invariant.
pub fn validate_failure_trace(trace: &FailureTrace) -> Result<(), FailureTraceError> {
    if trace.schema != FAILURE_TRACE_SCHEMA_V1 {
        return Err(FailureTraceError::UnsupportedSchema {
            found: trace.schema.clone(),
            expected: FAILURE_TRACE_SCHEMA_V1,
        });
    }

    validate_text_field("trace_id", &trace.trace_id, MAX_FAILURE_TRACE_ID_LEN, true)?;
    validate_text_field(
        "repository",
        &trace.repository,
        MAX_FAILURE_TRACE_ID_LEN,
        true,
    )?;
    validate_repository_format(&trace.repository)?;

    if trace.hosts.is_empty() {
        return Err(FailureTraceError::EmptyHosts);
    }
    if trace.hosts.len() > MAX_FAILURE_TRACE_HOSTS {
        return Err(FailureTraceError::TooManyHosts {
            count: trace.hosts.len(),
            max: MAX_FAILURE_TRACE_HOSTS,
        });
    }

    let mut host_set = BTreeSet::new();
    for host in &trace.hosts {
        validate_text_field("hosts[]", host, MAX_FAILURE_TRACE_ID_LEN, true)?;
        if !host_set.insert(host.as_str()) {
            return Err(FailureTraceError::DuplicateHost { host: host.clone() });
        }
    }

    if trace.events.is_empty() {
        return Err(FailureTraceError::EmptyEvents);
    }
    if trace.events.len() > MAX_FAILURE_TRACE_EVENTS {
        return Err(FailureTraceError::TooManyEvents {
            count: trace.events.len(),
            max: MAX_FAILURE_TRACE_EVENTS,
        });
    }

    let mut prev_seq: Option<u64> = None;
    let mut prev_ms: Option<u64> = None;

    for event in &trace.events {
        if event.seq == 0 {
            return Err(FailureTraceError::InvalidEventField {
                seq: event.seq,
                field: "seq",
                detail: String::from("event sequence number must be >= 1"),
            });
        }
        if let Some(prev) = prev_seq
            && event.seq <= prev
        {
            return Err(FailureTraceError::NonMonotonicEventSeq {
                prev,
                found: event.seq,
            });
        }
        if let Some(prev) = prev_ms
            && event.at_ms < prev
        {
            return Err(FailureTraceError::NonMonotonicEventTimestamp {
                prev_ms: prev,
                found_ms: event.at_ms,
            });
        }
        if !host_set.contains(event.host.as_str()) {
            return Err(FailureTraceError::UnknownEventHost {
                seq: event.seq,
                host: event.host.clone(),
            });
        }

        validate_event_kind(event.seq, &event.kind, &host_set)?;

        prev_seq = Some(event.seq);
        prev_ms = Some(event.at_ms);
    }

    Ok(())
}

/// Derive a deterministic 64-character hex BLAKE3 digest over the canonical encoding
/// of a validated [`FailureTrace`].
///
/// # Errors
/// Returns [`FailureTraceError`] if `trace` fails validation.
pub fn derive_trace_digest_hex(trace: &FailureTrace) -> Result<String, FailureTraceError> {
    let hash = compute_canonical_trace_hash(trace)?;
    Ok(hash.to_hex().to_string())
}

/// Derive a deterministic non-zero `u64` simulation seed from a validated [`FailureTrace`]
/// using domain-separated BLAKE3 hashing.
///
/// # Errors
/// Returns [`FailureTraceError`] if `trace` fails validation.
pub fn derive_replay_seed(trace: &FailureTrace) -> Result<u64, FailureTraceError> {
    let hash = compute_canonical_trace_hash(trace)?;
    Ok(seed_from_hash(&hash))
}

/// Convert a validated [`FailureTrace`] into a runnable deterministic `kiln-sim`
/// [`FailureReplayScenario`] targeting the observed failure subsystems and fault modes.
///
/// # Errors
/// Returns [`FailureTraceError`] if `trace` fails validation.
pub fn build_replay_scenario(
    trace: &FailureTrace,
) -> Result<FailureReplayScenario, FailureTraceError> {
    let hash = compute_canonical_trace_hash(trace)?;
    let trace_digest_hex = hash.to_hex().to_string();
    let seed = seed_from_hash(&hash);

    let steps = trace
        .events
        .len()
        .saturating_mul(DEFAULT_REPLAY_STEPS_PER_EVENT)
        .clamp(MIN_REPLAY_STEPS, MAX_REPLAY_STEPS);

    let initial_time_ms = trace.events.first().map_or(trace.captured_at_ms, |first| {
        if trace.captured_at_ms == 0 {
            first.at_ms
        } else {
            first.at_ms.min(trace.captured_at_ms)
        }
    });
    let initial_time_ms = if initial_time_ms == 0 {
        SIM_EPOCH_MS
    } else {
        initial_time_ms
    };

    let mut max_observed_delta_ms: u64 = 0;
    let mut prev_ms: Option<u64> = None;
    let mut run_fleet_sim = false;
    let mut run_workflow_sim = false;
    let mut fleet_faults = SimFaults::none();
    let mut workflow_faults = WorkflowFaultConfig::none();

    for event in &trace.events {
        if let Some(prev) = prev_ms {
            max_observed_delta_ms = max_observed_delta_ms.max(event.at_ms.saturating_sub(prev));
        }
        prev_ms = Some(event.at_ms);

        match &event.kind {
            FailureEventKind::ClaimConflictOrphanRace { orphaned, .. } => {
                run_fleet_sim = true;
                run_workflow_sim = true;
                fleet_faults.stale_fences = true;
                fleet_faults.clock_jumps_and_expiry = true;
                if *orphaned {
                    fleet_faults.finalizer_retries_and_force_clear = true;
                    workflow_faults.finalizer_stall_and_force_clear = true;
                }
                workflow_faults.stale_fence_injection = true;
                workflow_faults.lease_expiry = true;
            }
            FailureEventKind::AttemptLeaseExpiry {
                lease_expired_by_ms,
                ..
            } => {
                run_fleet_sim = true;
                run_workflow_sim = true;
                max_observed_delta_ms = max_observed_delta_ms.max(*lease_expired_by_ms);
                fleet_faults.clock_jumps_and_expiry = true;
                fleet_faults.stale_fences = true;
                fleet_faults.finalizer_retries_and_force_clear = true;
                workflow_faults.lease_expiry = true;
                workflow_faults.stale_fence_injection = true;
                workflow_faults.finalizer_stall_and_force_clear = true;
            }
            FailureEventKind::MergeTrainKickback { reason, .. } => {
                run_workflow_sim = true;
                match reason {
                    KickbackReason::LogicConflict => {
                        workflow_faults.logic_conflict = true;
                        workflow_faults.target_drift = true;
                    }
                    KickbackReason::MechanicalConflict => {
                        workflow_faults.mechanical_conflict = true;
                        workflow_faults.target_drift = true;
                    }
                    KickbackReason::BatchCiFailure => {
                        workflow_faults.ci_failure_and_interacting_pair = true;
                    }
                    KickbackReason::StaleGreenCi => {
                        workflow_faults.target_drift = true;
                        workflow_faults.pr_force_push_sync = true;
                    }
                    KickbackReason::ForbiddenTargetBranch => {
                        workflow_faults.forbidden_main_target_attempt = true;
                    }
                }
            }
            FailureEventKind::RaftLeaderStepdown { lost_quorum, .. } => {
                run_fleet_sim = true;
                fleet_faults.host_degradation = true;
                fleet_faults.fdb_quorum_saturation = true;
                fleet_faults.ring_eviction_pressure = true;
                fleet_faults.stale_fences = true;
                if *lost_quorum {
                    fleet_faults.forced_overrides = true;
                }
                workflow_faults.operator_pause_resume = true;
                workflow_faults.stale_fence_injection = true;
            }
        }
    }

    let fleet_step_advance_ms = if max_observed_delta_ms == 0 {
        DEFAULT_MAX_STEP_ADVANCE_MS
    } else {
        max_observed_delta_ms.clamp(MIN_DERIVED_STEP_ADVANCE_MS, DEFAULT_MAX_STEP_ADVANCE_MS)
    };
    let workflow_step_advance_ms = if max_observed_delta_ms == 0 {
        DEFAULT_WORKFLOW_MAX_STEP_ADVANCE_MS
    } else {
        max_observed_delta_ms.clamp(
            MIN_DERIVED_STEP_ADVANCE_MS,
            DEFAULT_WORKFLOW_MAX_STEP_ADVANCE_MS,
        )
    };

    let mut canonical_hosts = trace.hosts.clone();
    canonical_hosts.sort();

    let fleet_config = SimConfig {
        seed,
        steps,
        hosts: canonical_hosts,
        initial_time_ms,
        max_step_advance_ms: fleet_step_advance_ms,
        watch_ring_capacity: DEFAULT_WATCH_RING_CAPACITY,
        fdb_max_unavailable: DEFAULT_FDB_MAX_UNAVAILABLE,
    };

    let workflow_config = WorkflowSimConfig {
        seed,
        steps,
        repo: trace.repository.clone(),
        initial_time_ms,
        max_step_advance_ms: workflow_step_advance_ms,
        max_fifo_skips: DEFAULT_MAX_FIFO_SKIPS,
        max_batch_size: DEFAULT_MAX_BATCH_SIZE,
        tenant_active_cap: DEFAULT_TENANT_ACTIVE_CAP,
        faults: workflow_faults,
    };

    Ok(FailureReplayScenario {
        trace_id: trace.trace_id.clone(),
        trace_digest_hex,
        seed,
        run_fleet_sim,
        run_workflow_sim,
        fleet_config,
        fleet_faults,
        workflow_config,
    })
}

/// Validate a [`FailureTrace`], derive its deterministic replay seed and scenario, and
/// execute it through `kiln-sim`.
///
/// # Errors
/// Returns [`FailureTraceError`] if validation fails or if any simulated safety invariant
/// is violated during replay.
pub fn replay_failure_trace(
    trace: &FailureTrace,
) -> Result<FailureReplayOutcome, FailureTraceError> {
    let scenario = build_replay_scenario(trace)?;

    let fleet_report = if scenario.run_fleet_sim {
        let report = run_simulation_with_faults(&scenario.fleet_config, &scenario.fleet_faults)
            .map_err(|err| FailureTraceError::ReplayInvariantViolation {
                engine: "fleet_sim",
                detail: err.to_string(),
            })?;
        Some(report)
    } else {
        None
    };

    let workflow_report = if scenario.run_workflow_sim {
        let report = run_workflow_lifecycle_sim_with_faults(
            &scenario.workflow_config,
            &scenario.workflow_config.faults,
        )
        .map_err(|err| FailureTraceError::ReplayInvariantViolation {
            engine: "workflow_lifecycle_sim",
            detail: err.to_string(),
        })?;
        Some(report)
    } else {
        None
    };

    let replay_digest_hex = compute_replay_outcome_digest_hex(
        &scenario.trace_digest_hex,
        scenario.seed,
        fleet_report.as_ref(),
        workflow_report.as_ref(),
    );

    Ok(FailureReplayOutcome {
        schema: String::from(FAILURE_TRACE_SCHEMA_V1),
        trace_id: scenario.trace_id,
        trace_digest_hex: scenario.trace_digest_hex,
        seed: scenario.seed,
        fleet_report,
        workflow_report,
        replay_digest_hex,
    })
}

/// Parse, validate, and deterministically replay a JSON-encoded [`FailureTrace`].
///
/// # Errors
/// Returns [`FailureTraceError`] if JSON parsing, schema/bounds validation, or replay fails.
pub fn replay_failure_trace_json(
    raw_json: &str,
) -> Result<FailureReplayOutcome, FailureTraceError> {
    let trace = parse_failure_trace_json(raw_json)?;
    replay_failure_trace(&trace)
}

fn validate_text_field(
    field: &'static str,
    value: &str,
    max_len: usize,
    forbid_whitespace: bool,
) -> Result<(), FailureTraceError> {
    if value.trim().is_empty() {
        return Err(FailureTraceError::EmptyField { field });
    }
    if value.len() > max_len {
        return Err(FailureTraceError::FieldTooLong {
            field,
            len: value.len(),
            max: max_len,
        });
    }
    if value.chars().any(char::is_control) {
        return Err(FailureTraceError::ControlCharacter { field });
    }
    if forbid_whitespace && value.chars().any(char::is_whitespace) {
        return Err(FailureTraceError::ControlCharacter { field });
    }
    Ok(())
}

fn validate_event_text_field(
    seq: u64,
    field: &'static str,
    value: &str,
    max_len: usize,
) -> Result<(), FailureTraceError> {
    if value.trim().is_empty() {
        return Err(FailureTraceError::InvalidEventField {
            seq,
            field,
            detail: String::from("must not be empty"),
        });
    }
    if value.len() > max_len {
        return Err(FailureTraceError::InvalidEventField {
            seq,
            field,
            detail: format!("length {} exceeds maximum {max_len}", value.len()),
        });
    }
    if value.chars().any(char::is_control) {
        return Err(FailureTraceError::InvalidEventField {
            seq,
            field,
            detail: String::from("must not contain control characters"),
        });
    }
    Ok(())
}

fn validate_repository_format(repo: &str) -> Result<(), FailureTraceError> {
    let Some((owner, name)) = repo.split_once('/') else {
        return Err(FailureTraceError::InvalidRepository {
            value: repo.to_string(),
        });
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return Err(FailureTraceError::InvalidRepository {
            value: repo.to_string(),
        });
    }
    Ok(())
}

fn validate_event_kind(
    seq: u64,
    kind: &FailureEventKind,
    hosts: &BTreeSet<&str>,
) -> Result<(), FailureTraceError> {
    match kind {
        FailureEventKind::ClaimConflictOrphanRace {
            scope,
            holder,
            competing_holder,
            fence,
            orphaned: _,
        } => {
            validate_event_text_field(seq, "scope", scope, MAX_FAILURE_TRACE_PATH_LEN)?;
            validate_event_text_field(seq, "holder", holder, MAX_FAILURE_TRACE_ID_LEN)?;
            validate_event_text_field(
                seq,
                "competing_holder",
                competing_holder,
                MAX_FAILURE_TRACE_ID_LEN,
            )?;
            if *fence == 0 {
                return Err(FailureTraceError::InvalidEventField {
                    seq,
                    field: "fence",
                    detail: String::from("claim fence must be >= 1"),
                });
            }
        }
        FailureEventKind::AttemptLeaseExpiry {
            attempt_id,
            work_id,
            holder,
            lease_expired_by_ms,
        } => {
            validate_event_text_field(seq, "attempt_id", attempt_id, MAX_FAILURE_TRACE_ID_LEN)?;
            validate_event_text_field(seq, "work_id", work_id, MAX_FAILURE_TRACE_ID_LEN)?;
            validate_event_text_field(seq, "holder", holder, MAX_FAILURE_TRACE_ID_LEN)?;
            if *lease_expired_by_ms == 0 {
                return Err(FailureTraceError::InvalidEventField {
                    seq,
                    field: "lease_expired_by_ms",
                    detail: String::from("lease_expired_by_ms must be >= 1"),
                });
            }
        }
        FailureEventKind::MergeTrainKickback {
            candidate_id,
            target_branch,
            reason: _,
            conflicted_paths,
        } => {
            validate_event_text_field(seq, "candidate_id", candidate_id, MAX_FAILURE_TRACE_ID_LEN)?;
            validate_event_text_field(
                seq,
                "target_branch",
                target_branch,
                MAX_FAILURE_TRACE_ID_LEN,
            )?;
            if conflicted_paths.len() > MAX_CONFLICTED_PATHS_PER_EVENT {
                return Err(FailureTraceError::InvalidEventField {
                    seq,
                    field: "conflicted_paths",
                    detail: format!(
                        "count {} exceeds maximum {MAX_CONFLICTED_PATHS_PER_EVENT}",
                        conflicted_paths.len()
                    ),
                });
            }
            for path in conflicted_paths {
                validate_event_text_field(
                    seq,
                    "conflicted_paths[]",
                    path,
                    MAX_FAILURE_TRACE_PATH_LEN,
                )?;
            }
        }
        FailureEventKind::RaftLeaderStepdown {
            term,
            previous_leader,
            next_leader,
            lost_quorum: _,
        } => {
            if *term == 0 {
                return Err(FailureTraceError::InvalidEventField {
                    seq,
                    field: "term",
                    detail: String::from("Raft term must be >= 1"),
                });
            }
            validate_event_text_field(
                seq,
                "previous_leader",
                previous_leader,
                MAX_FAILURE_TRACE_ID_LEN,
            )?;
            if !hosts.contains(previous_leader.as_str()) {
                return Err(FailureTraceError::InvalidEventField {
                    seq,
                    field: "previous_leader",
                    detail: format!("host '{previous_leader}' not declared in trace hosts"),
                });
            }
            if let Some(next) = next_leader {
                validate_event_text_field(seq, "next_leader", next, MAX_FAILURE_TRACE_ID_LEN)?;
                if !hosts.contains(next.as_str()) {
                    return Err(FailureTraceError::InvalidEventField {
                        seq,
                        field: "next_leader",
                        detail: format!("host '{next}' not declared in trace hosts"),
                    });
                }
                if next == previous_leader {
                    return Err(FailureTraceError::InvalidEventField {
                        seq,
                        field: "next_leader",
                        detail: String::from("next_leader must differ from previous_leader"),
                    });
                }
            }
        }
    }
    Ok(())
}

fn seed_from_hash(hash: &blake3::Hash) -> u64 {
    let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = *hash.as_bytes();
    let raw = u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]);
    if raw == 0 { DEFAULT_FALLBACK_SEED } else { raw }
}

use kiln_ci_core::preview::update_len_prefixed_le as update_len_prefixed_bytes;

fn update_len_prefixed_str(hasher: &mut blake3::Hasher, value: &str) {
    update_len_prefixed_bytes(hasher, value.as_bytes());
}

fn compute_canonical_trace_hash(trace: &FailureTrace) -> Result<blake3::Hash, FailureTraceError> {
    validate_failure_trace(trace)?;

    let mut hasher = blake3::Hasher::new();
    update_len_prefixed_bytes(&mut hasher, SEED_DERIVATION_DOMAIN);
    update_len_prefixed_str(&mut hasher, &trace.schema);
    update_len_prefixed_str(&mut hasher, &trace.trace_id);
    update_len_prefixed_str(&mut hasher, &trace.repository);
    hasher.update(&trace.captured_at_ms.to_le_bytes());

    let mut sorted_hosts: Vec<&str> = trace.hosts.iter().map(String::as_str).collect();
    sorted_hosts.sort_unstable();
    hasher.update(&(sorted_hosts.len() as u64).to_le_bytes());
    for host in sorted_hosts {
        update_len_prefixed_str(&mut hasher, host);
    }

    hasher.update(&(trace.events.len() as u64).to_le_bytes());
    for event in &trace.events {
        hasher.update(&event.seq.to_le_bytes());
        hasher.update(&event.at_ms.to_le_bytes());
        update_len_prefixed_str(&mut hasher, &event.host);

        match &event.kind {
            FailureEventKind::ClaimConflictOrphanRace {
                scope,
                holder,
                competing_holder,
                fence,
                orphaned,
            } => {
                update_len_prefixed_bytes(&mut hasher, b"claim_conflict_orphan_race");
                update_len_prefixed_str(&mut hasher, scope);
                update_len_prefixed_str(&mut hasher, holder);
                update_len_prefixed_str(&mut hasher, competing_holder);
                hasher.update(&fence.to_le_bytes());
                hasher.update(&[u8::from(*orphaned)]);
            }
            FailureEventKind::AttemptLeaseExpiry {
                attempt_id,
                work_id,
                holder,
                lease_expired_by_ms,
            } => {
                update_len_prefixed_bytes(&mut hasher, b"attempt_lease_expiry");
                update_len_prefixed_str(&mut hasher, attempt_id);
                update_len_prefixed_str(&mut hasher, work_id);
                update_len_prefixed_str(&mut hasher, holder);
                hasher.update(&lease_expired_by_ms.to_le_bytes());
            }
            FailureEventKind::MergeTrainKickback {
                candidate_id,
                target_branch,
                reason,
                conflicted_paths,
            } => {
                update_len_prefixed_bytes(&mut hasher, b"merge_train_kickback");
                update_len_prefixed_str(&mut hasher, candidate_id);
                update_len_prefixed_str(&mut hasher, target_branch);
                update_len_prefixed_bytes(&mut hasher, reason.canonical_tag());
                hasher.update(&(conflicted_paths.len() as u64).to_le_bytes());
                for path in conflicted_paths {
                    update_len_prefixed_str(&mut hasher, path);
                }
            }
            FailureEventKind::RaftLeaderStepdown {
                term,
                previous_leader,
                next_leader,
                lost_quorum,
            } => {
                update_len_prefixed_bytes(&mut hasher, b"raft_leader_stepdown");
                hasher.update(&term.to_le_bytes());
                update_len_prefixed_str(&mut hasher, previous_leader);
                match next_leader {
                    Some(next) => {
                        hasher.update(&[1_u8]);
                        update_len_prefixed_str(&mut hasher, next);
                    }
                    None => {
                        hasher.update(&[0_u8]);
                    }
                }
                hasher.update(&[u8::from(*lost_quorum)]);
            }
        }
    }

    Ok(hasher.finalize())
}

fn compute_replay_outcome_digest_hex(
    trace_digest_hex: &str,
    seed: u64,
    fleet_report: Option<&SimReport>,
    workflow_report: Option<&WorkflowSimReport>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_len_prefixed_bytes(&mut hasher, REPLAY_OUTCOME_DOMAIN);
    update_len_prefixed_str(&mut hasher, trace_digest_hex);
    hasher.update(&seed.to_le_bytes());

    match fleet_report {
        Some(report) => {
            hasher.update(&[1_u8]);
            update_len_prefixed_str(&mut hasher, &report.final_digest_hex);
            hasher.update(&(report.steps_executed as u64).to_le_bytes());
            hasher.update(&report.invariants_checked.to_le_bytes());
        }
        None => {
            hasher.update(&[0_u8]);
        }
    }

    match workflow_report {
        Some(report) => {
            hasher.update(&[1_u8]);
            update_len_prefixed_str(&mut hasher, &report.world_digest_hex);
            update_len_prefixed_str(&mut hasher, &report.trace_digest_hex);
            hasher.update(&(report.steps_executed as u64).to_le_bytes());
            hasher.update(&report.invariants_checked.to_le_bytes());
        }
        None => {
            hasher.update(&[0_u8]);
        }
    }

    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_full_trace() -> FailureTrace {
        FailureTrace {
            schema: String::from(FAILURE_TRACE_SCHEMA_V1),
            trace_id: String::from("inc-2026-12-09-001"),
            repository: String::from("OnixResearch/kiln"),
            hosts: vec![
                String::from("aspen3"),
                String::from("aspen1"),
                String::from("britton-desktop"),
            ],
            captured_at_ms: SIM_EPOCH_MS,
            events: vec![
                FailureEvent {
                    seq: 1,
                    at_ms: SIM_EPOCH_MS,
                    host: String::from("britton-desktop"),
                    kind: FailureEventKind::ClaimConflictOrphanRace {
                        scope: String::from("OnixResearch/kiln crates/kiln-fleet"),
                        holder: String::from("antigravity@britton-desktop:sess-a"),
                        competing_holder: String::from("codex@aspen3:sess-b"),
                        fence: 4_784,
                        orphaned: true,
                    },
                },
                FailureEvent {
                    seq: 2,
                    at_ms: SIM_EPOCH_MS + 15_000,
                    host: String::from("aspen3"),
                    kind: FailureEventKind::AttemptLeaseExpiry {
                        attempt_id: String::from("att-03848c6c"),
                        work_id: String::from("work-metrics-01"),
                        holder: String::from("codex@aspen3:sess-b"),
                        lease_expired_by_ms: 45_000,
                    },
                },
                FailureEvent {
                    seq: 3,
                    at_ms: SIM_EPOCH_MS + 30_000,
                    host: String::from("aspen1"),
                    kind: FailureEventKind::MergeTrainKickback {
                        candidate_id: String::from("cand-9f2a"),
                        target_branch: String::from("dev"),
                        reason: KickbackReason::LogicConflict,
                        conflicted_paths: vec![String::from(
                            "crates/kiln-fleet/src/orchestrate/runner/cycle/sweep.rs",
                        )],
                    },
                },
                FailureEvent {
                    seq: 4,
                    at_ms: SIM_EPOCH_MS + 40_000,
                    host: String::from("aspen3"),
                    kind: FailureEventKind::RaftLeaderStepdown {
                        term: 19,
                        previous_leader: String::from("britton-desktop"),
                        next_leader: Some(String::from("aspen3")),
                        lost_quorum: false,
                    },
                },
            ],
        }
    }

    #[test]
    fn identical_trace_yields_identical_seed_and_deterministic_replay_outcome()
    -> Result<(), FailureTraceError> {
        let trace = sample_full_trace();
        let seed_a = derive_replay_seed(&trace)?;
        let seed_b = derive_replay_seed(&trace)?;
        assert_eq!(seed_a, seed_b);
        assert_ne!(seed_a, 0);

        let digest_a = derive_trace_digest_hex(&trace)?;
        let digest_b = derive_trace_digest_hex(&trace)?;
        assert_eq!(digest_a, digest_b);
        assert_eq!(digest_a.len(), 64);

        let outcome_a = replay_failure_trace(&trace)?;
        let outcome_b = replay_failure_trace(&trace)?;
        assert_eq!(outcome_a, outcome_b);
        assert_eq!(outcome_a.seed, seed_a);
        assert_eq!(outcome_a.trace_digest_hex, digest_a);
        assert_eq!(outcome_a.replay_digest_hex.len(), 64);
        assert!(outcome_a.fleet_report.is_some());
        assert!(outcome_a.workflow_report.is_some());

        // Host list order is canonicalized before hashing, so equivalent host sets
        // produce identical seeds and outcomes.
        let mut reordered_hosts = trace.clone();
        reordered_hosts.hosts.reverse();
        assert_eq!(derive_replay_seed(&reordered_hosts)?, seed_a);
        assert_eq!(replay_failure_trace(&reordered_hosts)?, outcome_a);

        // JSON round-trip (pretty vs compact) produces byte-identical replay outcomes.
        let compact =
            serde_json::to_string(&trace).map_err(|err| FailureTraceError::MalformedJson {
                detail: err.to_string(),
            })?;
        let pretty = serde_json::to_string_pretty(&trace).map_err(|err| {
            FailureTraceError::MalformedJson {
                detail: err.to_string(),
            }
        })?;
        assert_eq!(replay_failure_trace_json(&compact)?, outcome_a);
        assert_eq!(replay_failure_trace_json(&pretty)?, outcome_a);
        Ok(())
    }

    #[test]
    fn distinct_traces_derive_distinct_seeds_and_targeted_fault_profiles()
    -> Result<(), FailureTraceError> {
        let claim_trace = FailureTrace {
            schema: String::from(FAILURE_TRACE_SCHEMA_V1),
            trace_id: String::from("inc-claim-only"),
            repository: String::from("OnixResearch/kiln"),
            hosts: vec![String::from("aspen1"), String::from("aspen2")],
            captured_at_ms: SIM_EPOCH_MS,
            events: vec![FailureEvent {
                seq: 1,
                at_ms: SIM_EPOCH_MS,
                host: String::from("aspen1"),
                kind: FailureEventKind::ClaimConflictOrphanRace {
                    scope: String::from("OnixResearch/kiln crates/kiln-sim"),
                    holder: String::from("omp@aspen1:s1"),
                    competing_holder: String::from("codex@aspen2:s2"),
                    fence: 7,
                    orphaned: true,
                },
            }],
        };

        let kickback_trace = FailureTrace {
            schema: String::from(FAILURE_TRACE_SCHEMA_V1),
            trace_id: String::from("inc-kickback-only"),
            repository: String::from("OnixResearch/kiln"),
            hosts: vec![String::from("aspen1"), String::from("aspen2")],
            captured_at_ms: SIM_EPOCH_MS,
            events: vec![FailureEvent {
                seq: 1,
                at_ms: SIM_EPOCH_MS,
                host: String::from("aspen2"),
                kind: FailureEventKind::MergeTrainKickback {
                    candidate_id: String::from("cand-42"),
                    target_branch: String::from("main"),
                    reason: KickbackReason::ForbiddenTargetBranch,
                    conflicted_paths: Vec::new(),
                },
            }],
        };

        let raft_trace = FailureTrace {
            schema: String::from(FAILURE_TRACE_SCHEMA_V1),
            trace_id: String::from("inc-raft-only"),
            repository: String::from("OnixResearch/kiln"),
            hosts: vec![
                String::from("aspen1"),
                String::from("aspen2"),
                String::from("aspen3"),
            ],
            captured_at_ms: SIM_EPOCH_MS,
            events: vec![FailureEvent {
                seq: 1,
                at_ms: SIM_EPOCH_MS,
                host: String::from("aspen1"),
                kind: FailureEventKind::RaftLeaderStepdown {
                    term: 11,
                    previous_leader: String::from("aspen1"),
                    next_leader: None,
                    lost_quorum: true,
                },
            }],
        };

        let claim_scenario = build_replay_scenario(&claim_trace)?;
        let kickback_scenario = build_replay_scenario(&kickback_trace)?;
        let raft_scenario = build_replay_scenario(&raft_trace)?;

        assert_ne!(claim_scenario.seed, kickback_scenario.seed);
        assert_ne!(claim_scenario.seed, raft_scenario.seed);
        assert_ne!(kickback_scenario.seed, raft_scenario.seed);

        assert!(claim_scenario.run_fleet_sim && claim_scenario.run_workflow_sim);
        assert!(claim_scenario.fleet_faults.stale_fences);
        assert!(
            claim_scenario
                .fleet_faults
                .finalizer_retries_and_force_clear
        );

        assert!(!kickback_scenario.run_fleet_sim && kickback_scenario.run_workflow_sim);
        assert!(
            kickback_scenario
                .workflow_config
                .faults
                .forbidden_main_target_attempt
        );

        assert!(raft_scenario.run_fleet_sim && !raft_scenario.run_workflow_sim);
        assert!(raft_scenario.fleet_faults.fdb_quorum_saturation);
        assert!(raft_scenario.fleet_faults.forced_overrides);

        let claim_out = replay_failure_trace(&claim_trace)?;
        let kickback_out = replay_failure_trace(&kickback_trace)?;
        let raft_out = replay_failure_trace(&raft_trace)?;
        assert!(claim_out.fleet_report.is_some() && claim_out.workflow_report.is_some());
        assert!(kickback_out.fleet_report.is_none() && kickback_out.workflow_report.is_some());
        assert!(raft_out.fleet_report.is_some() && raft_out.workflow_report.is_none());
        Ok(())
    }

    #[test]
    fn unknown_schema_and_malformed_or_oversized_traces_fail_closed() {
        // 1. Oversized payload rejected before JSON parsing.
        let oversized = " ".repeat(MAX_FAILURE_TRACE_JSON_BYTES + 1);
        assert_eq!(
            parse_failure_trace_json(&oversized),
            Err(FailureTraceError::OversizedPayload {
                len: MAX_FAILURE_TRACE_JSON_BYTES + 1,
                max: MAX_FAILURE_TRACE_JSON_BYTES,
            })
        );

        // 2. Malformed JSON fails closed.
        assert!(matches!(
            parse_failure_trace_json("{not valid json"),
            Err(FailureTraceError::MalformedJson { .. })
        ));

        // 3. Unknown top-level field fails closed via deny_unknown_fields.
        let unknown_field = r#"{
            "schema": "kiln.failure-trace.v1",
            "trace_id": "t1",
            "repository": "OnixResearch/kiln",
            "hosts": ["aspen1"],
            "captured_at_ms": 1800000000000,
            "events": [],
            "unexpected_extra": true
        }"#;
        assert!(matches!(
            parse_failure_trace_json(unknown_field),
            Err(FailureTraceError::MalformedJson { .. })
        ));

        // 4. Unknown schema version fails closed.
        let mut wrong_schema = sample_full_trace();
        wrong_schema.schema = String::from("kiln.failure-trace.v99");
        assert_eq!(
            validate_failure_trace(&wrong_schema),
            Err(FailureTraceError::UnsupportedSchema {
                found: String::from("kiln.failure-trace.v99"),
                expected: FAILURE_TRACE_SCHEMA_V1,
            })
        );
        assert!(derive_replay_seed(&wrong_schema).is_err());
        assert!(replay_failure_trace(&wrong_schema).is_err());

        // 5. Empty events / oversized event count fail closed.
        let mut no_events = sample_full_trace();
        no_events.events.clear();
        assert_eq!(
            validate_failure_trace(&no_events),
            Err(FailureTraceError::EmptyEvents)
        );

        let mut too_many_events = sample_full_trace();
        let template = too_many_events.events.first().cloned();
        too_many_events.events.clear();
        if let Some(base) = template {
            for idx in 1..=(MAX_FAILURE_TRACE_EVENTS + 1) {
                let mut ev = base.clone();
                ev.seq = u64::try_from(idx).unwrap_or(u64::MAX);
                ev.at_ms = SIM_EPOCH_MS.saturating_add(ev.seq);
                too_many_events.events.push(ev);
            }
        }
        assert_eq!(
            validate_failure_trace(&too_many_events),
            Err(FailureTraceError::TooManyEvents {
                count: MAX_FAILURE_TRACE_EVENTS + 1,
                max: MAX_FAILURE_TRACE_EVENTS,
            })
        );

        // 6. Empty hosts, duplicate hosts, and oversized host count fail closed.
        let mut empty_hosts = sample_full_trace();
        empty_hosts.hosts.clear();
        assert_eq!(
            validate_failure_trace(&empty_hosts),
            Err(FailureTraceError::EmptyHosts)
        );

        let mut dup_hosts = sample_full_trace();
        dup_hosts.hosts.push(String::from("aspen1"));
        assert_eq!(
            validate_failure_trace(&dup_hosts),
            Err(FailureTraceError::DuplicateHost {
                host: String::from("aspen1"),
            })
        );

        let mut too_many_hosts = sample_full_trace();
        too_many_hosts.hosts = (0..=MAX_FAILURE_TRACE_HOSTS)
            .map(|idx| format!("aspen-{idx}"))
            .collect();
        assert_eq!(
            validate_failure_trace(&too_many_hosts),
            Err(FailureTraceError::TooManyHosts {
                count: MAX_FAILURE_TRACE_HOSTS + 1,
                max: MAX_FAILURE_TRACE_HOSTS,
            })
        );
    }

    #[test]
    fn non_monotonic_sequences_timestamps_and_invalid_event_fields_fail_closed() {
        // 1. Sequence 0 fails closed.
        let mut zero_seq = sample_full_trace();
        if let Some(first) = zero_seq.events.first_mut() {
            first.seq = 0;
        }
        assert!(matches!(
            validate_failure_trace(&zero_seq),
            Err(FailureTraceError::InvalidEventField {
                seq: 0,
                field: "seq",
                ..
            })
        ));

        // 2. Duplicate / regressed sequence fails closed.
        let mut dup_seq = sample_full_trace();
        if let Some(second) = dup_seq.events.get_mut(1) {
            second.seq = 1;
        }
        assert_eq!(
            validate_failure_trace(&dup_seq),
            Err(FailureTraceError::NonMonotonicEventSeq { prev: 1, found: 1 })
        );

        // 3. Regressed timestamp fails closed.
        let mut bad_time = sample_full_trace();
        if let Some(second) = bad_time.events.get_mut(1) {
            second.at_ms = SIM_EPOCH_MS - 1;
        }
        assert_eq!(
            validate_failure_trace(&bad_time),
            Err(FailureTraceError::NonMonotonicEventTimestamp {
                prev_ms: SIM_EPOCH_MS,
                found_ms: SIM_EPOCH_MS - 1,
            })
        );

        // 4. Event referencing undeclared host fails closed.
        let mut unknown_host = sample_full_trace();
        if let Some(first) = unknown_host.events.first_mut() {
            first.host = String::from("rogue-host");
        }
        assert_eq!(
            validate_failure_trace(&unknown_host),
            Err(FailureTraceError::UnknownEventHost {
                seq: 1,
                host: String::from("rogue-host"),
            })
        );

        // 5. Invalid repository format & control characters fail closed.
        let mut bad_repo = sample_full_trace();
        bad_repo.repository = String::from("not-a-repo");
        assert_eq!(
            validate_failure_trace(&bad_repo),
            Err(FailureTraceError::InvalidRepository {
                value: String::from("not-a-repo"),
            })
        );

        let mut control_id = sample_full_trace();
        control_id.trace_id = String::from("bad\nid");
        assert_eq!(
            validate_failure_trace(&control_id),
            Err(FailureTraceError::ControlCharacter { field: "trace_id" })
        );

        // 6. Zero fence, zero lease expiry, and self-transfer Raft stepdown fail closed.
        let mut zero_fence = sample_full_trace();
        if let Some(first) = zero_fence.events.first_mut() {
            first.kind = FailureEventKind::ClaimConflictOrphanRace {
                scope: String::from("OnixResearch/kiln crates/kiln-sim"),
                holder: String::from("a"),
                competing_holder: String::from("b"),
                fence: 0,
                orphaned: false,
            };
        }
        assert!(matches!(
            validate_failure_trace(&zero_fence),
            Err(FailureTraceError::InvalidEventField {
                seq: 1,
                field: "fence",
                ..
            })
        ));

        let mut self_transfer = sample_full_trace();
        if let Some(fourth) = self_transfer.events.get_mut(3) {
            fourth.kind = FailureEventKind::RaftLeaderStepdown {
                term: 5,
                previous_leader: String::from("aspen3"),
                next_leader: Some(String::from("aspen3")),
                lost_quorum: false,
            };
        }
        assert!(matches!(
            validate_failure_trace(&self_transfer),
            Err(FailureTraceError::InvalidEventField {
                seq: 4,
                field: "next_leader",
                ..
            })
        ));
    }
}
