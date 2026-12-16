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
let research_lab_dir = "/home/brittonr/git/OnixResearch/research-lab" in
let basalt_dir = "/home/brittonr/git/OnixResearch/basalt" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = fun id => S.make_verdict_condition id "WAVE2_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; MNEME_CORE_DIR=\"$GIT_ROOT/OnixResearch/mneme-core\"; MEMORY_IR_DIR=\"$GIT_ROOT/memory-ir\"; MEMORY_LAB_DIR=\"$GIT_ROOT/OnixResearch/memory-lab\"; RESEARCH_LAB_DIR=\"$GIT_ROOT/OnixResearch/research-lab\"; COMPILER_LAB_DIR=\"$GIT_ROOT/OnixResearch/compiler-lab\"; ASPEN_DIR=\"$GIT_ROOT/aspen\"; BASALT_DIR=\"$GIT_ROOT/OnixResearch/basalt\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave2\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; for c in derive-world-mneme-functional-vaults derive-world-egglog-commutative-commits derive-world-aspen-policy-rebase; do cairn change show \"$c\" --root \"$KILN_DIR\" > \"$OUT_ROOT/$c.json\"; done; printf 'WAVE2_PREFLIGHT=PASS\\n'"
in
let mneme_vaults_cmd =
  "%{prelude} (cd \"$MNEME_CORE_DIR\" && run_logged \"$OUT_ROOT/arm-mneme-core.log\" nix develop \"$MNEME_CORE_DIR\" --command cargo test --locked -p mneme-store -p mneme-sync -p mneme-datalog); (cd \"$MEMORY_IR_DIR/rust/memory-ir-planner-core\" && run_logged \"$OUT_ROOT/arm-memory-ir.log\" nix develop \"$MNEME_CORE_DIR\" --command cargo test --locked); (cd \"$MEMORY_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-memory-lab.log\" nix develop \"$MEMORY_LAB_DIR\" --command cargo test --locked); printf 'ARM_MNEME_VAULTS=PASS\\n'"
in
let egglog_commits_cmd =
  "%{prelude} (cd \"$RESEARCH_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-research-egglog.log\" nix develop \"$MEMORY_LAB_DIR\" --command cargo test --locked); (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-egglog.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-egglog); (cd \"$COMPILER_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-compiler-lab.log\" nix develop \"$COMPILER_LAB_DIR\" --command cargo test --locked --lib -- --skip validation::); printf 'ARM_EGGLOG_COMMITS=PASS\\n'"
in
let aspen_policy_cmd =
  "%{prelude} (cd \"$BASALT_DIR\" && run_logged \"$OUT_ROOT/arm-basalt.log\" nix develop \"$BASALT_DIR\" --command cargo test --locked); (cd \"$ASPEN_DIR\" && run_logged \"$OUT_ROOT/arm-aspen.log\" nix develop \"$ASPEN_DIR\" --command cargo test --locked -p molten-playback -p molten-world-replay); (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-aspen.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-aspen -p kiln-adapter-basalt); printf 'ARM_ASPEN_POLICY=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/arm-mneme-core.log\" \"$OUT_ROOT/arm-memory-ir.log\" \"$OUT_ROOT/arm-memory-lab.log\" \"$OUT_ROOT/arm-research-egglog.log\" \"$OUT_ROOT/arm-kiln-egglog.log\" \"$OUT_ROOT/arm-compiler-lab.log\" \"$OUT_ROOT/arm-basalt.log\" \"$OUT_ROOT/arm-aspen.log\" \"$OUT_ROOT/arm-kiln-aspen.log\"; do test -s \"$f\"; done; printf 'WAVE2_VERDICT=PASS\\nwave=2\\narms=3/3\\n' > \"$OUT_ROOT/WAVE2_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE2_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave2-semantics",
      description = "Wave 2 semantics DAG for Derive-the-World: parallel verification of drv-mneme functional vaults & early-cutoff invalidation, commutative Egglog rewrite-rule commits (+ compiler-lab reductions), and policy-rebaseable Aspen/Molten world histories.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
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
      make_shell 1 mneme_core_dir mneme_vaults_cmd 900,
      make_shell 2 research_lab_dir egglog_commits_cmd 900,
      make_shell 3 basalt_dir aspen_policy_cmd 900,
      make_merge 4 ["mneme_vaults", "egglog_commits", "aspen_policy"],
      make_shell 5 kiln_dir verdict_cmd 60,
      make_condition 6,
    ],
    triggers = [],
  }
) | Workflow
