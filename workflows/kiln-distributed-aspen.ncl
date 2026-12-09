# Typed Lattice 4-node DAG for multi-host Aspen/Molten elastic autoscaling &
# placement orchestration across `britton-desktop`, `aspen3`, `aspen1`, and
# Cloud Hypervisor MicroVMs (pure Nickel + Nushell + Rust; zero Python/POSIX):
#   Node 0: Discover host capacity, queue backlog, and MicroVM pool snapshot
#           (live Kiln fleet HTTP endpoint OR deterministic hermetic fixture/dry-run mode)
#   Node 1: Compute typed `kiln-fleet-core::{autoscaler, placement}` scale & placement plan
#           (bounded worker caps, hourly budget ceiling, FDB limits, disruption guards,
#            pairwise disjoint scopes, fail-closed rejection on invalid/over-budget plans)
#   Node 2: Emit digest-sealed Aspen/Molten realization plan + dispatch handoff receipt
#           (dry-run by default; requires explicit operator opt-in + live mode to mutate)
#   Node 3: Fail-closed verdict & schema verifier (`DISTRIBUTED_ASPEN_VERDICT=PASS|FAIL`)
#
# r[impl kiln.aspen_molten.lattice_elastic_autoscale]
# r[impl kiln.orch.lattice_aspen_loops]
#
# Validate with:
#   nickel typecheck workflows/kiln-distributed-aspen.ncl
#   lattice import workflows/kiln-distributed-aspen.ncl
#   lattice authority inspect kiln-distributed-aspen
#
# Run in hermetic dry-run mode:
#   lattice run --allow-local-effects kiln-distributed-aspen
#
# Optional environment inputs:
#   DISTRIBUTED_ASPEN_MODE             : dry-run (default) | fixture | live
#   DISTRIBUTED_ASPEN_SCENARIO         : backlog-burst (default) | idle-drain | over-budget | invalid-capacity | disruption-blocked
#   DISTRIBUTED_ASPEN_FIXTURE_FILE     : Optional JSON fixture file path overriding built-in scenario
#   DISTRIBUTED_ASPEN_RUN_DIR          : Optional explicit output directory for run receipts
#   DISTRIBUTED_ASPEN_APPLY            : Set to "true" (with live mode + operator confirm) to apply scale mutations
#   DISTRIBUTED_ASPEN_OPERATOR_CONFIRM : Must equal "I_ACCEPT_LIVE_MUTATION" for live apply
#   KILN_FLEET_SERVER                  : Live kiln-fleet HTTP base URL when DISTRIBUTED_ASPEN_MODE=live
#   KILN_FLEET_TOKEN                   : Optional bearer token for live kiln-fleet HTTP requests
#   KILN_FLEET_BIN                     : Optional explicit path to kiln-fleet binary
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let make_shell = S.make_shell in
let discover_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-discover.nu\"" in
let plan_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-plan.nu\"" in
let realize_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-realize.nu\"" in
let verdict_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-verdict.nu\"" in
(
  {
    meta = {
      name = "kiln-distributed-aspen",
      description = "Typed Lattice 4-node elastic autoscaling and multi-host placement DAG across britton-desktop, aspen3, aspen1, and Cloud Hypervisor MicroVMs (pure Rust/Nushell/Nickel): (0) discover live HTTP or hermetic fixture host/MicroVM snapshot, (1) compute bounded kiln-fleet-core::{autoscaler, placement} plan with budget/FDB/disruption gates, (2) emit digest-sealed Aspen/Molten realization plan & handoff receipt (dry-run by default), (3) fail-closed DISTRIBUTED_ASPEN_VERDICT=PASS|FAIL schema & digest verifier.",
      created = "2026-12-07T20:15:00+00:00",
      modified = "2026-12-07T20:15:00+00:00",
    },
    nodes = [
      { id = 0, label = "Discover Aspen Host Capacity & MicroVM Snapshot (Nushell)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Compute kiln-fleet-core Autoscale & Placement Plan", x = 380, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Emit Sealed Aspen/Molten Realization Plan & Receipt", x = 760, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Fail-Closed Verdict & Schema Verifier (PASS|FAIL)", x = 1140, y = 0, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
      { source = 9, target = 12 },
    ],
    configs = [
      make_shell 0 discover_cmd 120 true,
      make_shell 1 plan_cmd 180 true,
      make_shell 2 realize_cmd 180 true,
      make_shell 3 verdict_cmd 60 true,
    ],
    triggers = [],
  }
) | Workflow
