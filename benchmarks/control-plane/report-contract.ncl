# Fail-closed Nickel report contract for kiln.control-plane.benchmark-report.v1.
# r[impl kiln.assurance.control_plane_benchmarks]
# r[impl kiln.assurance.control_plane_benchmarks.scenario]
let Cohort = import "contract.ncl" in
let Ratchet = Cohort.Ratchet in
let Exact = fun expected => std.contract.from_predicate (fun value => value == expected) in
let Integer = fun low high => std.contract.from_predicate (fun x =>
  std.is_number x && x >= low && x <= high && std.number.floor x == x) in
let PositiveNumber = std.contract.from_predicate (fun x => std.is_number x && x > 0) in
let NonNegativeNumber = std.contract.from_predicate (fun x => std.is_number x && x >= 0) in
let Hex64 = std.contract.from_predicate (fun x =>
  std.is_string x && std.string.is_match "^[0-9a-f]{64}$" x) in
let NonEmpty = std.contract.from_predicate (fun xs => std.array.length xs >= 1) in
let BuildProfile = std.contract.from_predicate (fun x => x == "debug" || x == "release") in
let TierFields = {
  subscribers | Integer 1 256,
  frames_published | Integer 16 1024,
  total_deliveries | Integer 16 262144,
  elapsed_us | Integer 1 600000000,
  p50_us | NonNegativeNumber,
  p95_us | NonNegativeNumber,
  p99_us | NonNegativeNumber,
  max_us | NonNegativeNumber,
  deliveries_per_sec | PositiveNumber,
  lag_evictions | Exact 0,
  subscribers_cleaned_up | Exact true,
} in
let TierInvariant = std.contract.from_predicate (fun t =>
  t.total_deliveries == t.subscribers * t.frames_published
  && t.p50_us <= t.p95_us
  && t.p95_us <= t.p99_us
  && t.p99_us <= t.max_us) in
let TierReport = std.contract.Sequence [TierFields, TierInvariant] in
# Measured throughput must clear the ratchet for the profile the report was produced under.
let ThroughputFloors = std.contract.from_predicate (fun r =>
  let floors = if r.build_profile == "release" then Ratchet.release else Ratchet.debug in
  r.claims.ops_per_sec >= floors.claim_ops_per_sec
  && r.log_ingest.chunks_per_sec >= floors.log_chunks_per_sec
  && r.snapshot_reads.read_ops_per_sec >= floors.snapshot_reads_per_sec
  && r.affected_slice.plans_per_sec >= floors.affected_slice_plans_per_sec) in
let ReportShape = {
    schema | Exact "kiln.control-plane.benchmark-report.v1",
    cohort_schema | Exact "kiln.control-plane.benchmark.v1",
    seed | Integer 1 4294967295,
    workload_digest | Hex64,
    report_digest | Hex64,
    build_profile | BuildProfile,
    claims | {
      existing_claims | Integer 16 1024,
      operation_cycles | Integer 8 512,
      total_ops | Integer 32 10000,
      elapsed_us | Integer 1 600000000,
      ops_per_sec | PositiveNumber,
      p50_us | NonNegativeNumber,
      p99_us | NonNegativeNumber,
      sqlite_journal_mode | Exact "wal",
      row_delta_writes_per_touch | PositiveNumber | std.contract.from_predicate (fun w => w <= 4),
      row_delta_ratio_vs_full_rewrite | PositiveNumber | std.contract.from_predicate (fun r => r <= 0.25),
      legacy_blob_rows_written | Exact 0,
      reopen_claims_verified | Integer 16 1024,
      normalized_reopen_ok | Exact true,
    } | std.contract.from_predicate (fun c =>
      c.total_ops == c.operation_cycles * 4
      && c.p50_us <= c.p99_us
      && c.reopen_claims_verified == c.existing_claims),
    log_ingest | {
      chunks_ingested | Integer 64 512,
      chunk_bytes | Integer 64 4096,
      total_bytes | Integer 4096 2097152,
      batch_commit_chunks | Exact 64,
      expected_batch_flushes | Integer 1 8,
      sqlite_journal_mode | Exact "wal",
      synchronous_mode_during_ingest | Exact "normal",
      persisted_run_log_rows | Integer 64 512,
      elapsed_us | Integer 1 600000000,
      chunks_per_sec | PositiveNumber,
      mib_per_sec | PositiveNumber,
      p50_us | NonNegativeNumber,
      p99_us | NonNegativeNumber,
      reopen_readback_ok | Exact true,
      retained_blobs_verified | Exact true,
    } | std.contract.from_predicate (fun l =>
      l.total_bytes == l.chunks_ingested * l.chunk_bytes
      && l.p50_us <= l.p99_us
      && l.persisted_run_log_rows == l.chunks_ingested),
    snapshot_reads | {
      seed_chunks | Integer 8 128,
      read_iterations | Integer 64 100000,
      elapsed_us | Integer 1 600000000,
      read_ops_per_sec | PositiveNumber,
      p50_us | NonNegativeNumber,
      p99_us | NonNegativeNumber,
      cache_hits | Integer 1 100000000,
      cache_misses | Integer 0 100000000,
      cold_read_p50_us | PositiveNumber,
      cached_speedup_vs_cold | std.contract.from_predicate (fun x => std.is_number x && x >= 5),
      cache_hit_ratio | std.contract.from_predicate (fun x => std.is_number x && x >= 0.9 && x <= 1),
      invalidation_ok | Exact true,
    } | std.contract.from_predicate (fun s => s.p50_us <= s.p99_us),
    sse_fanout | {
      tiers | Array TierReport | NonEmpty,
    },
    affected_slice | {
      package_count | Integer 16 256,
      iterations | Integer 8 512,
      affected_targets_per_iteration | Integer 1 256,
      admitted_steps_per_iteration | Integer 1 128,
      slice_identity | Hex64,
      plan_digest | Hex64,
      elapsed_us | Integer 1 600000000,
      plans_per_sec | PositiveNumber,
      deterministic_digests_ok | Exact true,
    },
    storage_negative_checks | {
      legacy_migration_backfill_ok | Exact true,
      corrupt_claim_parity_detected | Exact true,
      corrupt_claim_reopen_rejected | Exact true,
      corrupt_log_readback_rejected | Exact true,
    },
    verdict | Exact "PASS",
} in
{
  Report = std.contract.Sequence [ReportShape, ThroughputFloors],
}
