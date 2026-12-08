# Typed Nickel contract for deterministic Kiln control-plane & CI benchmarks.
# r[impl kiln.assurance.control_plane_benchmarks]
let Exact = fun expected => std.contract.from_predicate (fun value => value == expected) in
let Integer = fun low high => std.contract.from_predicate (fun x =>
  std.is_number x && x >= low && x <= high && std.number.floor x == x) in
let PositiveNumber = std.contract.from_predicate (fun x => std.is_number x && x > 0) in
let AtLeast = fun floor => std.contract.from_predicate (fun x => std.is_number x && x >= floor) in
let Ratio = std.contract.from_predicate (fun x => std.is_number x && x > 0 && x <= 1) in
let NonEmpty = std.contract.from_predicate (fun xs => std.array.length xs >= 1) in
let StrictlyIncreasing = std.contract.from_predicate (fun xs =>
  let n = std.array.length xs in
  n >= 1 && (std.array.fold_left
    (fun acc x => { ok = acc.ok && (acc.prev < x), prev = x })
    { ok = true, prev = 0 }
    xs).ok) in
# Throughput ratchet: the lowest floors a cohort may declare and a report may measure.
# `debug` gates unoptimized builds (what workflows/kiln-100x-verify.ncl runs); `release`
# gates optimized builds. Floors only ever move up: lowering one is a contract violation
# for every cohort and report that was admitted under the higher floor.
let ratchet = {
  debug = {
    claim_ops_per_sec = 1500,
    log_chunks_per_sec = 1000,
    snapshot_reads_per_sec = 100000,
    affected_slice_plans_per_sec = 100,
  },
  release = {
    claim_ops_per_sec = 4000,
    log_chunks_per_sec = 8000,
    snapshot_reads_per_sec = 1000000,
    affected_slice_plans_per_sec = 2000,
  },
} in
{
  Ratchet = ratchet,
  Cohort = {
    schema | Exact "kiln.control-plane.benchmark.v1",
    seed | Integer 1 4294967295,
    workloads | {
      claims | {
        existing_claims | Integer 16 1024,
        operation_cycles | Integer 8 512,
        touched_paths_per_cycle | Integer 1 16,
        max_row_delta_ratio | Ratio,
      },
      log_ingest | {
        chunk_count | Integer 64 512 | std.contract.from_predicate (fun n => n % 64 == 0),
        chunk_bytes | Integer 64 4096,
        batch_commit_chunks | Exact 64,
      },
      sse_fanout | {
        subscriber_tiers | Array (Integer 1 256) | NonEmpty | StrictlyIncreasing,
        frames_per_tier | Integer 16 1024,
        payload_bytes | Integer 32 4096,
      },
      affected_slice | {
        package_count | Integer 16 256,
        changed_paths_per_iteration | Integer 1 16,
        iterations | Integer 8 512,
      },
      snapshot_reads | {
        seed_chunks | Integer 8 128,
        read_iterations | Integer 64 100000,
      },
    },
    thresholds | {
      min_claim_ops_per_sec | AtLeast ratchet.debug.claim_ops_per_sec,
      max_claim_row_delta_writes_per_touch | Integer 1 8,
      min_log_chunks_per_sec | AtLeast ratchet.debug.log_chunks_per_sec,
      min_snapshot_reads_per_sec | AtLeast ratchet.debug.snapshot_reads_per_sec,
      min_affected_slice_plans_per_sec | AtLeast ratchet.debug.affected_slice_plans_per_sec,
      release_min_claim_ops_per_sec | AtLeast ratchet.release.claim_ops_per_sec,
      release_min_log_chunks_per_sec | AtLeast ratchet.release.log_chunks_per_sec,
      release_min_snapshot_reads_per_sec | AtLeast ratchet.release.snapshot_reads_per_sec,
      release_min_affected_slice_plans_per_sec | AtLeast ratchet.release.affected_slice_plans_per_sec,
    },
  },
}
