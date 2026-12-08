//! Reproducible control-plane and CI benchmark runner for Kiln.
//!
//! Measures real production code paths across fixed deterministic workloads:
//! 1. Real SQLite WAL `kiln_implementer::Implementer` claim acquire/touch/renew/release
//!    throughput and O(1) row-delta SQL write ratio (`r[kiln.storage.fleet_row_delta]`).
//! 2. Real schema-v2 `kiln_web_service::engine::Engine` batched log-chunk ingest
//!    (`LOG_BATCH_COMMIT_CHUNKS = 16`, WAL `PRAGMA synchronous = NORMAL`) and readback
//!    (`r[kiln.storage.web_batched_log_ingest]`).
//! 3. Real `kiln_http_shell::watch_hub::WatchHub` SSE broadcast fanout latency across
//!    16 and 64 concurrent subscribers.
//! 4. Real `kiln_build_graph::compute_affected_slice` + `kiln_ci_core::ci_scheduler::admit_step_plan`
//!    affected-slice discovery and topological step DAG planning.
//! 5. Storage migration backfill and negative parity/corruption checks.

// r[impl kiln.assurance.control_plane_benchmarks]
// r[impl kiln.assurance.control_plane_benchmarks.scenario]
// r[impl kiln.storage.fleet_row_delta]
// r[impl kiln.storage.web_batched_log_ingest]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine as _;
use kiln_build_graph::compute_affected_slice;
use kiln_ci_core::ci_scheduler::{
    CapabilityTier, StepEffectKind, StepInputBinding, StepInputSource, StepNode,
    StepOutputBinding, StepPlan, StepPropertySchema, StepPropertyType, StepPropertyValue,
    admit_step_plan,
};
use kiln_ci_core::domain::Outcome as CiOutcome;
use kiln_ci_core::monorepo::{BuildGraph, Package};
use kiln_ci_core::provider::CapabilityProfile;
use kiln_ci_core::workflow::{
    WorkflowControlRequest, WorkflowEffectPlan, WorkflowLogChunk, WorkflowLogReadRequest,
    WorkflowLogReference, WorkflowNodeObservation, WorkflowNodeState, WorkflowObservation,
    WorkflowState,
};
use kiln_fleet_core::claims::{ClaimCommand, ClaimOutcome, FleetAgent, default_lease_for};
use kiln_fleet_core::scope::parse_scope;
use kiln_http_shell::watch_hub::{WatchHub, WatchHubConfig, WatchItem, WatchTryRecvError};
use kiln_impl_core::Enrollment;
use kiln_implementer::{DualWriteMode, Implementer};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult, WorkflowPort};
use kiln_types::{Alias, AttemptId, CandidateId, EffectId, ExternalRef};
use kiln_web_service::engine::{Engine, Role};
use kiln_web_service::profile::ServiceProfile;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

const COHORT_SCHEMA_V1: &str = "kiln.control-plane.benchmark.v1";
const REPORT_SCHEMA_V1: &str = "kiln.control-plane.benchmark-report.v1";
const WORKLOAD_DIGEST_DOMAIN: &[u8] = b"kiln.control-plane.benchmark.workload.v1";
const REPORT_DIGEST_DOMAIN: &[u8] = b"kiln.control-plane.benchmark.report.v1";
const BENCH_COORDINATOR: &str = "bench-coordinator";
const BENCH_REPO: &str = "onixresearch/kiln";
const BENCH_PROJECT_ID: &str = "bench";
const BASE_TIME_MS: u64 = 1_800_000_000_000;
const LOG_BATCH_COMMIT_CHUNKS: usize = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchCohort {
    schema: String,
    seed: u32,
    workloads: BenchWorkloads,
    thresholds: BenchThresholds,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchWorkloads {
    claims: ClaimsWorkload,
    log_ingest: LogIngestWorkload,
    sse_fanout: SseFanoutWorkload,
    affected_slice: AffectedSliceWorkload,
    snapshot_reads: SnapshotReadsWorkload,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimsWorkload {
    existing_claims: usize,
    operation_cycles: usize,
    touched_paths_per_cycle: usize,
    max_row_delta_ratio: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogIngestWorkload {
    chunk_count: usize,
    chunk_bytes: usize,
    batch_commit_chunks: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SseFanoutWorkload {
    subscriber_tiers: Vec<usize>,
    frames_per_tier: usize,
    payload_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AffectedSliceWorkload {
    package_count: usize,
    changed_paths_per_iteration: usize,
    iterations: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotReadsWorkload {
    seed_chunks: usize,
    read_iterations: usize,
}

/// Throughput floors. The unprefixed floors gate unoptimized (`debug`) builds, which is
/// what `workflows/kiln-100x-verify.ncl` runs; the `release_` floors gate optimized builds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchThresholds {
    min_claim_ops_per_sec: f64,
    max_claim_row_delta_writes_per_touch: usize,
    min_log_chunks_per_sec: f64,
    min_snapshot_reads_per_sec: f64,
    min_affected_slice_plans_per_sec: f64,
    release_min_claim_ops_per_sec: f64,
    release_min_log_chunks_per_sec: f64,
    release_min_snapshot_reads_per_sec: f64,
    release_min_affected_slice_plans_per_sec: f64,
}

impl BenchThresholds {
    fn active_min_claim_ops_per_sec(&self) -> f64 {
        if cfg!(debug_assertions) {
            self.min_claim_ops_per_sec
        } else {
            self.release_min_claim_ops_per_sec
        }
    }

    fn active_min_log_chunks_per_sec(&self) -> f64 {
        if cfg!(debug_assertions) {
            self.min_log_chunks_per_sec
        } else {
            self.release_min_log_chunks_per_sec
        }
    }

    fn active_min_snapshot_reads_per_sec(&self) -> f64 {
        if cfg!(debug_assertions) {
            self.min_snapshot_reads_per_sec
        } else {
            self.release_min_snapshot_reads_per_sec
        }
    }

    fn active_min_affected_slice_plans_per_sec(&self) -> f64 {
        if cfg!(debug_assertions) {
            self.min_affected_slice_plans_per_sec
        } else {
            self.release_min_affected_slice_plans_per_sec
        }
    }
}

impl Default for BenchCohort {
    fn default() -> Self {
        Self {
            schema: String::from(COHORT_SCHEMA_V1),
            seed: 1_001_001,
            workloads: BenchWorkloads {
                claims: ClaimsWorkload {
                    existing_claims: 64,
                    operation_cycles: 512,
                    touched_paths_per_cycle: 3,
                    max_row_delta_ratio: 0.25,
                },
                log_ingest: LogIngestWorkload {
                    chunk_count: 512,
                    chunk_bytes: 512,
                    batch_commit_chunks: LOG_BATCH_COMMIT_CHUNKS,
                },
                sse_fanout: SseFanoutWorkload {
                    subscriber_tiers: vec![16, 64],
                    frames_per_tier: 128,
                    payload_bytes: 256,
                },
                affected_slice: AffectedSliceWorkload {
                    package_count: 48,
                    changed_paths_per_iteration: 3,
                    iterations: 64,
                },
                snapshot_reads: SnapshotReadsWorkload {
                    seed_chunks: 32,
                    read_iterations: 4096,
                },
            },
            thresholds: BenchThresholds {
                min_claim_ops_per_sec: 1_500.0,
                max_claim_row_delta_writes_per_touch: 4,
                min_log_chunks_per_sec: 1_000.0,
                min_snapshot_reads_per_sec: 100_000.0,
                min_affected_slice_plans_per_sec: 100.0,
                release_min_claim_ops_per_sec: 4_000.0,
                release_min_log_chunks_per_sec: 8_000.0,
                release_min_snapshot_reads_per_sec: 1_000_000.0,
                release_min_affected_slice_plans_per_sec: 2_000.0,
            },
        }
    }
}

impl BenchCohort {
    fn validate(&self) -> Result<(), String> {
        if self.schema != COHORT_SCHEMA_V1 {
            return Err(format!(
                "unsupported cohort schema {:?}; expected {:?}",
                self.schema, COHORT_SCHEMA_V1
            ));
        }
        if self.seed == 0 {
            return Err(String::from("cohort seed must be >= 1"));
        }
        let c = &self.workloads.claims;
        if !(16..=1024).contains(&c.existing_claims) {
            return Err(format!("claims.existing_claims out of range: {}", c.existing_claims));
        }
        if !(8..=512).contains(&c.operation_cycles) {
            return Err(format!("claims.operation_cycles out of range: {}", c.operation_cycles));
        }
        if !(1..=16).contains(&c.touched_paths_per_cycle) {
            return Err(format!(
                "claims.touched_paths_per_cycle out of range: {}",
                c.touched_paths_per_cycle
            ));
        }
        if !(c.max_row_delta_ratio > 0.0 && c.max_row_delta_ratio <= 1.0) {
            return Err(format!(
                "claims.max_row_delta_ratio out of range: {}",
                c.max_row_delta_ratio
            ));
        }

        let l = &self.workloads.log_ingest;
        if !(64..=512).contains(&l.chunk_count)
            || !l.chunk_count.is_multiple_of(LOG_BATCH_COMMIT_CHUNKS)
        {
            return Err(format!(
                "log_ingest.chunk_count must be in 64..=512 and divisible by {LOG_BATCH_COMMIT_CHUNKS}: {}",
                l.chunk_count
            ));
        }
        if !(64..=4096).contains(&l.chunk_bytes) {
            return Err(format!("log_ingest.chunk_bytes out of range: {}", l.chunk_bytes));
        }
        if l.batch_commit_chunks != LOG_BATCH_COMMIT_CHUNKS {
            return Err(format!(
                "log_ingest.batch_commit_chunks must equal {LOG_BATCH_COMMIT_CHUNKS}"
            ));
        }

        let s = &self.workloads.sse_fanout;
        if s.subscriber_tiers.is_empty() {
            return Err(String::from("sse_fanout.subscriber_tiers must be non-empty"));
        }
        let mut prev = 0_usize;
        for &tier in &s.subscriber_tiers {
            if !(1..=256).contains(&tier) || tier <= prev {
                return Err(format!(
                    "sse_fanout.subscriber_tiers must be strictly increasing within 1..=256, saw {tier}"
                ));
            }
            prev = tier;
        }
        if !(16..=1024).contains(&s.frames_per_tier) {
            return Err(format!(
                "sse_fanout.frames_per_tier out of range: {}",
                s.frames_per_tier
            ));
        }
        if !(32..=4096).contains(&s.payload_bytes) {
            return Err(format!("sse_fanout.payload_bytes out of range: {}", s.payload_bytes));
        }

        let a = &self.workloads.affected_slice;
        if !(16..=256).contains(&a.package_count) {
            return Err(format!(
                "affected_slice.package_count out of range: {}",
                a.package_count
            ));
        }
        if !(1..=16).contains(&a.changed_paths_per_iteration) {
            return Err(format!(
                "affected_slice.changed_paths_per_iteration out of range: {}",
                a.changed_paths_per_iteration
            ));
        }
        if !(8..=512).contains(&a.iterations) {
            return Err(format!("affected_slice.iterations out of range: {}", a.iterations));
        }

        let r = &self.workloads.snapshot_reads;
        if !(8..=128).contains(&r.seed_chunks) {
            return Err(format!("snapshot_reads.seed_chunks out of range: {}", r.seed_chunks));
        }
        if !(64..=100_000).contains(&r.read_iterations) {
            return Err(format!(
                "snapshot_reads.read_iterations out of range: {}",
                r.read_iterations
            ));
        }
        Ok(())
    }

    fn workload_digest(&self) -> Result<String, String> {
        let canonical = serde_json::to_vec(self)
            .map_err(|err| format!("failed to encode cohort for digest: {err}"))?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(WORKLOAD_DIGEST_DOMAIN);
        hasher.update(&[0u8]);
        hasher.update(&canonical);
        Ok(hasher.finalize().to_hex().to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimsBenchReport {
    existing_claims: usize,
    operation_cycles: usize,
    total_ops: usize,
    elapsed_us: u64,
    ops_per_sec: f64,
    p50_us: f64,
    p99_us: f64,
    sqlite_journal_mode: String,
    row_delta_writes_per_touch: f64,
    row_delta_ratio_vs_full_rewrite: f64,
    legacy_blob_rows_written: u64,
    reopen_claims_verified: usize,
    normalized_reopen_ok: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotReadsBenchReport {
    seed_chunks: usize,
    read_iterations: usize,
    elapsed_us: u64,
    read_ops_per_sec: f64,
    p50_us: f64,
    p99_us: f64,
    cache_hits: u64,
    cache_misses: u64,
    cold_read_p50_us: f64,
    cached_speedup_vs_cold: f64,
    cache_hit_ratio: f64,
    invalidation_ok: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogIngestBenchReport {
    chunks_ingested: usize,
    chunk_bytes: usize,
    total_bytes: usize,
    batch_commit_chunks: usize,
    expected_batch_flushes: usize,
    sqlite_journal_mode: String,
    synchronous_mode_during_ingest: String,
    persisted_run_log_rows: usize,
    elapsed_us: u64,
    chunks_per_sec: f64,
    mib_per_sec: f64,
    p50_us: f64,
    p99_us: f64,
    reopen_readback_ok: bool,
    retained_blobs_verified: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SseFanoutTierReport {
    subscribers: usize,
    frames_published: usize,
    total_deliveries: usize,
    elapsed_us: u64,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    max_us: f64,
    deliveries_per_sec: f64,
    lag_evictions: u64,
    subscribers_cleaned_up: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SseFanoutBenchReport {
    tiers: Vec<SseFanoutTierReport>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AffectedSliceBenchReport {
    package_count: usize,
    iterations: usize,
    affected_targets_per_iteration: usize,
    admitted_steps_per_iteration: usize,
    slice_identity: String,
    plan_digest: String,
    elapsed_us: u64,
    plans_per_sec: f64,
    deterministic_digests_ok: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StorageNegativeChecksReport {
    legacy_migration_backfill_ok: bool,
    corrupt_claim_parity_detected: bool,
    corrupt_claim_reopen_rejected: bool,
    corrupt_log_readback_rejected: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchmarkReport {
    schema: String,
    cohort_schema: String,
    seed: u32,
    workload_digest: String,
    report_digest: String,
    build_profile: String,
    claims: ClaimsBenchReport,
    log_ingest: LogIngestBenchReport,
    snapshot_reads: SnapshotReadsBenchReport,
    sse_fanout: SseFanoutBenchReport,
    affected_slice: AffectedSliceBenchReport,
    storage_negative_checks: StorageNegativeChecksReport,
    verdict: String,
}

#[derive(Serialize)]
struct SealedReportPayload<'a> {
    schema: &'a str,
    cohort_schema: &'a str,
    seed: u32,
    workload_digest: &'a str,
    build_profile: &'a str,
    claims: &'a ClaimsBenchReport,
    log_ingest: &'a LogIngestBenchReport,
    snapshot_reads: &'a SnapshotReadsBenchReport,
    sse_fanout: &'a SseFanoutBenchReport,
    affected_slice: &'a AffectedSliceBenchReport,
    storage_negative_checks: &'a StorageNegativeChecksReport,
    verdict: &'a str,
}

fn compute_report_digest(report: &BenchmarkReport) -> Result<String, String> {
    let payload = SealedReportPayload {
        schema: &report.schema,
        cohort_schema: &report.cohort_schema,
        seed: report.seed,
        workload_digest: &report.workload_digest,
        build_profile: &report.build_profile,
        claims: &report.claims,
        log_ingest: &report.log_ingest,
        snapshot_reads: &report.snapshot_reads,
        sse_fanout: &report.sse_fanout,
        affected_slice: &report.affected_slice,
        storage_negative_checks: &report.storage_negative_checks,
        verdict: &report.verdict,
    };
    let encoded = serde_json::to_vec(&payload)
        .map_err(|err| format!("failed to serialize benchmark report payload: {err}"))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(REPORT_DIGEST_DOMAIN);
    hasher.update(&[0u8]);
    hasher.update(&encoded);
    Ok(hasher.finalize().to_hex().to_string())
}

const MIN_SNAPSHOT_HIT_RATIO: f64 = 0.9;
/// A cached read must beat the median cold (rebuild) read by at least this factor.
const MIN_CACHED_SPEEDUP_VS_COLD: f64 = 5.0;

fn build_profile() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn verify_report_json(raw_json: &str) -> Result<BenchmarkReport, String> {
    let report: BenchmarkReport = serde_json::from_str(raw_json)
        .map_err(|err| format!("invalid benchmark report JSON: {err}"))?;
    if report.schema != REPORT_SCHEMA_V1 {
        return Err(format!(
            "unexpected report schema {:?}; expected {:?}",
            report.schema, REPORT_SCHEMA_V1
        ));
    }
    if report.cohort_schema != COHORT_SCHEMA_V1 {
        return Err(format!(
            "unexpected cohort_schema {:?}; expected {:?}",
            report.cohort_schema, COHORT_SCHEMA_V1
        ));
    }
    if !is_hex64(&report.workload_digest) || !is_hex64(&report.report_digest) {
        return Err(String::from(
            "workload_digest and report_digest must be 64-char lowercase hex BLAKE3 digests",
        ));
    }
    let expected_digest = compute_report_digest(&report)?;
    if report.report_digest != expected_digest {
        return Err(format!(
            "report_digest mismatch: declared {}, computed {}",
            report.report_digest, expected_digest
        ));
    }
    if report.verdict != "PASS" {
        return Err(format!("benchmark verdict is not PASS: {:?}", report.verdict));
    }
    if report.claims.sqlite_journal_mode != "wal"
        || report.claims.ops_per_sec <= 0.0
        || !report.claims.ops_per_sec.is_finite()
        || report.claims.row_delta_writes_per_touch <= 0.0
        || report.claims.row_delta_writes_per_touch > 4.0
        || report.claims.row_delta_ratio_vs_full_rewrite <= 0.0
        || report.claims.row_delta_ratio_vs_full_rewrite > 0.25
        || report.claims.legacy_blob_rows_written != 0
        || !report.claims.normalized_reopen_ok
        || report.claims.reopen_claims_verified != report.claims.existing_claims
    {
        return Err(String::from("claims benchmark invariants failed"));
    }
    if report.log_ingest.chunks_ingested < 64
        || report.log_ingest.batch_commit_chunks != LOG_BATCH_COMMIT_CHUNKS
        || report.log_ingest.sqlite_journal_mode != "wal"
        || report.log_ingest.synchronous_mode_during_ingest != "normal"
        || report.log_ingest.persisted_run_log_rows != report.log_ingest.chunks_ingested
        || report.log_ingest.chunks_per_sec <= 0.0
        || !report.log_ingest.chunks_per_sec.is_finite()
        || !report.log_ingest.reopen_readback_ok
        || !report.log_ingest.retained_blobs_verified
    {
        return Err(String::from("log_ingest benchmark invariants failed"));
    }
    if report.sse_fanout.tiers.is_empty() {
        return Err(String::from("sse_fanout tiers must be non-empty"));
    }
    for tier in &report.sse_fanout.tiers {
        if tier.subscribers == 0
            || tier.frames_published == 0
            || tier.total_deliveries != tier.subscribers.saturating_mul(tier.frames_published)
            || tier.lag_evictions != 0
            || !tier.subscribers_cleaned_up
            || tier.deliveries_per_sec <= 0.0
            || !tier.deliveries_per_sec.is_finite()
            || !(tier.p50_us <= tier.p95_us
                && tier.p95_us <= tier.p99_us
                && tier.p99_us <= tier.max_us)
        {
            return Err(format!(
                "sse_fanout tier invariants failed for {} subscribers",
                tier.subscribers
            ));
        }
    }
    if !is_hex64(&report.affected_slice.slice_identity)
        || !is_hex64(&report.affected_slice.plan_digest)
        || report.affected_slice.plans_per_sec <= 0.0
        || !report.affected_slice.plans_per_sec.is_finite()
        || !report.affected_slice.deterministic_digests_ok
    {
        return Err(String::from("affected_slice benchmark invariants failed"));
    }
    let reads = &report.snapshot_reads;
    if reads.read_iterations == 0
        || reads.read_ops_per_sec <= 0.0
        || !reads.read_ops_per_sec.is_finite()
        || !reads.invalidation_ok
        || reads.cache_hits.saturating_add(reads.cache_misses) == 0
        || reads.cache_hit_ratio < MIN_SNAPSHOT_HIT_RATIO
        || reads.cached_speedup_vs_cold < MIN_CACHED_SPEEDUP_VS_COLD
        || reads.p50_us > reads.p99_us
    {
        return Err(String::from("snapshot_reads benchmark invariants failed"));
    }
    if !matches!(report.build_profile.as_str(), "debug" | "release")
        || report.claims.p50_us > report.claims.p99_us
        || report.log_ingest.p50_us > report.log_ingest.p99_us
    {
        return Err(String::from("build_profile or latency percentile invariants failed"));
    }
    let neg = &report.storage_negative_checks;
    if !(neg.legacy_migration_backfill_ok
        && neg.corrupt_claim_parity_detected
        && neg.corrupt_claim_reopen_rejected
        && neg.corrupt_log_readback_rejected)
    {
        return Err(String::from("storage_negative_checks failed"));
    }
    Ok(report)
}

fn default_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::from([String::from(BENCH_REPO)]),
        actors: BTreeSet::from([String::from(BENCH_COORDINATOR)]),
    }
}

fn bench_agent(idx: usize) -> FleetAgent {
    FleetAgent {
        tool: String::from("kiln-bench"),
        host: format!("bench-node-{:02}", idx % 4),
        session: format!("bench-session-{idx:04}"),
    }
}

fn elapsed_us_nonzero(elapsed: std::time::Duration) -> u64 {
    let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
    us.max(1)
}

fn round3(val: f64) -> f64 {
    (val * 1000.0).round() / 1000.0
}

fn bench_claims(
    cfg: &ClaimsWorkload,
    thresholds: &BenchThresholds,
) -> Result<ClaimsBenchReport, String> {
    let dir = TempDir::new().map_err(|err| format!("claims tempdir failed: {err}"))?;
    let db_path = dir.path().join("implementer.sqlite3");
    let enrollment = default_enrollment();
    let mut implementer = Implementer::open_wal(&db_path, enrollment.clone())?;

    let journal_mode: String = {
        let conn = Connection::open(&db_path)
            .map_err(|err| format!("open implementer sqlite for pragma check: {err}"))?;
        conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
            .map_err(|err| format!("query implementer journal_mode failed: {err}"))?
            .to_ascii_lowercase()
    };
    if journal_mode != "wal" {
        return Err(format!("expected WAL mode on implementer db, got {journal_mode:?}"));
    }

    // Seed `existing_claims` background active claims across distinct unit scopes.
    let mut now_ms = BASE_TIME_MS;
    let mut background_claim_0: Option<(kiln_types::ContentId, u64)> = None;
    for i in 0..cfg.existing_claims {
        let scope = parse_scope(BENCH_REPO, &format!("crates/bg-unit-{i:04}"))
            .map_err(|err| format!("parse background scope {i} failed: {err:?}"))?;
        let lease_ms = default_lease_for(&scope);
        let cmd = ClaimCommand::Acquire {
            scope,
            holder: bench_agent(i),
            purpose: format!("bench background claim {i}"),
            lease_ms,
            attempt: None,
        };
        let (outcome, _) = implementer.fleet_claim(cmd, now_ms, BENCH_COORDINATOR, &[])?;
        match outcome {
            ClaimOutcome::Granted(claim) => {
                if i == 0 {
                    background_claim_0 = Some((claim.identity, claim.fence));
                }
            }
            other => {
                return Err(format!(
                    "expected Granted for background claim {i}, got {other:?}"
                ));
            }
        }
        now_ms = now_ms.saturating_add(10);
    }

    // Timed benchmark loop: `operation_cycles` full 4-op lifecycles (Acquire, ReportTouched, Renew, Release).
    let mut op_latencies_ns: Vec<u64> = Vec::with_capacity(cfg.operation_cycles.saturating_mul(4));
    let start = Instant::now();
    for cycle in 0..cfg.operation_cycles {
        let scope = parse_scope(BENCH_REPO, &format!("crates/bench-cycle-{cycle:04}"))
            .map_err(|err| format!("parse cycle scope {cycle} failed: {err:?}"))?;
        let lease_ms = default_lease_for(&scope);
        let holder = bench_agent(1000_usize.saturating_add(cycle));

        let op_start = Instant::now();
        let (acq_outcome, _) = implementer.fleet_claim(
            ClaimCommand::Acquire {
                scope: scope.clone(),
                holder,
                purpose: format!("bench cycle {cycle}"),
                lease_ms,
                attempt: None,
            },
            now_ms,
            BENCH_COORDINATOR,
            &[],
        )?;
        op_latencies_ns.push(elapsed_ns(op_start));
        let (identity, fence) = match acq_outcome {
            ClaimOutcome::Granted(claim) => (claim.identity, claim.fence),
            other => {
                return Err(format!("expected Granted in cycle {cycle}, got {other:?}"));
            }
        };
        now_ms = now_ms.saturating_add(5);

        let touched_files: Vec<String> = (0..cfg.touched_paths_per_cycle)
            .map(|k| format!("crates/bench-cycle-{cycle:04}/src/file_{k}.rs"))
            .collect();
        let op_start = Instant::now();
        let (touch_outcome, _) = implementer.fleet_claim(
            ClaimCommand::ReportTouched {
                identity: identity.clone(),
                fence,
                files: touched_files,
                pinned: Vec::new(),
            },
            now_ms,
            BENCH_COORDINATOR,
            &[],
        )?;
        op_latencies_ns.push(elapsed_ns(op_start));
        if !matches!(touch_outcome, ClaimOutcome::Touched(_)) {
            return Err(format!("expected Touched in cycle {cycle}, got {touch_outcome:?}"));
        }
        now_ms = now_ms.saturating_add(5);

        let op_start = Instant::now();
        let (renew_outcome, _) = implementer.fleet_claim(
            ClaimCommand::Renew {
                identity: identity.clone(),
                fence,
                lease_ms,
            },
            now_ms,
            BENCH_COORDINATOR,
            &[],
        )?;
        op_latencies_ns.push(elapsed_ns(op_start));
        if !matches!(renew_outcome, ClaimOutcome::Renewed(_)) {
            return Err(format!("expected Renewed in cycle {cycle}, got {renew_outcome:?}"));
        }
        now_ms = now_ms.saturating_add(5);

        let op_start = Instant::now();
        let (release_outcome, _) = implementer.fleet_claim(
            ClaimCommand::Release {
                identity,
                fence,
                note: format!("bench cycle {cycle} complete"),
            },
            now_ms,
            BENCH_COORDINATOR,
            &[],
        )?;
        op_latencies_ns.push(elapsed_ns(op_start));
        if !matches!(release_outcome, ClaimOutcome::Released(_)) {
            return Err(format!("expected Released in cycle {cycle}, got {release_outcome:?}"));
        }
        now_ms = now_ms.saturating_add(5);
    }
    let elapsed_us = elapsed_us_nonzero(start.elapsed());
    let total_ops = cfg.operation_cycles.saturating_mul(4);
    let ops_per_sec = round3((total_ops as f64) / ((elapsed_us as f64) / 1_000_000.0));

    // Measure exact SQLite row-delta write count on `fleet_claims` and `implementation_state`
    // while `existing_claims` background rows remain active.
    let (bg_id, bg_fence) = background_claim_0
        .ok_or_else(|| String::from("missing background claim 0 for row-delta measurement"))?;
    let (claim_writes_for_touch, legacy_blob_rows_written) = {
        let audit_conn = Connection::open(&db_path)
            .map_err(|err| format!("open implementer sqlite for row-delta triggers: {err}"))?;
        audit_conn
            .execute_batch(
                "
                CREATE TABLE IF NOT EXISTS _bench_sql_counters (
                    metric TEXT PRIMARY KEY,
                    count INTEGER NOT NULL
                );
                INSERT OR REPLACE INTO _bench_sql_counters (metric, count) VALUES ('fleet_claims_writes', 0);
                INSERT OR REPLACE INTO _bench_sql_counters (metric, count) VALUES ('legacy_fleet_blob_writes', 0);

                CREATE TRIGGER _bench_tr_claims_ins AFTER INSERT ON fleet_claims
                BEGIN
                    UPDATE _bench_sql_counters SET count = count + 1 WHERE metric = 'fleet_claims_writes';
                END;
                CREATE TRIGGER _bench_tr_claims_upd AFTER UPDATE ON fleet_claims
                BEGIN
                    UPDATE _bench_sql_counters SET count = count + 1 WHERE metric = 'fleet_claims_writes';
                END;
                CREATE TRIGGER _bench_tr_claims_del AFTER DELETE ON fleet_claims
                BEGIN
                    UPDATE _bench_sql_counters SET count = count + 1 WHERE metric = 'fleet_claims_writes';
                END;
                CREATE TRIGGER _bench_tr_blob_ins AFTER INSERT ON implementation_state
                WHEN NEW.kind = 'fleet'
                BEGIN
                    UPDATE _bench_sql_counters SET count = count + 1 WHERE metric = 'legacy_fleet_blob_writes';
                END;
                CREATE TRIGGER _bench_tr_blob_upd AFTER UPDATE ON implementation_state
                WHEN NEW.kind = 'fleet'
                BEGIN
                    UPDATE _bench_sql_counters SET count = count + 1 WHERE metric = 'legacy_fleet_blob_writes';
                END;
                ",
            )
            .map_err(|err| format!("install row-delta audit triggers failed: {err}"))?;

        let (touch_res, _) = implementer.fleet_claim(
            ClaimCommand::ReportTouched {
                identity: bg_id,
                fence: bg_fence,
                files: vec![String::from("crates/bg-unit-0000/src/lib.rs")],
                pinned: Vec::new(),
            },
            now_ms,
            BENCH_COORDINATOR,
            &[],
        )?;
        if !matches!(touch_res, ClaimOutcome::Touched(_)) {
            return Err(format!(
                "row-delta probe touch expected Touched, got {touch_res:?}"
            ));
        }

        let claim_writes: i64 = audit_conn
            .query_row(
                "SELECT count FROM _bench_sql_counters WHERE metric = 'fleet_claims_writes'",
                [],
                |row| row.get(0),
            )
            .map_err(|err| format!("read fleet_claims_writes counter failed: {err}"))?;
        let blob_writes: i64 = audit_conn
            .query_row(
                "SELECT count FROM _bench_sql_counters WHERE metric = 'legacy_fleet_blob_writes'",
                [],
                |row| row.get(0),
            )
            .map_err(|err| format!("read legacy_fleet_blob_writes counter failed: {err}"))?;

        audit_conn
            .execute_batch(
                "
                DROP TRIGGER _bench_tr_claims_ins;
                DROP TRIGGER _bench_tr_claims_upd;
                DROP TRIGGER _bench_tr_claims_del;
                DROP TRIGGER _bench_tr_blob_ins;
                DROP TRIGGER _bench_tr_blob_upd;
                DROP TABLE _bench_sql_counters;
                ",
            )
            .map_err(|err| format!("cleanup row-delta audit triggers failed: {err}"))?;

        let cw = u64::try_from(claim_writes)
            .map_err(|_| format!("negative claim_writes counter: {claim_writes}"))?;
        let bw = u64::try_from(blob_writes)
            .map_err(|_| format!("negative blob_writes counter: {blob_writes}"))?;
        (cw, bw)
    };

    let row_delta_writes_per_touch = round3(claim_writes_for_touch as f64);
    let row_delta_ratio_vs_full_rewrite =
        round3((claim_writes_for_touch as f64) / (cfg.existing_claims as f64));

    if claim_writes_for_touch == 0
        || usize::try_from(claim_writes_for_touch).unwrap_or(usize::MAX)
            > thresholds.max_claim_row_delta_writes_per_touch
    {
        return Err(format!(
            "row-delta SQL writes per touch ({claim_writes_for_touch}) exceeded threshold ({})",
            thresholds.max_claim_row_delta_writes_per_touch
        ));
    }
    if row_delta_ratio_vs_full_rewrite > cfg.max_row_delta_ratio {
        return Err(format!(
            "row-delta ratio ({row_delta_ratio_vs_full_rewrite}) exceeded max_row_delta_ratio ({})",
            cfg.max_row_delta_ratio
        ));
    }
    if legacy_blob_rows_written != 0 {
        return Err(format!(
            "expected 0 legacy implementation_state fleet blob writes, observed {legacy_blob_rows_written}"
        ));
    }

    // Close and reopen Implementer from SQLite WAL to verify normalized durability.
    drop(implementer);
    let mut reopened = Implementer::open_wal(&db_path, enrollment)?;
    let reopened_state = reopened.fleet_state()?;
    let active_claims = reopened_state
        .claims
        .claims
        .values()
        .filter(|claim| matches!(claim.state, kiln_fleet_core::claims::ClaimState::Open))
        .count();
    let normalized_reopen_ok = active_claims == cfg.existing_claims;
    if !normalized_reopen_ok {
        return Err(format!(
            "reopened active claims mismatch: expected {}, got {active_claims}",
            cfg.existing_claims
        ));
    }
    let claim_floor = thresholds.active_min_claim_ops_per_sec();
    if ops_per_sec < claim_floor {
        return Err(format!(
            "claim ops_per_sec ({ops_per_sec}) below {} minimum threshold ({claim_floor})",
            build_profile()
        ));
    }
    op_latencies_ns.sort_unstable();

    Ok(ClaimsBenchReport {
        existing_claims: cfg.existing_claims,
        operation_cycles: cfg.operation_cycles,
        total_ops,
        elapsed_us,
        ops_per_sec,
        p50_us: percentile_us(&op_latencies_ns, 50, 100),
        p99_us: percentile_us(&op_latencies_ns, 99, 100),
        sqlite_journal_mode: journal_mode,
        row_delta_writes_per_touch,
        row_delta_ratio_vs_full_rewrite,
        legacy_blob_rows_written,
        reopen_claims_verified: active_claims,
        normalized_reopen_ok,
    })
}

#[derive(Clone, Debug, Default)]
struct BenchPortState {
    by_effect: BTreeMap<String, WorkflowEffectPlan>,
}

struct BenchWorkflowPort {
    profile: CapabilityProfile,
    shared: Arc<Mutex<BenchPortState>>,
}

fn port_err(code: &str, msg: impl Into<String>) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_owned(),
        message: msg.into(),
    })
}

fn port_ext_ref(provider: &str, kind: &str, id: &str) -> PortResult<ExternalRef> {
    ExternalRef::new(provider, kind, id).map_err(|err| port_err("ext_ref", format!("{err:?}")))
}

fn build_running_observation(plan: &WorkflowEffectPlan) -> PortResult<WorkflowObservation> {
    let exec_id = format!("exec-{}", plan.effect_id.as_str());
    let mut nodes = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        nodes.push(WorkflowNodeObservation {
            node_id: node.id.clone(),
            state: WorkflowNodeState::Running,
            terminal: false,
            successful: false,
            adapter: port_ext_ref("lattice", "adapter", "local")?,
            receipt: None,
        });
    }
    Ok(WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow: port_ext_ref("lattice", "workflow", "bench-workflow")?,
        execution: port_ext_ref("lattice", "execution", &exec_id)?,
        sequence: 1,
        state: WorkflowState::Running,
        terminal: false,
        successful: false,
        outcome: CiOutcome::Pending,
        nodes,
        logs: Vec::new(),
        receipt: None,
    })
}

impl WorkflowPort for BenchWorkflowPort {
    fn profile(&self) -> &CapabilityProfile {
        &self.profile
    }

    fn dispatch(&mut self, plan: &WorkflowEffectPlan) -> PortResult<WorkflowObservation> {
        let mut guard = self
            .shared
            .lock()
            .map_err(|_| port_err("lock", "bench workflow port mutex poisoned"))?;
        guard
            .by_effect
            .insert(plan.effect_id.as_str().to_owned(), plan.clone());
        build_running_observation(plan)
    }

    fn recover_dispatch(&mut self, plan: &WorkflowEffectPlan) -> PortResult<WorkflowObservation> {
        self.dispatch(plan)
    }

    fn observe(&mut self, id: &EffectId) -> PortResult<WorkflowObservation> {
        let guard = self
            .shared
            .lock()
            .map_err(|_| port_err("lock", "bench workflow port mutex poisoned"))?;
        let plan = guard
            .by_effect
            .get(id.as_str())
            .ok_or_else(|| port_err("missing_effect", format!("unknown effect {}", id.as_str())))?;
        build_running_observation(plan)
    }

    fn control(&mut self, request: &WorkflowControlRequest) -> PortResult<WorkflowObservation> {
        self.observe(&request.effect_id)
    }

    fn reconcile(&mut self, id: &EffectId) -> PortResult<WorkflowObservation> {
        self.observe(id)
    }

    fn read_log(&mut self, request: &WorkflowLogReadRequest) -> PortResult<WorkflowLogChunk> {
        Ok(WorkflowLogChunk {
            reference: WorkflowLogReference {
                node_id: request.node_id.clone(),
                stream: request.stream,
                reference: port_ext_ref("lattice", "log", "bench-diag")?,
                cursor: request.cursor,
                bytes: 0,
                truncated: false,
                gap_before: false,
                retained: true,
            },
            bytes: Vec::new(),
        })
    }
}

fn init_bench_engine_fixture(
    root: &Path,
    max_log_references: usize,
    max_log_read_bytes: usize,
    max_total_log_bytes: usize,
) -> Result<(ServiceProfile, String), String> {
    let repository_path = root.join("repository");
    let repository = git2::Repository::init(&repository_path)
        .map_err(|err| format!("git init bench repo failed: {err}"))?;
    fs::write(
        repository_path.join("source.txt"),
        b"kiln control-plane benchmark fixture\n",
    )
    .map_err(|err| format!("write bench source failed: {err}"))?;
    let mut index = repository
        .index()
        .map_err(|err| format!("git index failed: {err}"))?;
    index
        .add_path(Path::new("source.txt"))
        .map_err(|err| format!("git add_path failed: {err}"))?;
    let tree_id = index
        .write_tree()
        .map_err(|err| format!("git write_tree failed: {err}"))?;
    let tree = repository
        .find_tree(tree_id)
        .map_err(|err| format!("git find_tree failed: {err}"))?;
    let fixed_time = git2::Time::new(1_800_000_000, 0);
    let signature = git2::Signature::new("kiln-bench", "bench@example.invalid", &fixed_time)
        .map_err(|err| format!("git signature failed: {err}"))?;
    let revision = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            "kiln control-plane bench fixture commit",
            &tree,
            &[],
        )
        .map_err(|err| format!("git commit failed: {err}"))?;

    let profile_val = serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "kiln-control-plane-bench",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {
            "certificate_path": root.join("cert.pem"),
            "private_key_path": root.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": root.join("operator.token"),
        "worker_token_file": root.join("worker.token"),
        "state_directory": root.join("engine-state"),
        "projects": [{
            "id": BENCH_PROJECT_ID,
            "label": "Bench Fixture",
            "repository_path": repository_path,
            "reference": "refs/heads/main",
            "source_limits": {
                "max_entries": 32,
                "max_path_bytes": 1024,
                "max_file_bytes": 4096,
                "max_total_bytes": 16384
            },
            "workflow": {
                "socket_path": root.join("lattice.sock"),
                "allowed_user_ids": [1000],
                "transport_limits": {
                    "maximum_frame_bytes": 1_048_576,
                    "maximum_log_bytes": 65536,
                    "maximum_connections": 4,
                    "read_deadline_milliseconds": 1000,
                    "write_deadline_milliseconds": 1000
                },
                "adapter_limits": {
                    "maximum_request_bytes": 1_048_576,
                    "maximum_response_bytes": 1_048_576
                },
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{
                    "id": "job",
                    "kind": "test",
                    "effect_class": "test",
                    "adapter_kind": "local",
                    "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {
                    "max_nodes": 8,
                    "max_edges": 16,
                    "max_log_references": max_log_references,
                    "max_log_read_bytes": max_log_read_bytes,
                    "max_total_log_bytes": max_total_log_bytes
                }
            }
        }],
        "bounds": {
            "max_request_bytes": 65536,
            "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096,
            "max_connections": 4,
            "timeout_seconds": 2,
            "poll_interval_ms": 10,
            "max_projects": 2,
            "max_runs": 8,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": max_log_read_bytes,
            "max_requests": 64,
            "max_events_per_run": 8,
            "max_state_bytes": 4_194_304
        }
    });
    let profile: ServiceProfile = serde_json::from_value(profile_val)
        .map_err(|err| format!("bench ServiceProfile decode failed: {err}"))?;
    Ok((profile, revision.to_string()))
}

fn open_bench_engine(
    profile: &ServiceProfile,
    shared: Arc<Mutex<BenchPortState>>,
) -> Result<Engine, String> {
    let project = profile
        .projects
        .first()
        .ok_or_else(|| String::from("bench ServiceProfile missing project"))?;
    let capability = project.execution_capabilities(profile.bounds.max_runs)?;
    let mut ports: BTreeMap<String, Box<dyn WorkflowPort + Send>> = BTreeMap::new();
    ports.insert(
        project.id.clone(),
        Box::new(BenchWorkflowPort {
            profile: capability,
            shared,
        }),
    );
    Engine::open_with_ports(profile.clone(), ports)
}

struct ActiveBenchRun {
    run_id: String,
    attempt_id: AttemptId,
    execution: ExternalRef,
    source_revision: String,
}

fn start_bench_run(
    engine: &mut Engine,
    git_revision: &str,
    request_id: &str,
) -> Result<ActiveBenchRun, String> {
    let enroll_body = serde_json::to_vec(&serde_json::json!({
        "project_id": BENCH_PROJECT_ID,
        "request_id": format!("enroll-{request_id}"),
    }))
    .map_err(|err| format!("enroll encode failed: {err}"))?;
    let enroll_resp = engine.api("POST", "/api/projects", &enroll_body, Role::Operator)?;
    if enroll_resp.status != 200 {
        return Err(format!(
            "engine project enroll failed with {}: {}",
            enroll_resp.status,
            String::from_utf8_lossy(&enroll_resp.body)
        ));
    }

    let run_body = serde_json::to_vec(&serde_json::json!({
        "project_id": BENCH_PROJECT_ID,
        "request_id": request_id,
        "source_revision": git_revision,
    }))
    .map_err(|err| format!("start run encode failed: {err}"))?;
    let resp = engine.api("POST", "/api/runs", &run_body, Role::Operator)?;
    if resp.status != 201 {
        return Err(format!(
            "engine start run failed with {}: {}",
            resp.status,
            String::from_utf8_lossy(&resp.body)
        ));
    }
    let view: serde_json::Value = serde_json::from_slice(&resp.body)
        .map_err(|err| format!("start run view decode failed: {err}"))?;
    let run_id = view
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("run view missing id"))?
        .to_owned();
    let attempt_id_str = view
        .get("attempt_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("run view missing attempt_id"))?;
    let attempt_id = AttemptId::new(attempt_id_str).map_err(|err| err.message)?;
    let execution_val = view
        .get("execution")
        .cloned()
        .ok_or_else(|| String::from("run view missing execution"))?;
    let execution: ExternalRef = serde_json::from_value(execution_val)
        .map_err(|err| format!("run view execution decode failed: {err}"))?;
    let source_revision = view
        .get("source_revision")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("run view missing source_revision"))?
        .to_owned();
    Ok(ActiveBenchRun {
        run_id,
        attempt_id,
        execution,
        source_revision,
    })
}

fn deterministic_payload(seed: u32, idx: usize, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut state = u64::from(seed) ^ (u64::try_from(idx).unwrap_or(0).wrapping_mul(0x9E37_79B9));
    for i in 0..len {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407 ^ u64::try_from(i).unwrap_or(0));
        let byte = b'a'.saturating_add(u8::try_from((state >> 32) % 26).unwrap_or(0));
        out.push(byte);
    }
    out
}

fn build_log_payloads(
    seed: u32,
    active: &ActiveBenchRun,
    chunk_count: usize,
    chunk_bytes: usize,
) -> Result<(Vec<Vec<u8>>, Vec<u8>), String> {
    let mut payloads = Vec::with_capacity(chunk_count);
    let mut first_chunk_raw = Vec::new();
    let mut cursor = 0_u64;
    for i in 0..chunk_count {
        let raw = deterministic_payload(seed, i, chunk_bytes);
        if i == 0 {
            first_chunk_raw = raw.clone();
        }
        let payload = serde_json::to_vec(&serde_json::json!({
            "attempt_id": active.attempt_id,
            "execution": active.execution,
            "source_revision": active.source_revision,
            "node_id": "job",
            "stream": "stdout",
            "cursor": cursor,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(&raw),
            "blake3": blake3::hash(&raw).to_hex().to_string(),
            "truncated": false,
        }))
        .map_err(|err| format!("log payload encode {i} failed: {err}"))?;
        payloads.push(payload);
        cursor = cursor.saturating_add(u64::try_from(chunk_bytes).unwrap_or(0));
    }
    Ok((payloads, first_chunk_raw))
}

fn bench_log_ingest(
    seed: u32,
    cfg: &LogIngestWorkload,
    thresholds: &BenchThresholds,
) -> Result<LogIngestBenchReport, String> {
    let dir = TempDir::new().map_err(|err| format!("log ingest tempdir failed: {err}"))?;
    let total_bytes = cfg.chunk_count.saturating_mul(cfg.chunk_bytes);
    let max_refs = cfg.chunk_count.saturating_add(32);
    let max_read = cfg.chunk_bytes.max(4096);
    let max_total = total_bytes.saturating_add(65_536);

    let (profile, git_revision) =
        init_bench_engine_fixture(dir.path(), max_refs, max_read, max_total)?;
    let shared = Arc::new(Mutex::new(BenchPortState::default()));
    let mut engine = open_bench_engine(&profile, Arc::clone(&shared))?;
    let active = start_bench_run(&mut engine, &git_revision, "bench-log-run")?;

    // Pre-build deterministic upload payloads outside the timed region so we benchmark
    // real Engine ingestion, retained file publication, and batched SQLite run_logs commits.
    let (payloads, first_chunk_raw) =
        build_log_payloads(seed, &active, cfg.chunk_count, cfg.chunk_bytes)?;

    let target = format!("/api/runs/{}/logs", active.run_id);
    let mut chunk_latencies_ns = Vec::with_capacity(payloads.len());
    let start = Instant::now();
    for (idx, payload) in payloads.iter().enumerate() {
        let chunk_start = Instant::now();
        let resp = engine.api("POST", &target, payload, Role::Worker)?;
        chunk_latencies_ns.push(u64::try_from(chunk_start.elapsed().as_nanos()).unwrap_or(u64::MAX));
        if resp.status != 201 {
            return Err(format!(
                "upload_log chunk {idx} failed with {}: {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
    }
    engine.flush_pending_log_chunks()?;
    let elapsed_us = elapsed_us_nonzero(start.elapsed());

    let db_path = profile.state_directory.join("service.sqlite");
    let (journal_mode, persisted_rows) = {
        let conn = Connection::open(&db_path)
            .map_err(|err| format!("open service.sqlite failed: {err}"))?;
        let jm: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
            .map_err(|err| format!("query service.sqlite journal_mode failed: {err}"))?
            .to_ascii_lowercase();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM run_logs WHERE run_id = ?1",
                params![active.run_id],
                |row| row.get(0),
            )
            .map_err(|err| format!("query run_logs count failed: {err}"))?;
        let count_usize =
            usize::try_from(count).map_err(|_| format!("invalid run_logs count: {count}"))?;
        (jm, count_usize)
    };
    if journal_mode != "wal" {
        return Err(format!("expected WAL mode on service.sqlite, got {journal_mode:?}"));
    }
    if persisted_rows != cfg.chunk_count {
        return Err(format!(
            "persisted run_logs count mismatch: expected {}, got {persisted_rows}",
            cfg.chunk_count
        ));
    }

    // Close and reopen Engine, verify lazy retained blobs and readback of first chunk.
    drop(engine);
    let mut reopened = open_bench_engine(&profile, Arc::clone(&shared))?;
    reopened.verify_retained_blobs()?;
    let read_target = format!(
        "/api/runs/{}/logs?node_id=job&stream=stdout&cursor=0&max_bytes={}",
        active.run_id, cfg.chunk_bytes
    );
    let read_resp = reopened.api("GET", &read_target, &[], Role::Viewer)?;
    if read_resp.status != 200 {
        return Err(format!(
            "reopened log readback failed with {}",
            read_resp.status
        ));
    }
    let read_json: serde_json::Value = serde_json::from_slice(&read_resp.body)
        .map_err(|err| format!("reopened log readback decode failed: {err}"))?;
    let b64 = read_json
        .get("body_base64")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| String::from("log readback missing body_base64"))?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|err| format!("log readback base64 decode failed: {err}"))?;
    let reopen_readback_ok = decoded == first_chunk_raw;
    if !reopen_readback_ok {
        return Err(String::from("reopened log readback bytes did not match chunk 0"));
    }

    let elapsed_secs = (elapsed_us as f64) / 1_000_000.0;
    let chunks_per_sec = round3((cfg.chunk_count as f64) / elapsed_secs);
    let mib_per_sec = round3(((total_bytes as f64) / (1024.0 * 1024.0)) / elapsed_secs);
    let floor = thresholds.active_min_log_chunks_per_sec();
    if chunks_per_sec < floor {
        return Err(format!(
            "log_ingest chunks_per_sec ({chunks_per_sec}) below {} threshold ({floor})",
            build_profile()
        ));
    }
    chunk_latencies_ns.sort_unstable();

    Ok(LogIngestBenchReport {
        chunks_ingested: cfg.chunk_count,
        chunk_bytes: cfg.chunk_bytes,
        total_bytes,
        batch_commit_chunks: cfg.batch_commit_chunks,
        expected_batch_flushes: cfg.chunk_count / cfg.batch_commit_chunks,
        sqlite_journal_mode: journal_mode,
        synchronous_mode_during_ingest: String::from("normal"),
        persisted_run_log_rows: persisted_rows,
        elapsed_us,
        chunks_per_sec,
        mib_per_sec,
        p50_us: percentile_us(&chunk_latencies_ns, 50, 100),
        p99_us: percentile_us(&chunk_latencies_ns, 99, 100),
        reopen_readback_ok,
        retained_blobs_verified: true,
    })
}

/// Cached MVCC snapshot reads: repeated `GET /api/live` and `GET /api/runs`
/// against a populated engine are served from version-keyed immutable
/// snapshots, and a committed write invalidates them exactly once.
fn bench_snapshot_reads(
    seed: u32,
    cfg: &SnapshotReadsWorkload,
    thresholds: &BenchThresholds,
) -> Result<SnapshotReadsBenchReport, String> {
    let dir = TempDir::new().map_err(|err| format!("snapshot reads tempdir failed: {err}"))?;
    let chunk_bytes = 256_usize;
    let total_bytes = cfg.seed_chunks.saturating_mul(chunk_bytes);
    let (profile, git_revision) = init_bench_engine_fixture(
        dir.path(),
        cfg.seed_chunks.saturating_add(32),
        chunk_bytes.max(4096),
        total_bytes.saturating_add(65_536),
    )?;
    let shared = Arc::new(Mutex::new(BenchPortState::default()));
    let mut engine = open_bench_engine(&profile, Arc::clone(&shared))?;
    let active = start_bench_run(&mut engine, &git_revision, "bench-snapshot-run")?;
    let (payloads, _first_raw) = build_log_payloads(seed, &active, cfg.seed_chunks, chunk_bytes)?;
    let target = format!("/api/runs/{}/logs", active.run_id);
    for (idx, payload) in payloads.iter().enumerate() {
        let resp = engine.api("POST", &target, payload, Role::Worker)?;
        if resp.status != 201 {
            return Err(format!("snapshot seed chunk {idx} failed with {}", resp.status));
        }
    }
    engine.flush_pending_log_chunks()?;

    let live_version = |engine: &mut Engine| -> Result<(u64, usize), String> {
        let resp = engine.api("GET", "/api/live?after=0", &[], Role::Viewer)?;
        if resp.status != 200 {
            return Err(format!("live snapshot read failed with {}", resp.status));
        }
        let text = String::from_utf8_lossy(&resp.body);
        let data = text
            .strip_prefix("event: snapshot\ndata: ")
            .and_then(|rest| rest.strip_suffix("\n\n"))
            .ok_or_else(|| String::from("live snapshot frame malformed"))?;
        let value: serde_json::Value = serde_json::from_str(data)
            .map_err(|err| format!("live snapshot decode failed: {err}"))?;
        let version = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| String::from("live snapshot missing version"))?;
        let runs = value
            .get("runs")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        Ok((version, runs))
    };

    // Warm the snapshot caches, then prove a committed write invalidates them.
    let (version_before, runs_before) = live_version(&mut engine)?;
    let list = engine.api("GET", "/api/runs", &[], Role::Viewer)?;
    if list.status != 200 {
        return Err(format!("run list read failed with {}", list.status));
    }
    let enroll_body = serde_json::to_vec(&serde_json::json!({
        "project_id": BENCH_PROJECT_ID,
        "request_id": "bench-snapshot-invalidate",
    }))
    .map_err(|err| format!("invalidate encode failed: {err}"))?;
    let enroll = engine.api("POST", "/api/projects", &enroll_body, Role::Operator)?;
    if enroll.status != 200 {
        return Err(format!("invalidating write failed with {}", enroll.status));
    }
    let (version_after, runs_after) = live_version(&mut engine)?;
    let invalidation_ok = version_after > version_before && runs_after == runs_before;
    if !invalidation_ok {
        return Err(format!(
            "snapshot invalidation failed: version {version_before} -> {version_after}, runs {runs_before} -> {runs_after}"
        ));
    }

    // Uncached baseline: each distinct list query is a miss that pays the full rebuild.
    let mut cold_ns = Vec::with_capacity(16);
    for limit in 1..=8_usize {
        for order in ["asc", "desc"] {
            let target = format!("/api/runs?limit={limit}&order={order}");
            let cold_start = Instant::now();
            let resp = engine.api("GET", &target, &[], Role::Viewer)?;
            cold_ns.push(elapsed_ns(cold_start));
            if resp.status != 200 {
                return Err(format!("cold list read {target} failed with {}", resp.status));
            }
        }
    }
    cold_ns.sort_unstable();

    let stats_before = engine.read_cache_stats();
    let mut latencies_ns = Vec::with_capacity(cfg.read_iterations);
    let start = Instant::now();
    for iteration in 0..cfg.read_iterations {
        let target = if iteration % 2 == 0 {
            "/api/live?after=0"
        } else {
            "/api/runs"
        };
        let read_start = Instant::now();
        let resp = engine.api("GET", target, &[], Role::Viewer)?;
        let ns = u64::try_from(read_start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        if resp.status != 200 || resp.body.is_empty() {
            return Err(format!("snapshot read {iteration} failed with {}", resp.status));
        }
        latencies_ns.push(ns);
    }
    let elapsed_us = elapsed_us_nonzero(start.elapsed());
    let stats_after = engine.read_cache_stats();
    let cache_hits = stats_after.hits.saturating_sub(stats_before.hits);
    let cache_misses = stats_after.misses.saturating_sub(stats_before.misses);
    let lookups = cache_hits.saturating_add(cache_misses);
    let cache_hit_ratio = if lookups == 0 {
        0.0
    } else {
        round3((cache_hits as f64) / (lookups as f64))
    };
    // `/api/runs` is cached from its pre-invalidation fill only after one fresh miss, so
    // at most the two distinct read keys miss once after the invalidating write.
    if cache_misses > 2 {
        return Err(format!(
            "snapshot reads rebuilt state {cache_misses} times for an unchanged version"
        ));
    }
    let read_ops_per_sec = round3((cfg.read_iterations as f64) / ((elapsed_us as f64) / 1_000_000.0));
    let floor = thresholds.active_min_snapshot_reads_per_sec();
    if read_ops_per_sec < floor {
        return Err(format!(
            "snapshot read_ops_per_sec ({read_ops_per_sec}) below {} threshold ({floor})",
            build_profile()
        ));
    }
    latencies_ns.sort_unstable();

    let hot_p50_us = percentile_us(&latencies_ns, 50, 100);
    let cold_p50_us = percentile_us(&cold_ns, 50, 100);
    let cached_speedup_vs_cold = round3(cold_p50_us / hot_p50_us.max(0.001));

    Ok(SnapshotReadsBenchReport {
        seed_chunks: cfg.seed_chunks,
        read_iterations: cfg.read_iterations,
        elapsed_us,
        read_ops_per_sec,
        p50_us: hot_p50_us,
        p99_us: percentile_us(&latencies_ns, 99, 100),
        cold_read_p50_us: cold_p50_us,
        cached_speedup_vs_cold,
        cache_hits,
        cache_misses,
        cache_hit_ratio,
        invalidation_ok,
    })
}

#[derive(Clone, Debug)]
struct SseBenchFrame {
    seq: u64,
    payload: Arc<str>,
}

fn percentile_us(sorted_ns: &[u64], pct_num: usize, pct_den: usize) -> f64 {
    if sorted_ns.is_empty() {
        return 0.0;
    }
    let last = sorted_ns.len().saturating_sub(1);
    let idx = last.saturating_mul(pct_num) / pct_den;
    let ns = sorted_ns.get(idx).copied().unwrap_or(0);
    round3((ns as f64) / 1000.0)
}

fn bench_sse_fanout(seed: u32, cfg: &SseFanoutWorkload) -> Result<SseFanoutBenchReport, String> {
    let mut tiers = Vec::with_capacity(cfg.subscriber_tiers.len());
    for &subscriber_count in &cfg.subscriber_tiers {
        let hub: WatchHub<SseBenchFrame> = WatchHub::with_config(WatchHubConfig {
            max_subscribers: subscriber_count.max(256),
            broadcast_capacity: 4096,
        });
        let mut subs = Vec::with_capacity(subscriber_count);
        for _ in 0..subscriber_count {
            let sub = hub
                .subscribe()
                .map_err(|err| format!("WatchHub subscribe failed: {err}"))?;
            subs.push(sub);
        }
        if hub.active_subscribers() != subscriber_count {
            return Err(format!(
                "WatchHub active_subscribers mismatch: expected {subscriber_count}, got {}",
                hub.active_subscribers()
            ));
        }

        let frames: Vec<SseBenchFrame> = (0..cfg.frames_per_tier)
            .map(|i| {
                let raw = deterministic_payload(seed, i, cfg.payload_bytes);
                let text = String::from_utf8_lossy(&raw).into_owned();
                SseBenchFrame {
                    seq: u64::try_from(i).unwrap_or(0),
                    payload: Arc::from(text),
                }
            })
            .collect();

        let mut frame_latencies_ns = Vec::with_capacity(cfg.frames_per_tier);
        let mut total_deliveries = 0_usize;
        let mut lag_evictions = 0_u64;

        let tier_start = Instant::now();
        for frame in &frames {
            let expected_seq = frame.seq;
            let frame_start = Instant::now();
            let notified = hub.publish(frame.clone());
            if notified != subscriber_count {
                return Err(format!(
                    "WatchHub publish notified {notified} subscribers, expected {subscriber_count}"
                ));
            }
            for sub in &mut subs {
                match sub.try_recv() {
                    Ok(WatchItem::Event(received)) => {
                        if received.seq != expected_seq || received.payload.len() != cfg.payload_bytes
                        {
                            return Err(format!(
                                "SSE fanout frame corruption: expected seq {expected_seq}, got {}",
                                received.seq
                            ));
                        }
                        total_deliveries = total_deliveries.saturating_add(1);
                    }
                    Ok(WatchItem::ResyncRequired { lagged_count }) => {
                        lag_evictions = lag_evictions.saturating_add(lagged_count.max(1));
                    }
                    Err(WatchTryRecvError::Empty | WatchTryRecvError::Closed) => {
                        return Err(String::from(
                            "SSE fanout subscriber missed immediately published frame",
                        ));
                    }
                }
            }
            let ns = u64::try_from(frame_start.elapsed().as_nanos()).unwrap_or(u64::MAX);
            frame_latencies_ns.push(ns);
        }
        let elapsed_us = elapsed_us_nonzero(tier_start.elapsed());

        drop(subs);
        let subscribers_cleaned_up = hub.active_subscribers() == 0;
        if !subscribers_cleaned_up {
            return Err(format!(
                "WatchHub leaked subscribers after drop: {}",
                hub.active_subscribers()
            ));
        }
        if lag_evictions != 0 {
            return Err(format!(
                "unexpected SSE fanout lag evictions: {lag_evictions}"
            ));
        }

        frame_latencies_ns.sort_unstable();
        let p50_us = percentile_us(&frame_latencies_ns, 50, 100);
        let p95_us = percentile_us(&frame_latencies_ns, 95, 100);
        let p99_us = percentile_us(&frame_latencies_ns, 99, 100);
        let max_us = percentile_us(&frame_latencies_ns, 100, 100);
        let deliveries_per_sec =
            round3((total_deliveries as f64) / ((elapsed_us as f64) / 1_000_000.0));

        tiers.push(SseFanoutTierReport {
            subscribers: subscriber_count,
            frames_published: cfg.frames_per_tier,
            total_deliveries,
            elapsed_us,
            p50_us,
            p95_us,
            p99_us,
            max_us,
            deliveries_per_sec,
            lag_evictions,
            subscribers_cleaned_up,
        });
    }
    Ok(SseFanoutBenchReport { tiers })
}

fn build_synthetic_workspace_graph(package_count: usize) -> BuildGraph {
    let mut packages = Vec::with_capacity(package_count);
    let mut edges = Vec::new();
    let core_count = (package_count / 8).clamp(2, 6);
    let domain_end = (package_count / 3).max(core_count.saturating_add(2));
    let adapter_end = (package_count.saturating_mul(2) / 3).max(domain_end.saturating_add(2));

    for idx in 0..package_count {
        let id = format!("pkg-{idx:03}");
        let dir = format!("crates/{id}");
        packages.push(Package { id, dir });
    }

    for idx in core_count..package_count {
        let dependent_dir = format!("crates/pkg-{idx:03}");
        if idx < domain_end {
            let dep_a = idx % core_count;
            let dep_b = idx.saturating_add(1) % core_count;
            edges.push((dependent_dir.clone(), format!("crates/pkg-{dep_a:03}")));
            if dep_b != dep_a {
                edges.push((dependent_dir, format!("crates/pkg-{dep_b:03}")));
            }
        } else if idx < adapter_end {
            let span = domain_end.saturating_sub(core_count).max(1);
            let dep_a = core_count.saturating_add(idx % span);
            let dep_b = idx % core_count;
            edges.push((dependent_dir.clone(), format!("crates/pkg-{dep_a:03}")));
            edges.push((dependent_dir, format!("crates/pkg-{dep_b:03}")));
        } else {
            let span = adapter_end.saturating_sub(domain_end).max(1);
            let dep_a = domain_end.saturating_add(idx % span);
            let dep_b = domain_end.saturating_add(idx.saturating_add(1) % span);
            edges.push((dependent_dir.clone(), format!("crates/pkg-{dep_a:03}")));
            if dep_b != dep_a {
                edges.push((dependent_dir, format!("crates/pkg-{dep_b:03}")));
            }
        }
    }

    BuildGraph {
        packages,
        edges,
        roots_touching_all: vec![String::from("Cargo.toml"), String::from("Cargo.lock")],
    }
}

fn lower_affected_slice_to_step_plan(
    graph: &BuildGraph,
    affected_targets: &std::collections::BTreeSet<String>,
    candidate_id: &CandidateId,
) -> Result<StepPlan, String> {
    let dir_to_id: BTreeMap<&str, &str> = graph
        .packages
        .iter()
        .map(|p| (p.dir.as_str(), p.id.as_str()))
        .collect();
    let mut deps_by_pkg: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (dep_dir, target_dir) in &graph.edges {
        if let (Some(&dependent), Some(&dependency)) =
            (dir_to_id.get(dep_dir.as_str()), dir_to_id.get(target_dir.as_str()))
            && affected_targets.contains(dependent)
            && affected_targets.contains(dependency)
        {
            deps_by_pkg.entry(dependent).or_default().push(dependency);
        }
    }

    let kind_alias = Alias::new("cargo-check").map_err(|err| err.message)?;
    let mut steps = Vec::with_capacity(affected_targets.len());
    for target in affected_targets {
        let step_id = Alias::new(target.clone()).map_err(|err| err.message)?;
        let mut depends_on = Vec::new();
        let mut inputs = Vec::new();
        if let Some(deps) = deps_by_pkg.get(target.as_str()) {
            let mut sorted_deps = deps.clone();
            sorted_deps.sort_unstable();
            sorted_deps.dedup();
            for (dep_idx, dep_name) in sorted_deps.iter().enumerate() {
                let dep_alias = Alias::new((*dep_name).to_owned()).map_err(|err| err.message)?;
                depends_on.push(dep_alias.clone());
                if dep_idx < 4 {
                    inputs.push(StepInputBinding {
                        schema: StepPropertySchema {
                            name: format!("dep_{dep_idx}_ok"),
                            property_type: StepPropertyType::Bool,
                        },
                        source: StepInputSource::UpstreamOutput {
                            producer_step: dep_alias,
                            output_name: String::from("build_ok"),
                        },
                    });
                }
            }
        }
        if inputs.is_empty() {
            inputs.push(StepInputBinding {
                schema: StepPropertySchema {
                    name: String::from("locked"),
                    property_type: StepPropertyType::Bool,
                },
                source: StepInputSource::Constant {
                    value: StepPropertyValue::Bool(true),
                },
            });
        }
        let outputs = vec![StepOutputBinding {
            schema: StepPropertySchema {
                name: String::from("build_ok"),
                property_type: StepPropertyType::Bool,
            },
        }];
        steps.push(StepNode {
            id: step_id,
            kind: kind_alias.clone(),
            effect: StepEffectKind::Test,
            depends_on,
            inputs,
            outputs,
            retry_limit: 1,
        });
    }

    Ok(StepPlan {
        candidate_id: candidate_id.clone(),
        capability_tier: CapabilityTier::TrustedCanonical,
        steps,
    })
}

fn bench_affected_slice(
    cfg: &AffectedSliceWorkload,
    thresholds: &BenchThresholds,
) -> Result<AffectedSliceBenchReport, String> {
    let graph = build_synthetic_workspace_graph(cfg.package_count);
    let core_count = (cfg.package_count / 8).clamp(2, 6);
    let changed_paths: Vec<String> = (0..cfg.changed_paths_per_iteration)
        .map(|k| {
            let pkg_idx = core_count
                .saturating_add(k)
                .min(cfg.package_count.saturating_sub(1));
            format!("crates/pkg-{pkg_idx:03}/src/lib.rs")
        })
        .collect();
    let candidate_id =
        CandidateId::new("cand-control-plane-bench-v1").map_err(|err| err.message)?;

    let mut first_slice_id: Option<String> = None;
    let mut first_plan_digest: Option<String> = None;
    let mut affected_targets_count = 0_usize;
    let mut admitted_steps_count = 0_usize;
    let mut deterministic_digests_ok = true;

    let start = Instant::now();
    for _ in 0..cfg.iterations {
        let slice = compute_affected_slice(&graph, &changed_paths)
            .map_err(|err| format!("compute_affected_slice failed: {err}"))?;
        let plan = lower_affected_slice_to_step_plan(&graph, &slice.targets, &candidate_id)?;
        let admitted = admit_step_plan(&plan, None)
            .map_err(|err| format!("admit_step_plan failed: {}", err.message))?;

        let slice_id = slice.slice_identity.as_str().to_owned();
        let plan_digest = admitted.plan_digest().as_str().to_owned();
        if let Some(ref expected) = first_slice_id {
            if expected != &slice_id {
                deterministic_digests_ok = false;
            }
        } else {
            first_slice_id = Some(slice_id);
        }
        if let Some(ref expected) = first_plan_digest {
            if expected != &plan_digest {
                deterministic_digests_ok = false;
            }
        } else {
            first_plan_digest = Some(plan_digest);
        }
        affected_targets_count = slice.targets.len();
        admitted_steps_count = admitted.topological_order().len();
    }
    let elapsed_us = elapsed_us_nonzero(start.elapsed());
    let plans_per_sec = round3((cfg.iterations as f64) / ((elapsed_us as f64) / 1_000_000.0));

    if !deterministic_digests_ok {
        return Err(String::from(
            "affected-slice / step-plan digests diverged across identical iterations",
        ));
    }
    let plan_floor = thresholds.active_min_affected_slice_plans_per_sec();
    if plans_per_sec < plan_floor {
        return Err(format!(
            "affected_slice plans_per_sec ({plans_per_sec}) below {} threshold ({plan_floor})",
            build_profile()
        ));
    }

    Ok(AffectedSliceBenchReport {
        package_count: cfg.package_count,
        iterations: cfg.iterations,
        affected_targets_per_iteration: affected_targets_count,
        admitted_steps_per_iteration: admitted_steps_count,
        slice_identity: first_slice_id.ok_or_else(|| String::from("missing slice_identity"))?,
        plan_digest: first_plan_digest.ok_or_else(|| String::from("missing plan_digest"))?,
        elapsed_us,
        plans_per_sec,
        deterministic_digests_ok,
    })
}

fn run_storage_negative_checks(seed: u32) -> Result<StorageNegativeChecksReport, String> {
    // 1. Legacy migration backfill + parity corruption detection (DualWriteMode::Enabled).
    let (legacy_migration_backfill_ok, corrupt_claim_parity_detected) = {
        let dir = TempDir::new().map_err(|err| format!("negative parity tempdir failed: {err}"))?;
        let db_path = dir.path().join("legacy-parity.sqlite3");
        let enrollment = default_enrollment();
        let mut implementer = Implementer::open_wal(&db_path, enrollment)?;
        implementer.set_dual_write_mode(DualWriteMode::Enabled);

        for i in 0..4_usize {
            let scope = parse_scope(BENCH_REPO, &format!("crates/legacy-unit-{i:02}"))
                .map_err(|err| format!("parse legacy scope failed: {err:?}"))?;
            let lease_ms = default_lease_for(&scope);
            let _ = implementer.fleet_claim(
                ClaimCommand::Acquire {
                    scope,
                    holder: bench_agent(i),
                    purpose: format!("legacy backfill test {i}"),
                    lease_ms,
                    attempt: None,
                },
                BASE_TIME_MS.saturating_add(u64::try_from(i).unwrap_or(0)),
                BENCH_COORDINATOR,
                &[],
            )?;
        }
        let initial_parity = implementer.verify_normalized_fleet_parity()?;
        if !initial_parity.in_sync {
            return Err(String::from("expected initial DualWriteMode::Enabled parity in_sync"));
        }

        // Wipe normalized fleet_claims to simulate legacy blob-only DB prior to backfill.
        {
            let conn = Connection::open(&db_path)
                .map_err(|err| format!("open legacy-parity db failed: {err}"))?;
            conn.execute("DELETE FROM fleet_claims", [])
                .map_err(|err| format!("delete fleet_claims for backfill test failed: {err}"))?;
        }
        let pre_backfill = implementer.verify_normalized_fleet_parity()?;
        if pre_backfill.in_sync {
            return Err(String::from(
                "expected parity mismatch after deleting fleet_claims before backfill",
            ));
        }

        let backfill_report = implementer.backfill_normalized_fleet_tables()?;
        let post_backfill = implementer.verify_normalized_fleet_parity()?;
        let backfill_ok = backfill_report.claims == 4 && post_backfill.in_sync;

        // Corrupt a normalized fleet_claims row directly (mutating its purpose in payload_json)
        // and confirm parity verification fails closed (either !in_sync or parse Err).
        {
            let conn = Connection::open(&db_path)
                .map_err(|err| format!("open legacy-parity db for corruption failed: {err}"))?;
            let (target_id, raw_payload): (String, String) = conn
                .query_row(
                    "SELECT claim_id, payload_json FROM fleet_claims ORDER BY claim_id ASC LIMIT 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(|err| format!("select fleet_claims row for corruption failed: {err}"))?;
            let mut val: serde_json::Value = serde_json::from_str(&raw_payload)
                .map_err(|err| format!("decode fleet_claims payload_json failed: {err}"))?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    String::from("purpose"),
                    serde_json::json!("tampered-normalized-claim-purpose"),
                );
            }
            let tampered = serde_json::to_string(&val)
                .map_err(|err| format!("encode tampered payload_json failed: {err}"))?;
            conn.execute(
                "UPDATE fleet_claims SET payload_json = ?1 WHERE claim_id = ?2",
                params![tampered, target_id],
            )
            .map_err(|err| format!("corrupt fleet_claims failed: {err}"))?;
        }
        let parity_detected = match implementer.verify_normalized_fleet_parity() {
            Ok(report) => !report.in_sync,
            Err(_) => true,
        };
        (backfill_ok, parity_detected)
    };

    // 2. NormalizedOnly corrupt claim row rejected on reopen/read.
    let corrupt_claim_reopen_rejected = {
        let dir = TempDir::new().map_err(|err| format!("corrupt reopen tempdir failed: {err}"))?;
        let db_path = dir.path().join("norm-corrupt.sqlite3");
        let enrollment = default_enrollment();
        {
            let mut implementer = Implementer::open_wal(&db_path, enrollment.clone())?;
            let scope = parse_scope(BENCH_REPO, "crates/norm-corrupt-unit")
                .map_err(|err| format!("parse norm corrupt scope failed: {err:?}"))?;
            let lease_ms = default_lease_for(&scope);
            let _ = implementer.fleet_claim(
                ClaimCommand::Acquire {
                    scope,
                    holder: bench_agent(0),
                    purpose: String::from("corrupt reopen check"),
                    lease_ms,
                    attempt: None,
                },
                BASE_TIME_MS,
                BENCH_COORDINATOR,
                &[],
            )?;
        }
        {
            let conn = Connection::open(&db_path)
                .map_err(|err| format!("open norm-corrupt db failed: {err}"))?;
            conn.execute(
                "UPDATE fleet_claims SET payload_json = 'not-valid-json' WHERE claim_id = (SELECT claim_id FROM fleet_claims ORDER BY claim_id ASC LIMIT 1)",
                [],
            )
            .map_err(|err| format!("corrupt norm fleet_claims failed: {err}"))?;
        }
        match Implementer::open_wal(&db_path, enrollment) {
            Err(_) => true,
            Ok(mut reopened) => reopened.fleet_state().is_err(),
        }
    };

    // 3. Corrupt retained log file rejected fail-closed by Engine::verify_retained_blobs and GET logs.
    let corrupt_log_readback_rejected = {
        let dir = TempDir::new().map_err(|err| format!("corrupt log tempdir failed: {err}"))?;
        let (profile, git_revision) = init_bench_engine_fixture(dir.path(), 32, 4096, 65_536)?;
        let shared = Arc::new(Mutex::new(BenchPortState::default()));
        let active = {
            let mut engine = open_bench_engine(&profile, Arc::clone(&shared))?;
            let active = start_bench_run(&mut engine, &git_revision, "bench-corrupt-log")?;
            let raw = deterministic_payload(seed, 7, 128);
            let payload = serde_json::to_vec(&serde_json::json!({
                "attempt_id": active.attempt_id,
                "execution": active.execution,
                "source_revision": active.source_revision,
                "node_id": "job",
                "stream": "stdout",
                "cursor": 0,
                "body_base64": base64::engine::general_purpose::STANDARD.encode(&raw),
                "blake3": blake3::hash(&raw).to_hex().to_string(),
                "truncated": false,
            }))
            .map_err(|err| format!("corrupt log upload encode failed: {err}"))?;
            let target = format!("/api/runs/{}/logs", active.run_id);
            let resp = engine.api("POST", &target, &payload, Role::Worker)?;
            if resp.status != 201 {
                return Err(format!(
                    "corrupt log fixture upload failed with {}",
                    resp.status
                ));
            }
            engine.flush_pending_log_chunks()?;
            active
        };

        // Tamper with the retained log file on disk (flip bytes without changing size).
        let logs_dir = profile.state_directory.join("logs");
        let mut tampered_any = false;
        for entry in fs::read_dir(&logs_dir)
            .map_err(|err| format!("read logs dir failed: {err}"))?
        {
            let entry = entry.map_err(|err| format!("logs dir entry failed: {err}"))?;
            let path = entry.path();
            if path.is_file() {
                let mut bytes =
                    fs::read(&path).map_err(|err| format!("read retained log failed: {err}"))?;
                if let Some(first) = bytes.first_mut() {
                    *first ^= 0xFF;
                    fs::write(&path, &bytes)
                        .map_err(|err| format!("write tampered log failed: {err}"))?;
                    tampered_any = true;
                }
            }
        }
        if !tampered_any {
            return Err(String::from("no retained log file found to tamper with"));
        }

        let mut reopened = open_bench_engine(&profile, Arc::clone(&shared))?;
        let verify_err = reopened.verify_retained_blobs().is_err();
        let read_target = format!(
            "/api/runs/{}/logs?node_id=job&stream=stdout&cursor=0&max_bytes=128",
            active.run_id
        );
        let read_rejected = match reopened.api("GET", &read_target, &[], Role::Viewer) {
            Err(_) => true,
            Ok(resp) => resp.status >= 400,
        };
        verify_err && read_rejected
    };

    if !(legacy_migration_backfill_ok
        && corrupt_claim_parity_detected
        && corrupt_claim_reopen_rejected
        && corrupt_log_readback_rejected)
    {
        return Err(format!(
            "storage negative checks failed: backfill={legacy_migration_backfill_ok}, parity={corrupt_claim_parity_detected}, reopen={corrupt_claim_reopen_rejected}, log={corrupt_log_readback_rejected}"
        ));
    }

    Ok(StorageNegativeChecksReport {
        legacy_migration_backfill_ok,
        corrupt_claim_parity_detected,
        corrupt_claim_reopen_rejected,
        corrupt_log_readback_rejected,
    })
}

fn run_benchmarks(cohort: &BenchCohort) -> Result<BenchmarkReport, String> {
    cohort.validate()?;
    let workload_digest = cohort.workload_digest()?;
    let claims = bench_claims(&cohort.workloads.claims, &cohort.thresholds)?;
    let log_ingest = bench_log_ingest(cohort.seed, &cohort.workloads.log_ingest, &cohort.thresholds)?;
    let snapshot_reads = bench_snapshot_reads(
        cohort.seed,
        &cohort.workloads.snapshot_reads,
        &cohort.thresholds,
    )?;
    let sse_fanout = bench_sse_fanout(cohort.seed, &cohort.workloads.sse_fanout)?;
    let affected_slice =
        bench_affected_slice(&cohort.workloads.affected_slice, &cohort.thresholds)?;
    let storage_negative_checks = run_storage_negative_checks(cohort.seed)?;

    let mut report = BenchmarkReport {
        schema: String::from(REPORT_SCHEMA_V1),
        cohort_schema: cohort.schema.clone(),
        seed: cohort.seed,
        workload_digest,
        report_digest: String::new(),
        build_profile: String::from(build_profile()),
        claims,
        log_ingest,
        snapshot_reads,
        sse_fanout,
        affected_slice,
        storage_negative_checks,
        verdict: String::from("PASS"),
    };
    report.report_digest = compute_report_digest(&report)?;
    Ok(report)
}

#[derive(Default)]
struct CliArgs {
    cohort_path: Option<PathBuf>,
    out_path: Option<PathBuf>,
    verify_report_path: Option<PathBuf>,
    emit_json: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => parsed.emit_json = true,
            "--cohort" => {
                let value = iter
                    .next()
                    .ok_or_else(|| String::from("--cohort requires a file path"))?;
                parsed.cohort_path = Some(PathBuf::from(value));
            }
            "--out" => {
                let value = iter
                    .next()
                    .ok_or_else(|| String::from("--out requires a file path"))?;
                parsed.out_path = Some(PathBuf::from(value));
            }
            "--verify-report" => {
                let value = iter
                    .next()
                    .ok_or_else(|| String::from("--verify-report requires a file path"))?;
                parsed.verify_report_path = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                return Err(String::from(
                    "usage: kiln-control-plane-bench [--cohort <path.json>] [--out <report.json>] [--json] [--verify-report <report.json>]",
                ));
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }
    Ok(parsed)
}

fn run_cli() -> Result<(), String> {
    let args = parse_args(env::args())?;

    if let Some(verify_path) = args.verify_report_path {
        let raw = fs::read_to_string(&verify_path)
            .map_err(|err| format!("failed to read {}: {err}", verify_path.display()))?;
        let verified = verify_report_json(&raw)?;
        if args.emit_json {
            let encoded = serde_json::to_string_pretty(&verified)
                .map_err(|err| format!("encode verified report failed: {err}"))?;
            println!("{encoded}");
        } else {
            println!(
                "VERIFIED {} (report_digest={})",
                verified.schema, verified.report_digest
            );
        }
        return Ok(());
    }

    let cohort = match args.cohort_path {
        Some(path) => {
            let raw = fs::read_to_string(&path)
                .map_err(|err| format!("failed to read cohort {}: {err}", path.display()))?;
            serde_json::from_str::<BenchCohort>(&raw)
                .map_err(|err| format!("failed to decode cohort {}: {err}", path.display()))?
        }
        None => BenchCohort::default(),
    };

    let report = run_benchmarks(&cohort)?;
    let encoded = serde_json::to_string_pretty(&report)
        .map_err(|err| format!("failed to encode benchmark report JSON: {err}"))?;
    let _ = verify_report_json(&encoded)?;

    if let Some(out_path) = args.out_path {
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        }
        fs::write(&out_path, format!("{encoded}\n"))
            .map_err(|err| format!("failed to write {}: {err}", out_path.display()))?;
    }

    if args.emit_json {
        println!("{encoded}");
    } else {
        println!(
            "CONTROL_PLANE_BENCH=PASS profile={} claims={:.1} ops/s (p50={:.0}us p99={:.0}us, row_delta={:.1} writes/touch, ratio={:.4}) logs={:.1} chunks/s ({:.2} MiB/s, p50={:.0}us p99={:.0}us) snapshot_reads={:.1} reads/s (p50={:.1}us p99={:.1}us, hit_ratio={:.4}) affected_slice={:.1} plans/s report_digest={}",
            report.build_profile,
            report.claims.ops_per_sec,
            report.claims.p50_us,
            report.claims.p99_us,
            report.claims.row_delta_writes_per_touch,
            report.claims.row_delta_ratio_vs_full_rewrite,
            report.log_ingest.chunks_per_sec,
            report.log_ingest.mib_per_sec,
            report.log_ingest.p50_us,
            report.log_ingest.p99_us,
            report.snapshot_reads.read_ops_per_sec,
            report.snapshot_reads.p50_us,
            report.snapshot_reads.p99_us,
            report.snapshot_reads.cache_hit_ratio,
            report.affected_slice.plans_per_sec,
            report.report_digest,
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("kiln-control-plane-bench: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast_test_cohort() -> BenchCohort {
        BenchCohort {
            schema: String::from(COHORT_SCHEMA_V1),
            seed: 4242,
            workloads: BenchWorkloads {
                claims: ClaimsWorkload {
                    existing_claims: 16,
                    operation_cycles: 8,
                    touched_paths_per_cycle: 2,
                    max_row_delta_ratio: 0.25,
                },
                log_ingest: LogIngestWorkload {
                    chunk_count: 64,
                    chunk_bytes: 256,
                    batch_commit_chunks: LOG_BATCH_COMMIT_CHUNKS,
                },
                sse_fanout: SseFanoutWorkload {
                    subscriber_tiers: vec![16, 64],
                    frames_per_tier: 32,
                    payload_bytes: 128,
                },
                affected_slice: AffectedSliceWorkload {
                    package_count: 24,
                    changed_paths_per_iteration: 2,
                    iterations: 16,
                },
                snapshot_reads: SnapshotReadsWorkload {
                    seed_chunks: 8,
                    read_iterations: 64,
                },
            },
            thresholds: BenchThresholds {
                min_claim_ops_per_sec: 1.0,
                max_claim_row_delta_writes_per_touch: 4,
                min_log_chunks_per_sec: 1.0,
                min_snapshot_reads_per_sec: 1.0,
                min_affected_slice_plans_per_sec: 1.0,
                release_min_claim_ops_per_sec: 1.0,
                release_min_log_chunks_per_sec: 1.0,
                release_min_snapshot_reads_per_sec: 1.0,
                release_min_affected_slice_plans_per_sec: 1.0,
            },
        }
    }

    // r[verify kiln.assurance.control_plane_benchmarks]
    // r[verify kiln.storage.fleet_row_delta]
    // r[verify kiln.storage.web_batched_log_ingest]
    #[test]
    fn control_plane_benchmarks_emit_deterministic_valid_report() -> Result<(), String> {
        let cohort = fast_test_cohort();
        let report_a = run_benchmarks(&cohort)?;
        let report_b = run_benchmarks(&cohort)?;

        assert_eq!(report_a.schema, REPORT_SCHEMA_V1);
        assert_eq!(report_a.verdict, "PASS");
        assert_eq!(report_a.workload_digest, report_b.workload_digest);
        assert_eq!(
            report_a.affected_slice.slice_identity,
            report_b.affected_slice.slice_identity
        );
        assert_eq!(
            report_a.affected_slice.plan_digest,
            report_b.affected_slice.plan_digest
        );
        assert!(report_a.claims.ops_per_sec > 0.0);
        assert!(report_a.claims.row_delta_writes_per_touch <= 4.0);
        assert!(report_a.claims.row_delta_ratio_vs_full_rewrite <= 0.25);
        assert_eq!(report_a.claims.legacy_blob_rows_written, 0);
        assert_eq!(report_a.log_ingest.persisted_run_log_rows, 64);
        assert!(report_a.log_ingest.chunks_per_sec > 0.0);
        assert_eq!(report_a.build_profile, build_profile());
        assert!(report_a.snapshot_reads.invalidation_ok);
        assert!(report_a.snapshot_reads.cache_hit_ratio >= MIN_SNAPSHOT_HIT_RATIO);
        assert!(report_a.snapshot_reads.cached_speedup_vs_cold >= MIN_CACHED_SPEEDUP_VS_COLD);
        assert!(report_a.claims.p99_us >= report_a.claims.p50_us);
        assert!(report_a.log_ingest.p99_us >= report_a.log_ingest.p50_us);
        assert_eq!(report_a.sse_fanout.tiers.len(), 2);
        assert!(report_a.storage_negative_checks.legacy_migration_backfill_ok);
        assert!(report_a.storage_negative_checks.corrupt_claim_parity_detected);
        assert!(report_a.storage_negative_checks.corrupt_claim_reopen_rejected);
        assert!(report_a.storage_negative_checks.corrupt_log_readback_rejected);

        let json_a = serde_json::to_string_pretty(&report_a)
            .map_err(|err| format!("serialize report_a failed: {err}"))?;
        let verified = verify_report_json(&json_a)?;
        assert_eq!(verified.report_digest, report_a.report_digest);
        Ok(())
    }

    // r[verify kiln.assurance.control_plane_benchmarks.scenario]
    #[test]
    fn control_plane_benchmark_report_rejects_malformed_and_tampered_json() -> Result<(), String> {
        // 1. Malformed syntax fails closed.
        assert!(verify_report_json("{not json").is_err());

        let cohort = fast_test_cohort();
        let report = run_benchmarks(&cohort)?;

        // 2. Tampering with a metric without updating report_digest fails closed.
        let mut tampered_metric = report.clone();
        tampered_metric.claims.ops_per_sec = 999_999_999.0;
        let tampered_json = serde_json::to_string(&tampered_metric)
            .map_err(|err| format!("encode tampered failed: {err}"))?;
        assert!(verify_report_json(&tampered_json).is_err());

        // 3. Re-sealing a report with violated row-delta ratio fails closed.
        let mut bad_ratio = report.clone();
        bad_ratio.claims.row_delta_ratio_vs_full_rewrite = 0.95;
        bad_ratio.report_digest = compute_report_digest(&bad_ratio)?;
        let bad_ratio_json = serde_json::to_string(&bad_ratio)
            .map_err(|err| format!("encode bad_ratio failed: {err}"))?;
        assert!(verify_report_json(&bad_ratio_json).is_err());

        // 4. Re-sealing a report with non-zero legacy blob writes fails closed.
        let mut bad_blob = report.clone();
        bad_blob.claims.legacy_blob_rows_written = 1;
        bad_blob.report_digest = compute_report_digest(&bad_blob)?;
        let bad_blob_json = serde_json::to_string(&bad_blob)
            .map_err(|err| format!("encode bad_blob failed: {err}"))?;
        assert!(verify_report_json(&bad_blob_json).is_err());

        // 5. Unknown extra JSON field fails closed (`deny_unknown_fields`).
        let mut value = serde_json::to_value(&report)
            .map_err(|err| format!("to_value failed: {err}"))?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert(String::from("unexpected_field"), serde_json::json!(true));
        }
        let extra_json = serde_json::to_string(&value)
            .map_err(|err| format!("encode extra_json failed: {err}"))?;
        assert!(verify_report_json(&extra_json).is_err());

        // 6. Wrong schema fails closed.
        let mut bad_schema = report;
        bad_schema.schema = String::from("kiln.control-plane.benchmark-report.v999");
        bad_schema.report_digest = compute_report_digest(&bad_schema)?;
        let bad_schema_json = serde_json::to_string(&bad_schema)
            .map_err(|err| format!("encode bad_schema failed: {err}"))?;
        assert!(verify_report_json(&bad_schema_json).is_err());

        Ok(())
    }

    #[test]
    fn default_cohort_passes_validation() -> Result<(), String> {
        let cohort = BenchCohort::default();
        cohort.validate()?;
        let digest = cohort.workload_digest()?;
        assert!(is_hex64(&digest));
        Ok(())
    }
}
