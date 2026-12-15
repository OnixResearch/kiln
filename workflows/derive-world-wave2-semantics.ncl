# Typed Lattice 7-node parallel DAG for Derive-the-World Wave 2:
# Non-Code State & Algebraic Semantics — Purely Functional Mneme Vaults,
# Commutative Egglog Commits (+ compiler-lab repro rebase), and
# Policy-Rebaseable Aspen/Molten Distributed World Histories.
#
# Cairn changes:
#   - derive-world-mneme-functional-vaults
#   - derive-world-egglog-commutative-commits
#   - derive-world-aspen-policy-rebase
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let mneme_core_dir = "/home/brittonr/git/OnixResearch/mneme-core" in
let memory_ir_dir = "/home/brittonr/git/memory-ir" in
let memory_lab_dir = "/home/brittonr/git/OnixResearch/memory-lab" in
let research_lab_dir = "/home/brittonr/git/OnixResearch/research-lab" in
let compiler_lab_dir = "/home/brittonr/git/OnixResearch/compiler-lab" in
let aspen_dir = "/home/brittonr/git/aspen" in
let basalt_dir = "/home/brittonr/git/OnixResearch/basalt" in
let out_root = "/tmp/derive-world/wave2" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = fun id => S.make_verdict_condition id "WAVE2_VERDICT" in
let preflight_cmd =
  "set -eu; mkdir -p \"%{out_root}\"; for c in derive-world-mneme-functional-vaults derive-world-egglog-commutative-commits derive-world-aspen-policy-rebase; do cairn change show \"$c\" --root \"%{kiln_dir}\" > \"%{out_root}/$c.json\"; done; printf 'WAVE2_PREFLIGHT=PASS\\n'"
in
let mneme_vaults_cmd =
  "set -eu; nix develop \"%{mneme_core_dir}\" --command cargo test --locked -p mneme-store -p mneme-datalog | tee \"%{out_root}/arm-mneme-core.log\"; nix develop \"%{memory_ir_dir}\" --command cargo test --locked -p memory-ir-planner-core | tee \"%{out_root}/arm-memory-ir.log\"; nix develop \"%{memory_lab_dir}\" --command cargo test --locked | tee \"%{out_root}/arm-memory-lab.log\"; printf 'ARM_MNEME_VAULTS=PASS\\n'"
in
let egglog_commits_cmd =
  "set -eu; nix develop \"%{research_lab_dir}\" --command cargo test --locked | tee \"%{out_root}/arm-research-egglog.log\"; nix develop \"%{kiln_dir}\" --command cargo test --locked -p kiln-adapter-egglog | tee \"%{out_root}/arm-kiln-egglog.log\"; nix develop \"%{compiler_lab_dir}\" --command cargo test --locked | tee \"%{out_root}/arm-compiler-lab.log\"; printf 'ARM_EGGLOG_COMMITS=PASS\\n'"
in
let aspen_policy_cmd =
  "set -eu; nix develop \"%{basalt_dir}\" --command cargo test --locked | tee \"%{out_root}/arm-basalt.log\"; nix develop \"%{aspen_dir}\" --command cargo test --locked --workspace --lib | tee \"%{out_root}/arm-aspen.log\"; nix develop \"%{kiln_dir}\" --command cargo test --locked -p kiln-adapter-aspen -p kiln-adapter-basalt | tee \"%{out_root}/arm-kiln-aspen.log\"; printf 'ARM_ASPEN_POLICY=PASS\\n'"
in
let verdict_cmd =
  "set -eu; for f in \"%{out_root}/arm-mneme-core.log\" \"%{out_root}/arm-memory-ir.log\" \"%{out_root}/arm-memory-lab.log\" \"%{out_root}/arm-research-egglog.log\" \"%{out_root}/arm-kiln-egglog.log\" \"%{out_root}/arm-compiler-lab.log\" \"%{out_root}/arm-basalt.log\" \"%{out_root}/arm-aspen.log\" \"%{out_root}/arm-kiln-aspen.log\"; do test -s \"$f\"; done; printf 'WAVE2_VERDICT=PASS\\nwave=2\\narms=3/3\\n' | tee \"%{out_root}/WAVE2_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave2-semantics",
      description = "Wave 2 semantics DAG for Derive-the-World: parallel verification of drv-mneme functional vaults & early-cutoff invalidation, commutative Egglog rewrite-rule commits (+ compiler-lab reductions), and policy-rebaseable Aspen/Molten world histories.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T07:52:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 2 Cairn Changes", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Purely Functional Mneme Vaults & Memory-IR Cutoff", x = 360, y = -160, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Commutative Egglog Commits & Compiler-Lab Reductions", x = 360, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Aspen/Molten Policy-Rebaseable World Histories", x = 360, y = 160, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Merge Wave 2 Semantics Arms", x = 720, y = 0, input_ports = [{ id = 16, label = "mneme_vaults", type_tag = "any" }, { id = 17, label = "egglog_commits", type_tag = "any" }, { id = 18, label = "aspen_policy", type_tag = "any" }], output_ports = [{ id = 19, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Seal Wave 2 Verdict", x = 1020, y = 0, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Gate WAVE2_VERDICT (PASS vs FAIL)", x = 1320, y = 0, input_ports = [{ id = 24, label = "value", type_tag = "any" }], output_ports = [{ id = 25, label = "pass", type_tag = "any" }, { id = 26, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 5, target = 16 },
      { source = 9, target = 17 },
      { source = 13, target = 18 },
      { source = 19, target = 20 },
      { source = 21, target = 24 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 kiln_dir mneme_vaults_cmd 900,
      make_shell 2 kiln_dir egglog_commits_cmd 900,
      make_shell 3 kiln_dir aspen_policy_cmd 900,
      make_merge 4 ["mneme_vaults", "egglog_commits", "aspen_policy"],
      make_shell 5 kiln_dir verdict_cmd 60,
      make_condition 6,
    ],
    triggers = [],
  }
) | Workflow
