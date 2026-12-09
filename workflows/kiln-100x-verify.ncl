# Typed Lattice 7-node parallel verification DAG for Kiln 100x assurance:
#   Node 0: Preflight & Zero-Python/Zero-POSIX Ratchet (Nushell)
#   Parallel Arms (fan-out from Node 0):
#     Node 1 (Arm 0): Octet / Clippy / Conformance & Aspen/Molten Smoke
#     Node 2 (Arm 1): Real SQLite Differential Parity (cargo test --locked -p kiln-sim)
#     Node 3 (Arm 2): Real-Shell ChaosControl (verification/chaoscontrol)
#     Node 4 (Arm 3): Storage Migration & Control-Plane Benchmarks (nu benchmarks/control-plane/run.nu)
#   Node 5: Merge (collect all 4 parallel verification arms)
#   Node 6: Fail-Closed Verdict Parser (VERIFY_100X_VERDICT=PASS|FAIL)
#
# r[impl kiln.assurance.control_plane_benchmarks]
# r[impl kiln.assurance.control_plane_benchmarks.scenario]
#
# Validate with:
#   nickel typecheck workflows/kiln-100x-verify.ncl
#   lattice import workflows/kiln-100x-verify.ncl
#   lattice authority inspect kiln-100x-verify
#
# Run with:
#   lattice run --allow-local-effects kiln-100x-verify
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let make_shell = S.make_shell in
let make_merge = S.make_merge in
let preflight_cmd = "nu --stdin \"workflows/scripts/verify-100x-preflight.nu\"" in
let conformance_cmd = "nu --stdin \"workflows/scripts/verify-100x-conformance.nu\"" in
let diff_parity_cmd = "nu --stdin \"workflows/scripts/verify-100x-diff-parity.nu\"" in
let chaoscontrol_cmd = "nu --stdin \"workflows/scripts/verify-100x-chaoscontrol.nu\"" in
let benchmarks_cmd = "nu --stdin \"workflows/scripts/verify-100x-benchmarks.nu\"" in
let verdict_cmd = "nu --stdin \"workflows/scripts/verify-100x-verdict.nu\"" in
(
  {
    meta = {
      name = "kiln-100x-verify",
      description = "Typed Lattice 7-node parallel verification DAG for Kiln 100x assurance (zero Python/POSIX): Preflight -> 4 parallel arms (Octet/Clippy/Conformance + Aspen smoke, Real SQLite Differential Parity, Real-Shell ChaosControl, Storage Migration & Control-Plane Benchmarks) -> Collect Merge -> Fail-Closed VERIFY_100X_VERDICT=PASS|FAIL.",
      created = "2026-12-07T19:40:00+00:00",
      modified = "2026-12-07T19:40:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight & Candidate Binding (Nushell)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Arm 0: Octet / Clippy / Conformance & Aspen Smoke", x = 380, y = -270, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Arm 1: Real SQLite Differential Parity (kiln-sim)", x = 380, y = -90, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Arm 2: Real-Shell ChaosControl (verification/chaoscontrol)", x = 380, y = 90, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Arm 3: Storage Migration & Control-Plane Benchmarks", x = 380, y = 270, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Collect Parallel Verification Arms", x = 780, y = 0, input_ports = [{ id = 20, label = "arm_conformance", type_tag = "any" }, { id = 21, label = "arm_diff_parity", type_tag = "any" }, { id = 22, label = "arm_chaoscontrol", type_tag = "any" }, { id = 23, label = "arm_benchmarks", type_tag = "any" }], output_ports = [{ id = 24, label = "merged", type_tag = "any" }] },
      { id = 6, label = "Fail-Closed Verdict Gate (VERIFY_100X_VERDICT=PASS|FAIL)", x = 1160, y = 0, input_ports = [{ id = 25, label = "stdin", type_tag = "string" }], output_ports = [{ id = 26, label = "stdout", type_tag = "string" }, { id = 27, label = "stderr", type_tag = "string" }, { id = 28, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 20 },
      { source = 9, target = 21 },
      { source = 13, target = 22 },
      { source = 17, target = 23 },
      { source = 24, target = 25 },
    ],
    configs = [
      make_shell 0 preflight_cmd 120 true,
      make_shell 1 conformance_cmd 600 true,
      make_shell 2 diff_parity_cmd 600 true,
      make_shell 3 chaoscontrol_cmd 600 true,
      make_shell 4 benchmarks_cmd 600 true,
      make_merge 5 ["arm_conformance", "arm_diff_parity", "arm_chaoscontrol", "arm_benchmarks"],
      make_shell 6 verdict_cmd 60 true,
    ],
    triggers = [],
  }
) | Workflow
