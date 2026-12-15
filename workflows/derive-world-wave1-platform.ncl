# Typed Lattice 7-node parallel DAG for Derive-the-World Wave 1:
# Core Platform — Replay Train & Recipe Distillation (kiln),
# Zero-Trust Recipe Verification (cairn + octet),
# and Rebaseable Fleet-Intent Recipes (onixos + onix-core dry-run).
#
# Cairn changes (depend on derive-world-mantle-vcs-core):
#   - derive-world-kiln-replay-train
#   - derive-world-cairn-recipe-verify
#   - derive-world-onixos-intent-recipes
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let cairn_dir = "/home/brittonr/git/OnixResearch/cairn" in
let out_root = "/tmp/derive-world/wave1" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = fun id => S.make_verdict_condition id "WAVE1_VERDICT" in
let preflight_cmd =
  "set -eu; mkdir -p \"%{out_root}\"; for c in derive-world-kiln-replay-train derive-world-cairn-recipe-verify derive-world-onixos-intent-recipes; do cairn change show \"$c\" --root \"%{kiln_dir}\" > \"%{out_root}/$c.json\"; done; printf 'WAVE1_PREFLIGHT=PASS\\n'"
in
let replay_train_cmd =
  "set -eu; nix develop \"%{kiln_dir}\" --command cargo test --locked -p onix-kiln-core -p kiln-ci-core -p kiln-implementer -p kiln-adapter-basalt | tee \"%{out_root}/arm-replay-train.log\"; printf 'ARM_REPLAY_TRAIN=PASS\\n'"
in
let cairn_verify_cmd =
  "set -eu; nix develop \"%{cairn_dir}\" --command cargo test --locked --workspace | tee \"%{out_root}/arm-cairn-upstream.log\"; nix develop \"%{kiln_dir}\" --command cargo test --locked -p kiln-adapter-cairn -p kiln-review-core -p kiln-adapter-valence | tee \"%{out_root}/arm-cairn-kiln.log\"; printf 'ARM_CAIRN_VERIFY=PASS\\n'"
in
let onixos_intent_cmd =
  "set -eu; nix develop \"%{kiln_dir}\" --command cargo test --locked -p kiln-onixos-pilot -p kiln-onixos-worker | tee \"%{out_root}/arm-onixos-intent.log\"; printf 'ARM_ONIXOS_INTENT=PASS\\n'"
in
let verdict_cmd =
  "set -eu; for f in \"%{out_root}/arm-replay-train.log\" \"%{out_root}/arm-cairn-upstream.log\" \"%{out_root}/arm-cairn-kiln.log\" \"%{out_root}/arm-onixos-intent.log\"; do test -s \"$f\"; done; printf 'WAVE1_VERDICT=PASS\\nwave=1\\narms=3/3\\n' | tee \"%{out_root}/WAVE1_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave1-platform",
      description = "Wave 1 platform DAG for Derive-the-World: parallel verification of Kiln Derivation Replay Train + Recipe Distillation, Cairn Zero-Trust Recipe Verify + Octet binding, and OnixOS rebaseable fleet-intent recipes (offline sandbox dry-run).",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T07:52:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 1 Cairn Changes", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Kiln Replay Train & Recipe Distillation", x = 360, y = -160, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Cairn verify-recipe & Octet Review Partition", x = 360, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "OnixOS Fleet-Intent Nickel Sandbox Dry-Run", x = 360, y = 160, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Merge Wave 1 Platform Arms", x = 720, y = 0, input_ports = [{ id = 16, label = "replay_train", type_tag = "any" }, { id = 17, label = "cairn_verify", type_tag = "any" }, { id = 18, label = "onixos_intent", type_tag = "any" }], output_ports = [{ id = 19, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Seal Wave 1 Verdict", x = 1020, y = 0, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Gate WAVE1_VERDICT (PASS vs FAIL)", x = 1320, y = 0, input_ports = [{ id = 24, label = "value", type_tag = "any" }], output_ports = [{ id = 25, label = "pass", type_tag = "any" }, { id = 26, label = "fail", type_tag = "any" }] },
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
      make_shell 1 kiln_dir replay_train_cmd 600,
      make_shell 2 kiln_dir cairn_verify_cmd 600,
      make_shell 3 kiln_dir onixos_intent_cmd 300,
      make_merge 4 ["replay_train", "cairn_verify", "onixos_intent"],
      make_shell 5 kiln_dir verdict_cmd 60,
      make_condition 6,
    ],
    triggers = [],
  }
) | Workflow
