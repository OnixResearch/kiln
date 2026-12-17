# Typed Lattice 9-node DAG for Derive-the-World Wave 13:
# Functional Epistemic Memory, Deterministic Compositor & Op-Braked Agents —
# Mneme-Core columnar u32-interned Datalog standing views + physical retention purge +
# Molten UCAN/SAM dataspace extension (`OnixResearch/mneme-core`), Mneme Vein Platonic
# sparks + counterfactual blast-radius + epistemic timelapse (`OnixResearch/mneme`),
# Tile deterministic resize/DEC 2026 + tile-sim/tile-hermit (`brittonr/tile`), and
# Animus attempt-bound child lineage + dynamic Datalog op-brakes + guarded skill-cache
# silent-shift probation (`OnixResearch/animus`).
#
# Cairn changes:
#   - OnixResearch/mneme/.cairn/changes/derive-world-epistemic-agent-shell
#   - OnixResearch/kiln/.cairn/changes/derive-world-epistemic-agent-shell
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave13-epistemic-agents.ncl
#   nickel export workflows/derive-world-wave13-epistemic-agents.ncl >/dev/null
#   lattice import workflows/derive-world-wave13-epistemic-agents.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let mneme_dir = "/home/brittonr/git/OnixResearch/mneme" in
let mneme_core_dir = "/home/brittonr/git/OnixResearch/mneme-core" in
let animus_dir = "/home/brittonr/git/animus" in
let tile_dir = "/home/brittonr/git/tile" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE13_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; LATTICE_DIR=\"$GIT_ROOT/OnixResearch/lattice\"; MNEME_DIR=\"$GIT_ROOT/OnixResearch/mneme\"; MNEME_CORE_DIR=\"$GIT_ROOT/OnixResearch/mneme-core\"; ANIMUS_DIR=\"$GIT_ROOT/animus\"; TILE_DIR=\"$GIT_ROOT/tile\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave13\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-epistemic-agent-shell --root \"$MNEME_DIR\" > \"$OUT_ROOT/mneme-upstream.json\"; cairn change show derive-world-epistemic-agent-shell --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave13.json\"; printf 'WAVE13_PREFLIGHT=PASS\\n'"
in
let mneme_core_datalog_cmd =
  "%{prelude} (cd \"$MNEME_CORE_DIR\" && run_logged \"$OUT_ROOT/arm-mneme-core-datalog.log\" nix develop \"$MNEME_CORE_DIR\" --command cargo test --locked -p mneme-datalog -p mneme-retention -p mneme-recall -p mneme-api); printf 'ARM_MNEME_CORE_DATALOG=PASS\\n'"
in
let animus_op_brakes_cmd =
  "%{prelude} if (cd \"$ANIMUS_DIR\" && for fd in /proc/self/fd/*; do n=${fd##*/}; case \"$n\" in [012]|*[!0-9]*) ;; *) eval \"exec ${n}>&-\" 2>/dev/null || true ;; esac; done && run_logged \"$OUT_ROOT/arm-animus-op-brakes.log\" nix develop \"$ANIMUS_DIR\" --command cargo test --locked -p animus-core -p animus-runtime -p animus-std-agent-guardrail) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-animus-op-brakes.log\"; then printf 'OP_BRAKE_GUARD=ENFORCED\\n' > \"$OUT_ROOT/OP_BRAKE_GUARD.txt\"; else printf 'OP_BRAKE_GUARD=BYPASSED\\n' > \"$OUT_ROOT/OP_BRAKE_GUARD.txt\"; fi; cat \"$OUT_ROOT/OP_BRAKE_GUARD.txt\""
in
let mneme_epistemic_diff_cmd =
  "%{prelude} (cd \"$MNEME_DIR\" && run_logged \"$OUT_ROOT/arm-mneme-epistemic.log\" nix develop \"$MNEME_DIR\" --command cargo test --locked -p mneme-cli --lib --bin mneme); printf 'ARM_MNEME_EPISTEMIC=PASS\\n'"
in
let tile_deterministic_cmd =
  "%{prelude} (cd \"$TILE_DIR\" && run_logged \"$OUT_ROOT/arm-tile-sim.log\" env CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=\"-C link-arg=-Wl,--allow-multiple-definition\" nix develop \"$LATTICE_DIR\" --command cargo test --locked -p tile-sim -p tile-hermit -p tile-preserves); printf 'ARM_TILE_SIM=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/mneme-upstream.json\" \"$OUT_ROOT/kiln-wave13.json\" \"$OUT_ROOT/arm-mneme-core-datalog.log\" \"$OUT_ROOT/arm-animus-op-brakes.log\" \"$OUT_ROOT/OP_BRAKE_GUARD.txt\" \"$OUT_ROOT/arm-mneme-epistemic.log\" \"$OUT_ROOT/arm-tile-sim.log\"; do test -s \"$f\"; done; grep -q 'OP_BRAKE_GUARD=ENFORCED' \"$OUT_ROOT/OP_BRAKE_GUARD.txt\"; printf 'WAVE13_VERDICT=PASS\\nwave=13\\narms=4/4\\nop_brake_guard=ENFORCED\\n' > \"$OUT_ROOT/WAVE13_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE13_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave13-epistemic-agents",
      description = "Wave 13 Epistemic Memory, Compositor & Op-Braked Agents DAG: parallel verification of Mneme-Core columnar standing Datalog views + retention purge + Molten extension, Animus dynamic Datalog op-brakes + skill-cache probation, Mneme Vein Platonic sparks + counterfactual blast-radius, and Tile deterministic workspace replay.",
      created = "2026-12-15T18:08:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 13 Cairn Changes (mneme + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Mneme-Core Standing Datalog Views & Molten Extension", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Animus Dynamic Datalog Op-Brakes & Skill-Cache Probation", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Mneme Counterfactual Blast-Radius & Vein Platonic Sparks", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Tile Deterministic Workspace & DEC 2026 Replay", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Animus Op-Brakes (OP_BRAKE_GUARD=ENFORCED vs BYPASSED)", x = 720, y = -80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "enforced", type_tag = "any" }, { id = 22, label = "bypassed", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 13 Epistemic & Agent Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "mneme_core_datalog", type_tag = "any" }, { id = 24, label = "animus_enforced", type_tag = "any" }, { id = 25, label = "mneme_epistemic", type_tag = "any" }, { id = 26, label = "tile_sim", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 13 Epistemic-Agent Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE13_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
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
      make_shell 1 mneme_core_dir mneme_core_datalog_cmd 900,
      make_shell 2 animus_dir animus_op_brakes_cmd 900,
      make_shell 3 mneme_dir mneme_epistemic_diff_cmd 900,
      make_shell 4 tile_dir tile_deterministic_cmd 900,
      make_condition 5 [
        { label = "enforced", predicate = "contains:OP_BRAKE_GUARD=ENFORCED" },
        { label = "bypassed", predicate = "contains:OP_BRAKE_GUARD=BYPASSED" },
      ],
      make_merge 6 ["mneme_core_datalog", "animus_enforced", "mneme_epistemic", "tile_sim"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
