# Canonical deterministic benchmark cohort for Kiln control-plane and CI paths.
# Workload sizes are fixed and deterministic. Throughput floors are ratcheted: they sit
# at the contract's Ratchet minimums (contract.ncl), far above the former 1.0 ops/sec
# placeholders, so a regression fails the benchmark instead of passing silently.
# r[impl kiln.assurance.control_plane_benchmarks]
let Contract = import "contract.ncl" in
{
  schema = "kiln.control-plane.benchmark.v1",
  seed = 1001001,
  workloads = {
    claims = {
      existing_claims = 64,
      operation_cycles = 128,
      touched_paths_per_cycle = 3,
      max_row_delta_ratio = 0.25,
    },
    log_ingest = {
      chunk_count = 512,
      chunk_bytes = 512,
      batch_commit_chunks = 64,
    },
    sse_fanout = {
      subscriber_tiers = [16, 64],
      frames_per_tier = 128,
      payload_bytes = 256,
    },
    affected_slice = {
      package_count = 48,
      changed_paths_per_iteration = 3,
      iterations = 64,
    },
    snapshot_reads = {
      seed_chunks = 32,
      read_iterations = 4096,
    },
  },
  thresholds = {
    min_claim_ops_per_sec = Contract.Ratchet.debug.claim_ops_per_sec,
    max_claim_row_delta_writes_per_touch = 4,
    min_log_chunks_per_sec = Contract.Ratchet.debug.log_chunks_per_sec,
    min_snapshot_reads_per_sec = Contract.Ratchet.debug.snapshot_reads_per_sec,
    min_affected_slice_plans_per_sec = Contract.Ratchet.debug.affected_slice_plans_per_sec,
    release_min_claim_ops_per_sec = Contract.Ratchet.release.claim_ops_per_sec,
    release_min_log_chunks_per_sec = Contract.Ratchet.release.log_chunks_per_sec,
    release_min_snapshot_reads_per_sec = Contract.Ratchet.release.snapshot_reads_per_sec,
    release_min_affected_slice_plans_per_sec = Contract.Ratchet.release.affected_slice_plans_per_sec,
  },
} | Contract.Cohort
