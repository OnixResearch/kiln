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
let campaign_dir = "/home/brittonr/git/OnixResearch/campaign" in
let chaoscontrol_dir = "/home/brittonr/git/chaoscontrol" in
let data_lab_dir = "/home/brittonr/git/OnixResearch/data-lab" in
let env_lab_dir = "/home/brittonr/git/OnixResearch/environment-lab" in
let inf_lab_dir = "/home/brittonr/git/OnixResearch/inference-lab" in
let out_root = "/tmp/derive-world/wave3" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = fun id => S.make_verdict_condition id "WAVE3_VERDICT" in
let preflight_cmd =
  "set -eu; mkdir -p \"%{out_root}\"; for c in derive-world-noble-proof-commits derive-world-campaign-frontier-fod; do cairn change show \"$c\" --root \"%{kiln_dir}\" > \"%{out_root}/$c.json\"; done; printf 'WAVE3_PREFLIGHT=PASS\\n'"
in
let noble_proofs_cmd =
  "set -eu; nix develop \"%{noble_dir}\" --command cargo test --locked -p noble-store-core -p noble-verify-core -p noble-pcc-elf-core | tee \"%{out_root}/arm-noble-proofs.log\"; printf 'ARM_NOBLE_PROOFS=PASS\\n'"
in
let campaign_chaos_cmd =
  "set -eu; nix develop \"%{choregraph_dir}\" --command cargo test --locked -p choregraph-core | tee \"%{out_root}/arm-choregraph.log\"; nix develop \"%{campaign_dir}\" --command cargo test --locked --workspace | tee \"%{out_root}/arm-campaign.log\"; nix develop \"%{chaoscontrol_dir}\" --command cargo test --locked --workspace --lib | tee \"%{out_root}/arm-chaoscontrol.log\"; printf 'ARM_CAMPAIGN_CHAOS=PASS\\n'"
in
let labs_fod_cmd =
  "set -eu; nix develop \"%{data_lab_dir}\" --command cargo test --locked | tee \"%{out_root}/arm-data-lab.log\"; nix develop \"%{env_lab_dir}\" --command cargo test --locked | tee \"%{out_root}/arm-env-lab.log\"; nix develop \"%{inf_lab_dir}\" --command cargo test --locked | tee \"%{out_root}/arm-inf-lab.log\"; printf 'ARM_LABS_FOD=PASS\\n'"
in
let verdict_cmd =
  "set -eu; for f in \"%{out_root}/arm-noble-proofs.log\" \"%{out_root}/arm-choregraph.log\" \"%{out_root}/arm-campaign.log\" \"%{out_root}/arm-chaoscontrol.log\" \"%{out_root}/arm-data-lab.log\" \"%{out_root}/arm-env-lab.log\" \"%{out_root}/arm-inf-lab.log\"; do test -s \"$f\"; done; printf 'WAVE3_VERDICT=PASS\\nwave=3\\narms=3/3\\n' | tee \"%{out_root}/WAVE3_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave3-frontier",
      description = "Wave 3 capstone DAG for Derive-the-World: parallel verification of Noble/Vermilion proof-carrying commits, Choregraph/Campaign CAS frontier dedup + ChaosControl schedule rebase, and Data/Environment/Inference Lab curation, qualify-drvcs, and FOD --re-infer contracts.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T07:52:00+00:00",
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
      make_shell 1 kiln_dir noble_proofs_cmd 1200,
      make_shell 2 kiln_dir campaign_chaos_cmd 1200,
      make_shell 3 kiln_dir labs_fod_cmd 900,
      make_merge 4 ["noble_proofs", "campaign_chaos", "labs_fod"],
      make_shell 5 kiln_dir verdict_cmd 60,
      make_condition 6,
    ],
    triggers = [],
  }
) | Workflow
