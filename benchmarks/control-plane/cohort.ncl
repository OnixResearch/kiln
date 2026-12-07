# Canonical deterministic benchmark cohort for Kiln control-plane and CI paths.
# Zero wall-clock flakiness: fixed deterministic workload sizes and conservative
# structural invariance thresholds.
# r[impl kiln.assurance.control_plane_benchmarks]
let Contract = import "contract.ncl" in
{
  schema = "kiln.control-plane.benchmark.v1",
  seed = 1001001,
  workloads = {
    claims = {
      existing_claims = 64,
      operation_cycles = 32,
      touched_paths_per_cycle = 3,
      max_row_delta_ratio = 0.25,
    },
    log_ingest = {
      chunk_count = 96,
      chunk_bytes = 512,
      batch_commit_chunks = 16,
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
  },
  thresholds = {
    min_claim_ops_per_sec = 1.0,
    max_claim_row_delta_writes_per_touch = 4,
    min_log_chunks_per_sec = 1.0,
    min_affected_slice_plans_per_sec = 1.0,
  },
} | Contract.Cohort
