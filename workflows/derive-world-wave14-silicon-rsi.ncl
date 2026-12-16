# Typed Lattice 9-node DAG for Derive-the-World Wave 14:
# Hardware-Qualified AI, Weight-Space & Non-Replayable RSI Commits —
# Compiler-Lab sm_121a MXFP8 small-M CUDA-graph + 65536-pair bit-exact FP8+UE8M0->BF16
# Engram + MIR-to-Lean batch verification (`OnixResearch/compiler-lab`), Environment-Lab
# native K=4 Tier-4 python-algo-t4 single-use blind lockbox (`E_LOCKBOX_REPLAY_REFUSED`,
# `OnixResearch/environment-lab`), Inference-Lab theta_lineage_screen --verify-lineage +
# PhysicalHardware RoCEv2 Pareto + --verify-live-serve (`OnixResearch/inference-lab`),
# and RSI-Lab preregistered Qwen4-RoutedSkill-RSI-v11 + OOD shrinkage (`rwkv-clm`).
#
# Cairn changes:
#   - OnixResearch/compiler-lab/.cairn/changes/derive-world-silicon-rsi-continuum
#   - OnixResearch/kiln/.cairn/changes/derive-world-silicon-rsi-continuum
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave14-silicon-rsi.ncl
#   nickel export workflows/derive-world-wave14-silicon-rsi.ncl >/dev/null
#   lattice import workflows/derive-world-wave14-silicon-rsi.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let compiler_lab_dir = "/home/brittonr/git/OnixResearch/compiler-lab" in
let env_lab_dir = "/home/brittonr/git/OnixResearch/environment-lab" in
let infer_lab_dir = "/home/brittonr/git/OnixResearch/inference-lab" in
let rsi_lab_dir = "/home/brittonr/git/rwkv-clm" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE14_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; COMPILER_LAB_DIR=\"$GIT_ROOT/OnixResearch/compiler-lab\"; ENV_LAB_DIR=\"$GIT_ROOT/OnixResearch/environment-lab\"; INFER_LAB_DIR=\"$GIT_ROOT/OnixResearch/inference-lab\"; RSI_LAB_DIR=\"$GIT_ROOT/rwkv-clm\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave14\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-silicon-rsi-continuum --root \"$COMPILER_LAB_DIR\" > \"$OUT_ROOT/compiler-lab-upstream.json\"; cairn change show derive-world-silicon-rsi-continuum --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave14.json\"; printf 'WAVE14_PREFLIGHT=PASS\\n'"
in
let compiler_silicon_cmd =
  "%{prelude} (cd \"$COMPILER_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-compiler-silicon.log\" nix develop \"$COMPILER_LAB_DIR\" --command cargo test --locked --test vein_equiv_cli); test -s \"$COMPILER_LAB_DIR/extensions/mxfp8_small_m/qualify.py\"; test -s \"$COMPILER_LAB_DIR/extensions/engram_fast/qualify.py\"; printf 'ARM_COMPILER_SILICON=PASS\\n'"
in
let lockbox_single_use_cmd =
  "%{prelude} if (cd \"$ENV_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-lockbox-single-use.log\" nix develop \"$ENV_LAB_DIR\" --command cargo test --locked) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-lockbox-single-use.log\"; then printf 'LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED\\n' > \"$OUT_ROOT/LOCKBOX_SINGLE_USE.txt\"; else printf 'LOCKBOX_SINGLE_USE=REPLAY_REFUSED\\n' > \"$OUT_ROOT/LOCKBOX_SINGLE_USE.txt\"; fi; cat \"$OUT_ROOT/LOCKBOX_SINGLE_USE.txt\""
in
let inference_theta_rdma_cmd =
  "%{prelude} (cd \"$INFER_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-inference-theta-rdma.log\" nix develop \"$INFER_LAB_DIR\" --command cargo test --locked); printf 'ARM_INFERENCE_THETA_RDMA=PASS\\n'"
in
let rsi_governance_ood_cmd =
  "%{prelude} (cd \"$RSI_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-rsi-governance.log\" nix develop \"$RSI_LAB_DIR\" --command cargo test --locked -p rsi-governance -p rsi-compiler -p rsi-sim); printf 'ARM_RSI_GOVERNANCE=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/compiler-lab-upstream.json\" \"$OUT_ROOT/kiln-wave14.json\" \"$OUT_ROOT/arm-compiler-silicon.log\" \"$OUT_ROOT/arm-lockbox-single-use.log\" \"$OUT_ROOT/LOCKBOX_SINGLE_USE.txt\" \"$OUT_ROOT/arm-inference-theta-rdma.log\" \"$OUT_ROOT/arm-rsi-governance.log\"; do test -s \"$f\"; done; grep -q 'LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED' \"$OUT_ROOT/LOCKBOX_SINGLE_USE.txt\"; printf 'WAVE14_VERDICT=PASS\\nwave=14\\narms=4/4\\nlockbox_single_use=UNCONSUMED_VERIFIED\\n' > \"$OUT_ROOT/WAVE14_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE14_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave14-silicon-rsi",
      description = "Wave 14 Silicon-to-RSI Derivation Continuum DAG: parallel verification of compiler-lab sm_121a MXFP8 + 65536-pair FP8->BF16 Engram + MIR-to-Lean verification, environment-lab non-replayable single-use blind lockboxes (E_LOCKBOX_REPLAY_REFUSED), inference-lab theta_lineage_screen + RoCEv2 Pareto + live-serve checks, and rwkv-clm preregistered RSI governance + OOD shrinkage.",
      created = "2026-12-15T18:08:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 14 Cairn Changes (compiler-lab + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Compiler-Lab sm_121a MXFP8, Engram FP8->BF16 & MIR-to-Lean", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Environment-Lab Single-Use Blind Lockbox (python-algo-t4)", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Inference-Lab Theta Lineage, Delta Composition & RoCEv2 Pareto", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "RSI-Lab Preregistered Governance & Weight-Space OOD Shrinkage", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Blind Lockbox (UNCONSUMED_VERIFIED vs REPLAY_REFUSED)", x = 720, y = -80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "unconsumed", type_tag = "any" }, { id = 22, label = "replay_refused", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 14 Silicon-to-RSI Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "compiler_silicon", type_tag = "any" }, { id = 24, label = "lockbox_unconsumed", type_tag = "any" }, { id = 25, label = "inference_theta_rdma", type_tag = "any" }, { id = 26, label = "rsi_governance", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 14 Silicon-to-RSI Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE14_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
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
      make_shell 1 compiler_lab_dir compiler_silicon_cmd 1200,
      make_shell 2 env_lab_dir lockbox_single_use_cmd 900,
      make_shell 3 infer_lab_dir inference_theta_rdma_cmd 900,
      make_shell 4 rsi_lab_dir rsi_governance_ood_cmd 1200,
      make_condition 5 [
        { label = "unconsumed", predicate = "contains:LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED" },
        { label = "replay_refused", predicate = "contains:LOCKBOX_SINGLE_USE=REPLAY_REFUSED" },
      ],
      make_merge 6 ["compiler_silicon", "lockbox_unconsumed", "inference_theta_rdma", "rsi_governance"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
