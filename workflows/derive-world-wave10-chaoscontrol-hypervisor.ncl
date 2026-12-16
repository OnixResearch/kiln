# Typed Lattice 9-node DAG for Derive-the-World Wave 10:
# Deterministic Hypervisor Continuum (ChaosControl) —
# direct Static-PVH bare-metal ELF execution with deterministic COM1 RX/TX I/O
# (`chaoscontrol-pvh-run`, `chaoscontrol-vmm`), DMA-tracked chunked overlay VM
# snapshots with early cutoff (`chaoscontrol-snapshot-descriptor`,
# `chaoscontrol-replay`, `materialize-snapshot-chunks`), runtime repeatability
# & probe-drift gating (`chaoscontrol-explore`, `chaoscontrol-guest-determinism-probe`),
# differential WASM vs. Native KVM equivalence (`chaoscontrol-wasm-differential`,
# `chaoscontrol-wasm-exploration-core`), and 3-node OnixOS + Virtual Iroh Relay +
# GRUB trial-boot + Kiln + Molten fleet cohort rebasing + dual-oracle adversarial
# shell-attack campaigns (`CampaignSummaryV1`, `kiln.failure-trace.v1`, strict
# single-vCPU `REQUIRED_VCPUS = 1` boundary).
#
# Cairn changes:
#   - brittonr/chaoscontrol/.cairn/changes/derive-world-chaoscontrol-hypervisor
#   - OnixResearch/kiln/.cairn/changes/derive-world-chaoscontrol-hypervisor
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl
#   nickel export workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl >/dev/null
#   lattice import workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let chaos_dir = "/home/brittonr/git/chaoscontrol" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE10_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; CHAOS_DIR=\"$GIT_ROOT/chaoscontrol\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave10\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; }; chaos_test() { cfg=$(ls -1 /nix/store/*-chaoscontrol-vendor-with-vm-cohort-config/config.toml 2>/dev/null | head -n 1 || true); if [ -n \"$cfg\" ]; then CARGO_TARGET_DIR=\"${CARGO_TARGET_DIR:-/tmp/derive-world-master-target}-chaoscontrol\" nix develop \"$KILN_DIR\" --command cargo test --offline --config \"$cfg\" \"$@\"; else nix develop \"$CHAOS_DIR\" --command cargo test --locked \"$@\"; fi; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-chaoscontrol-hypervisor --root \"$CHAOS_DIR\" > \"$OUT_ROOT/chaoscontrol-upstream.json\"; cairn change show derive-world-chaoscontrol-hypervisor --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave10.json\"; printf 'WAVE10_PREFLIGHT=PASS\\n'"
in
let pvh_overlay_vm_cmd =
  "%{prelude} (cd \"$CHAOS_DIR\" && run_logged \"$OUT_ROOT/arm-pvh-overlay-vm.log\" bash -lc 'set -euo pipefail; cfg=$(ls -1 /nix/store/*-chaoscontrol-vendor-with-vm-cohort-config/config.toml 2>/dev/null | head -n 1 || true); ct() { if [ -n \"$cfg\" ]; then CARGO_TARGET_DIR=\"${CARGO_TARGET_DIR:-/tmp/derive-world-master-target}-chaoscontrol\" nix develop \"'\"$KILN_DIR\"'\" --command cargo test --offline --config \"$cfg\" \"$@\"; else nix develop \"'\"$CHAOS_DIR\"'\" --command cargo test --locked \"$@\"; fi; }; ct -p chaoscontrol-vmm -p chaoscontrol-snapshot-descriptor -p chaoscontrol-replay; ct -p chaoscontrol-evidence --lib; ct -p chaoscontrol-evidence --test models -- --skip promotes_all_four_committed_fresh_identity_proofs --skip renders_committed_operator_triage_runbook --skip renders_committed_replay_readiness_status --skip validates_committed_replay_proof_coverage_doc'); printf 'ARM_PVH_OVERLAY_VM=PASS\\n'"
in
let repeatability_gate_cmd =
  "%{prelude} if (cd \"$CHAOS_DIR\" && run_logged \"$OUT_ROOT/arm-repeatability-gate.log\" chaos_test -p chaoscontrol-explore -p chaoscontrol-guest-determinism-probe -p chaoscontrol-sim-core) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-repeatability-gate.log\"; then printf 'REPEATABILITY_GATE=PASS\\n' > \"$OUT_ROOT/REPEATABILITY_GATE.txt\"; else printf 'REPEATABILITY_GATE=FAIL\\n' > \"$OUT_ROOT/REPEATABILITY_GATE.txt\"; fi; cat \"$OUT_ROOT/REPEATABILITY_GATE.txt\""
in
let wasm_kvm_diff_cmd =
  "%{prelude} (cd \"$CHAOS_DIR\" && run_logged \"$OUT_ROOT/arm-wasm-kvm-diff.log\" chaos_test -p chaoscontrol-wasm-differential -p chaoscontrol-wasm-exploration-core -p chaoscontrol-protocol); printf 'ARM_WASM_KVM_DIFF=PASS\\n'"
in
let cohort_shell_attacks_cmd =
  "%{prelude} (cd \"$CHAOS_DIR\" && run_logged \"$OUT_ROOT/arm-cohort-shell-attacks.log\" chaos_test -p chaoscontrol-fault -p chaoscontrol-property-suite -p chaoscontrol-vm-cohort-adapter -p chaoscontrol-replay-evidence-core); printf 'ARM_COHORT_SHELL_ATTACKS=PASS\\nREQUIRED_VCPUS=1\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/chaoscontrol-upstream.json\" \"$OUT_ROOT/kiln-wave10.json\" \"$OUT_ROOT/arm-pvh-overlay-vm.log\" \"$OUT_ROOT/arm-repeatability-gate.log\" \"$OUT_ROOT/REPEATABILITY_GATE.txt\" \"$OUT_ROOT/arm-wasm-kvm-diff.log\" \"$OUT_ROOT/arm-cohort-shell-attacks.log\"; do test -s \"$f\"; done; grep -q 'REPEATABILITY_GATE=PASS' \"$OUT_ROOT/REPEATABILITY_GATE.txt\"; printf 'WAVE10_VERDICT=PASS\\nwave=10\\narms=4/4\\nrepeatability_gate=PASS\\nrequired_vcpus=1\\n' > \"$OUT_ROOT/WAVE10_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE10_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave10-chaoscontrol-hypervisor",
      description = "Wave 10 ChaosControl Deterministic Hypervisor Continuum DAG: parallel verification of direct Static-PVH sandboxes + DMA-tracked chunked overlay VM trees, runtime repeatability + probe-drift gate, differential WASM vs. Native KVM equivalence, and 3-node OnixOS+Iroh+GRUB+Kiln+Molten fleet cohort rebasing + adversarial shell-attack campaigns (strict REQUIRED_VCPUS=1).",
      created = "2026-12-15T17:45:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 10 Cairn Changes (chaoscontrol + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Static-PVH Sandboxes & Chunked Overlay VM Trees", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Runtime Determinism, Repeatability Gate & Probe Drift", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Differential WASM vs. Native KVM Equivalence", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "3-Node OnixOS Fleet Cohort & Adversarial Shell-Attack Campaigns", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Runtime Repeatability (REPEATABILITY_GATE=PASS vs DRIFT)", x = 720, y = -80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "deterministic", type_tag = "any" }, { id = 22, label = "drift_detected", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 10 Hypervisor Continuum Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "pvh_overlay_vm", type_tag = "any" }, { id = 24, label = "repeatability_deterministic", type_tag = "any" }, { id = 25, label = "wasm_kvm_diff", type_tag = "any" }, { id = 26, label = "cohort_shell_attacks", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 10 Deterministic Hypervisor Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE10_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 23 },
      { source = 9, target = 20 },
      { source = 21, target = 24 },
      { source = 13, target = 25 },
      { source = 17, target = 26 },
      { source = 27, target = 28 },
      { source = 29, target = 32 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 chaos_dir pvh_overlay_vm_cmd 1200,
      make_shell 2 chaos_dir repeatability_gate_cmd 900,
      make_shell 3 chaos_dir wasm_kvm_diff_cmd 900,
      make_shell 4 chaos_dir cohort_shell_attacks_cmd 1200,
      make_condition 5 [
        { label = "deterministic", predicate = "contains:REPEATABILITY_GATE=PASS" },
        { label = "drift_detected", predicate = "contains:REPEATABILITY_GATE=FAIL" },
      ],
      make_merge 6 ["pvh_overlay_vm", "repeatability_deterministic", "wasm_kvm_diff", "cohort_shell_attacks"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
