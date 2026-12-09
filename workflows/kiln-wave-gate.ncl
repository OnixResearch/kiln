# Typed Lattice 3-node callable DAG for mandatory 100x wave gatekeeping:
# Automated Wave Verification & Evidence Bundler (Nushell, zero-Python/zero-POSIX)
# -> Astra 6.2 Gatekeeper via OMP (`omp --model underclass/gpt-6.2-astra --no-session -p ...`)
# -> Fail-Closed Verdict Parser (`WAVE_GATE_VERDICT=PASS` vs non-zero `FAIL`).
#
# r[impl kiln.orch.lattice_aspen_loops]
#
# Validate with:
#   lattice import workflows/kiln-wave-gate.ncl
#   lattice authority inspect kiln-wave-gate
#
# Run with:
#   lattice run --allow-local-effects kiln-wave-gate
#
# Optional environment inputs:
#   WAVE_RUN_DIR       : Explicit output directory for evidence.md, astra-review.md, wave-gate.verdict
#   WAVE_REV           : Jujutsu revset to inspect (default: @)
#   WAVE_CAIRN_CHANGES : Comma-separated Cairn change names to bundle (default: auto-detected from diff/status)
#   WAVE_TEST_PACKAGES : Comma-separated Cargo packages for targeted tests (default: auto-detected or core slice)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let make_shell = S.make_shell in
let bundle_cmd = "nu --stdin \"workflows/scripts/wave-gate-bundle.nu\"" in
let astra_cmd = "nu --stdin \"workflows/scripts/wave-gate-astra.nu\"" in
let verdict_cmd = "nu --stdin \"workflows/scripts/wave-gate-verdict.nu\"" in
(
  {
    meta = {
      name = "kiln-wave-gate",
      description = "Mandatory 3-node Lattice wave gatekeeper DAG: (0) automated Nushell verification & bounded evidence bundler (jj status/diff, zero-Python/zero-POSIX ratchet, Cairn change/spec validation, targeted cargo test --locked + kiln-conformance -> $WAVE_RUN_DIR/evidence.md), (1) adversarial Astra 6.2 review via OMP (underclass/gpt-6.2-astra --no-session -p), and (2) fail-closed WAVE_GATE_VERDICT parser writing $WAVE_RUN_DIR/wave-gate.verdict.",
      created = "2026-12-07T02:55:00+00:00",
      modified = "2026-12-07T02:55:00+00:00",
    },
    nodes = [
      { id = 0, label = "Wave Verification & Evidence Bundler (Nushell)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Astra 6.2 Gatekeeper via OMP (underclass/gpt-6.2-astra)", x = 380, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Fail-Closed Verdict Parser (WAVE_GATE_VERDICT=PASS|FAIL)", x = 760, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
    ],
    configs = [
      make_shell 0 bundle_cmd 600 true,
      make_shell 1 astra_cmd 300 true,
      make_shell 2 verdict_cmd 60 true,
    ],
    triggers = [],
  }
) | Workflow
