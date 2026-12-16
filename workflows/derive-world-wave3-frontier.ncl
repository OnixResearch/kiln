# Typed Lattice 7-node parallel DAG for Derive-the-World Wave 3:
# Proof-Carrying History (noble + vermilion), Swarm Frontier CAS Dedup &
# Rebaseable ChaosControl VMM Schedules (choregraph + campaign + lattice + chaoscontrol),
# and Curation / qualify-drvcs / FOD --re-infer (data-lab + environment-lab + inference-lab).
#
# Cairn changes:
#   - derive-world-noble-proof-commits
#   - derive-world-campaign-frontier-fod
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let noble_dir = "/home/brittonr/git/noble" in
let choregraph_dir = "/home/brittonr/git/OnixResearch/choregraph" in
let data_lab_dir = "/home/brittonr/git/OnixResearch/data-lab" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = fun id => S.make_verdict_condition id "WAVE3_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; NOBLE_DIR=\"$GIT_ROOT/noble\"; CHOREGRAPH_DIR=\"$GIT_ROOT/OnixResearch/choregraph\"; CAMPAIGN_DIR=\"$GIT_ROOT/OnixResearch/campaign\"; CHAOS_DIR=\"$GIT_ROOT/chaoscontrol\"; DATA_LAB_DIR=\"$GIT_ROOT/OnixResearch/data-lab\"; ENV_LAB_DIR=\"$GIT_ROOT/OnixResearch/environment-lab\"; INF_LAB_DIR=\"$GIT_ROOT/OnixResearch/inference-lab\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave3\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; for c in derive-world-noble-proof-commits derive-world-campaign-frontier-fod; do cairn change show \"$c\" --root \"$KILN_DIR\" > \"$OUT_ROOT/$c.json\"; done; printf 'WAVE3_PREFLIGHT=PASS\\n'"
in
let noble_proofs_cmd =
  "%{prelude} (cd \"$NOBLE_DIR\" && run_logged \"$OUT_ROOT/arm-noble-proofs.log\" nix develop \"$NOBLE_DIR\" --command cargo test --locked -p noble-store-core -p noble-verify-core -p noble-pcc-elf-core); printf 'ARM_NOBLE_PROOFS=PASS\\n'"
in
let campaign_chaos_cmd =
  "%{prelude} chaos_test() { cfg=$(ls -1 /nix/store/*-chaoscontrol-vendor-with-vm-cohort-config/config.toml 2>/dev/null | head -n 1 || true); if [ -n \"$cfg\" ]; then CARGO_TARGET_DIR=\"${CARGO_TARGET_DIR:-/tmp/derive-world-master-target}-chaoscontrol\" nix develop \"$KILN_DIR\" --command cargo test --offline --config \"$cfg\" \"$@\"; else nix develop \"$CHAOS_DIR\" --command cargo test --locked \"$@\"; fi; }; (cd \"$CHOREGRAPH_DIR\" && run_logged \"$OUT_ROOT/arm-choregraph.log\" nix develop \"$CHOREGRAPH_DIR\" --command cargo test --locked -p choregraph-core -p choregraph-history); (cd \"$CAMPAIGN_DIR\" && run_logged \"$OUT_ROOT/arm-campaign.log\" nix develop \"$CAMPAIGN_DIR\" --command cargo test --locked -p campaign-core -p campaign-choregraph); (cd \"$CHAOS_DIR\" && run_logged \"$OUT_ROOT/arm-chaoscontrol.log\" chaos_test -p chaoscontrol-replay-evidence-core -p chaoscontrol-replay --lib); printf 'ARM_CAMPAIGN_CHAOS=PASS\\n'"
in
let labs_fod_cmd =
  "%{prelude} (cd \"$DATA_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-data-lab.log\" nix develop \"$DATA_LAB_DIR\" --command cargo test --locked); (cd \"$ENV_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-env-lab.log\" nix develop \"$ENV_LAB_DIR\" --command cargo test --locked); (cd \"$INF_LAB_DIR\" && run_logged \"$OUT_ROOT/arm-inf-lab.log\" nix develop \"$INF_LAB_DIR\" --command cargo test --locked); printf 'ARM_LABS_FOD=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/arm-noble-proofs.log\" \"$OUT_ROOT/arm-choregraph.log\" \"$OUT_ROOT/arm-campaign.log\" \"$OUT_ROOT/arm-chaoscontrol.log\" \"$OUT_ROOT/arm-data-lab.log\" \"$OUT_ROOT/arm-env-lab.log\" \"$OUT_ROOT/arm-inf-lab.log\"; do test -s \"$f\"; done; printf 'WAVE3_VERDICT=PASS\\nwave=3\\narms=3/3\\n' > \"$OUT_ROOT/WAVE3_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE3_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave3-frontier",
      description = "Wave 3 capstone DAG for Derive-the-World: parallel verification of Noble/Vermilion proof-carrying commits, Choregraph/Campaign CAS frontier dedup + ChaosControl schedule rebase, and Data/Environment/Inference Lab curation, qualify-drvcs, and FOD --re-infer contracts.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 3 Cairn Changes", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Noble + Vermilion Proof-Carrying Commits", x = 360, y = -160, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Campaign Frontier CAS Dedup & ChaosControl Rebase", x = 360, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Data/Env/Inference Labs (Curation, qualify-drvcs, FOD)", x = 360, y = 160, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Merge Wave 3 Capstone Arms", x = 720, y = 0, input_ports = [{ id = 16, label = "noble_proofs", type_tag = "any" }, { id = 17, label = "campaign_chaos", type_tag = "any" }, { id = 18, label = "labs_fod", type_tag = "any" }], output_ports = [{ id = 19, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Seal Wave 3 Verdict", x = 1020, y = 0, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Gate WAVE3_VERDICT (PASS vs FAIL)", x = 1320, y = 0, input_ports = [{ id = 24, label = "value", type_tag = "any" }], output_ports = [{ id = 25, label = "pass", type_tag = "any" }, { id = 26, label = "fail", type_tag = "any" }] },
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
      make_shell 1 noble_dir noble_proofs_cmd 1200,
      make_shell 2 choregraph_dir campaign_chaos_cmd 1200,
      make_shell 3 data_lab_dir labs_fod_cmd 900,
      make_merge 4 ["noble_proofs", "campaign_chaos", "labs_fod"],
      make_shell 5 kiln_dir verdict_cmd 60,
      make_condition 6,
    ],
    triggers = [],
  }
) | Workflow
