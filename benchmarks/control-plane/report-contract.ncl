# Fail-closed Nickel report contract for kiln.control-plane.benchmark-report.v1.
# r[impl kiln.assurance.control_plane_benchmarks]
# r[impl kiln.assurance.control_plane_benchmarks.scenario]
let Exact = fun expected => std.contract.from_predicate (fun value => value == expected) in
let Integer = fun low high => std.contract.from_predicate (fun x =>
  std.is_number x && x >= low && x <= high && std.number.floor x == x) in
let PositiveNumber = std.contract.from_predicate (fun x => std.is_number x && x > 0) in
let NonNegativeNumber = std.contract.from_predicate (fun x => std.is_number x && x >= 0) in
let Hex64 = std.contract.from_predicate (fun x =>
  std.is_string x && std.string.is_match "^[0-9a-f]{64}$" x) in
let NonEmpty = std.contract.from_predicate (fun xs => std.array.length xs >= 1) in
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
{
  Report = {
    schema | Exact "kiln.control-plane.benchmark-report.v1",
    cohort_schema | Exact "kiln.control-plane.benchmark.v1",
    seed | Integer 1 4294967295,
    workload_digest | Hex64,
    report_digest | Hex64,
    claims | {
      existing_claims | Integer 16 1024,
      operation_cycles | Integer 8 512,
      total_ops | Integer 32 10000,
      elapsed_us | Integer 1 600000000,
      ops_per_sec | PositiveNumber,
      sqlite_journal_mode | Exact "wal",
      row_delta_writes_per_touch | PositiveNumber | std.contract.from_predicate (fun w => w <= 4),
      row_delta_ratio_vs_full_rewrite | PositiveNumber | std.contract.from_predicate (fun r => r <= 0.25),
      legacy_blob_rows_written | Exact 0,
      reopen_claims_verified | Integer 16 1024,
      normalized_reopen_ok | Exact true,
    } | std.contract.from_predicate (fun c =>
      c.total_ops == c.operation_cycles * 4
      && c.reopen_claims_verified == c.existing_claims),
    log_ingest | {
      chunks_ingested | Integer 64 512,
      chunk_bytes | Integer 64 4096,
      total_bytes | Integer 4096 2097152,
      batch_commit_chunks | Exact 16,
      expected_batch_flushes | Integer 4 64,
      sqlite_journal_mode | Exact "wal",
      synchronous_mode_during_ingest | Exact "normal",
      persisted_run_log_rows | Integer 64 512,
      elapsed_us | Integer 1 600000000,
      chunks_per_sec | PositiveNumber,
      mib_per_sec | PositiveNumber,
      reopen_readback_ok | Exact true,
      retained_blobs_verified | Exact true,
    } | std.contract.from_predicate (fun l =>
      l.total_bytes == l.chunks_ingested * l.chunk_bytes
      && l.persisted_run_log_rows == l.chunks_ingested),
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
  },
}
