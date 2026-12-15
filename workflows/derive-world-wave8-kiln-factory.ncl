# Typed Lattice 9-node DAG for Derive-the-World Wave 8:
# Autonomous Speculative, BranchFS-Fenced & Canary-Rolled Factory —
# O(1) claim-fenced CoW branchfs sandboxes (kiln-workspace-branchfs),
# speculative multi-arch pre-building (speculative_build.rs + rollout_loop.rs),
# dual-host VerifiedBitForBit equivocation auto-cordon (reproducibility.rs),
# 4-gate canary rolling deployment FSM (canary_rollout.rs + rollout-status),
# REPRO_SEED DST replay + secret-screened remediate-apply (kiln-sim),
# microVM/celld live-migratable derivation workers (kiln-microvm + guest-move),
# and multi-forge zero-drift admission (GitHub/Radicle/Patchgate/CDEvents).
#
# Cairn changes:
#   - OnixResearch/kiln/.cairn/changes/derive-world-kiln-autonomous-factory
#   - OnixResearch/kiln/.cairn/changes/gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave8-kiln-factory.ncl
#   nickel export workflows/derive-world-wave8-kiln-factory.ncl >/dev/null
#   lattice import workflows/derive-world-wave8-kiln-factory.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE8_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave8\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-kiln-autonomous-factory --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave8.json\"; cairn change show gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-drift-gate.json\"; printf 'WAVE8_PREFLIGHT=PASS\\n'"
in
let branchfs_patchgate_cmd =
  "%{prelude} (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-branchfs-patchgate.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-workspace-branchfs -p kiln-adapter-patchgate -p kiln-adapter-radicle -p kiln-adapter-cdevents); printf 'ARM_BRANCHFS_PATCHGATE=PASS\\n'"
in
let speculative_canary_cmd =
  "%{prelude} (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-speculative-canary.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-fleet-core -- speculative_build canary_rollout watchdog_gate); printf 'ARM_SPECULATIVE_CANARY=PASS\\n'"
in
let repro_dst_cmd =
  "%{prelude} if (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-repro-quorum.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-mantle -- reproducibility) && (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-sim-dst.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-sim) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-repro-quorum.log\" && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-kiln-sim-dst.log\"; then printf 'REPRO_VERDICT=verified_bit_for_bit\\n' > \"$OUT_ROOT/REPRO_VERDICT.txt\"; else printf 'REPRO_VERDICT=equivocation\\n' > \"$OUT_ROOT/REPRO_VERDICT.txt\"; fi; cat \"$OUT_ROOT/REPRO_VERDICT.txt\""
in
let microvm_celld_cmd =
  "%{prelude} (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-microvm-celld.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-microvm -p kiln-adapter-celld); printf 'ARM_MICROVM_CELLD=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/kiln-wave8.json\" \"$OUT_ROOT/kiln-drift-gate.json\" \"$OUT_ROOT/arm-branchfs-patchgate.log\" \"$OUT_ROOT/arm-speculative-canary.log\" \"$OUT_ROOT/arm-repro-quorum.log\" \"$OUT_ROOT/arm-kiln-sim-dst.log\" \"$OUT_ROOT/REPRO_VERDICT.txt\" \"$OUT_ROOT/arm-microvm-celld.log\"; do test -s \"$f\"; done; grep -q 'REPRO_VERDICT=verified_bit_for_bit' \"$OUT_ROOT/REPRO_VERDICT.txt\"; printf 'WAVE8_VERDICT=PASS\\nwave=8\\narms=4/4\\nrepro_verdict=verified_bit_for_bit\\n' > \"$OUT_ROOT/WAVE8_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE8_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave8-kiln-factory",
      description = "Wave 8 Kiln Autonomous Factory DAG: parallel verification of O(1) claim-fenced CoW branchfs + multi-forge Patchgate/Radicle/CDEvents, speculative multi-arch pre-building + 4-gate canary rollout FSM, dual-host VerifiedBitForBit equivocation gate + REPRO_SEED DST replay, and hardware-isolated microVM/celld live-migratable derivation workers.",
      created = "2026-12-15T17:22:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 8 & Live Drift-Gate Cairn Changes", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "O(1) Claim-Fenced BranchFS & Multi-Forge Patchgate/Radicle/CDEvents", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Speculative Multi-Arch Planner & 4-Gate Canary Rollout FSM", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Dual-Host VerifiedBitForBit Equivocation & REPRO_SEED DST Replay", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "MicroVM/Celld Hardware-Isolated Workers & Live Guest-Move", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Dual-Host Reproducibility (verified_bit_for_bit vs equivocation)", x = 720, y = 80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "verified", type_tag = "any" }, { id = 22, label = "equivocation", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 8 Autonomous Factory Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "branchfs_patchgate", type_tag = "any" }, { id = 24, label = "speculative_canary", type_tag = "any" }, { id = 25, label = "repro_verified", type_tag = "any" }, { id = 26, label = "microvm_celld", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 8 Autonomous Factory Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE8_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 23 },
      { source = 9, target = 24 },
      { source = 13, target = 20 },
      { source = 21, target = 25 },
      { source = 17, target = 26 },
      { source = 27, target = 28 },
      { source = 29, target = 32 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 kiln_dir branchfs_patchgate_cmd 900,
      make_shell 2 kiln_dir speculative_canary_cmd 900,
      make_shell 3 kiln_dir repro_dst_cmd 900,
      make_shell 4 kiln_dir microvm_celld_cmd 900,
      make_condition 5 [
        { label = "verified", predicate = "contains:REPRO_VERDICT=verified_bit_for_bit" },
        { label = "equivocation", predicate = "ne:REPRO_VERDICT=verified_bit_for_bit" },
      ],
      make_merge 6 ["branchfs_patchgate", "speculative_canary", "repro_verified", "microvm_celld"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
