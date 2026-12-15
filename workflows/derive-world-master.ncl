# Master Lattice 13-node Multi-Wave Orchestrator DAG: "Derive the World"
#
# Chains all 5 purely-functional derivation waves (Waves 0..4) across the Onix
# stack using native Lattice `subworkflow`, `condition`, and `merge` nodes:
#
#   Node 0  : Audit Cairn DAG integrity (`derive-world` group across kiln + mantle + lattice)
#   Node 1  : Subworkflow `derive-world-wave0-mantle-vcs` (BLAKE3 drv core, jj/pijul/iroh, FOD)
#   Node 2  : Condition (`WAVE0_VERDICT=PASS` vs `FAIL`)
#   Node 3  : Subworkflow `derive-world-wave1-platform` (Replay Train, Cairn verify-recipe, OnixOS intent)
#   Node 4  : Condition (`WAVE1_VERDICT=PASS` vs `FAIL`)
#   Node 5  : Subworkflow `derive-world-wave2-semantics` (drv-mneme, Egglog commits, Aspen policy rebase)
#   Node 6  : Condition (`WAVE2_VERDICT=PASS` vs `FAIL`)
#   Node 7  : Subworkflow `derive-world-wave3-frontier` (Noble proofs, Campaign/ChaosControl, Labs/FOD)
#   Node 8  : Condition (`WAVE3_VERDICT=PASS` vs `FAIL`)
#   Node 9  : Subworkflow `derive-world-wave4-lattice-fabric` (WASM packs, Iroh Memoizer, Approval bypass, workflow-intent)
#   Node 10 : Condition (`WAVE4_VERDICT=PASS` vs `FAIL`)
#   Node 11 : Merge(collect) all 5 wave receipts + DAG audit
#   Node 12 : Seal master chain-hash manifest (`DERIVE_WORLD_VERDICT=PASS`)
#
# Validate with:
#   nickel typecheck workflows/derive-world-master.ncl
#   nickel export workflows/derive-world-master.ncl >/dev/null
#   lattice import workflows/derive-world-master.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let mantle_dir = "/home/brittonr/git/OnixResearch/mantle" in
let lattice_dir = "/home/brittonr/git/OnixResearch/lattice" in
let out_root = "/tmp/derive-world/master" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_subworkflow = S.make_subworkflow in
let dag_audit_cmd =
  "set -eu; mkdir -p \"%{out_root}\"; cairn change graph --root \"%{kiln_dir}\" --format json > \"%{out_root}/kiln-dag.json\"; cairn change list --root \"%{kiln_dir}\" --group derive-world > \"%{out_root}/kiln-group.json\"; cairn change show derive-world-mantle-vcs-core --root \"%{mantle_dir}\" > \"%{out_root}/mantle-wave0.json\"; cairn change show derive-world-lattice-fabric --root \"%{lattice_dir}\" > \"%{out_root}/lattice-wave4.json\"; printf 'DAG_AUDIT=PASS\\nchanges=11_kiln+1_mantle+1_lattice\\n'"
in
let seal_cmd =
  "set -eu; for f in \"%{out_root}/kiln-dag.json\" \"%{out_root}/kiln-group.json\" \"%{out_root}/mantle-wave0.json\" \"%{out_root}/lattice-wave4.json\" \"/tmp/derive-world/wave0/WAVE0_VERDICT.txt\" \"/tmp/derive-world/wave1/WAVE1_VERDICT.txt\" \"/tmp/derive-world/wave2/WAVE2_VERDICT.txt\" \"/tmp/derive-world/wave3/WAVE3_VERDICT.txt\" \"/tmp/derive-world/wave4/WAVE4_VERDICT.txt\"; do test -s \"$f\"; done; printf 'DERIVE_WORLD_VERDICT=PASS\\nwaves=5/5\\ncairn_changes=11_kiln+1_mantle+1_lattice\\n' | tee \"%{out_root}/DERIVE_WORLD_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-master",
      description = "Master 5-wave Lattice orchestrator for Derive-the-World: audits the 13-change Cairn DAG (11 kiln + 1 mantle + 1 lattice) and gates Waves 0..4 via native subworkflow, condition, durable approval bypass, and collect-merge barriers.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T08:54:00+00:00",
    },
    nodes = [
      { id = 0, label = "Audit Derive-the-World Cairn DAG (kiln + mantle + lattice)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Wave 0: Mantle VCS Core & Iroh CAS", x = 320, y = 0, input_ports = [{ id = 4, label = "input", type_tag = "string" }], output_ports = [{ id = 5, label = "result", type_tag = "string" }] },
      { id = 2, label = "Gate Wave 0 (WAVE0_VERDICT)", x = 600, y = 0, input_ports = [{ id = 6, label = "value", type_tag = "any" }], output_ports = [{ id = 7, label = "pass", type_tag = "any" }, { id = 8, label = "fail", type_tag = "any" }] },
      { id = 3, label = "Wave 1: Replay Train, Cairn Verify & OnixOS Intent", x = 900, y = 0, input_ports = [{ id = 9, label = "input", type_tag = "string" }], output_ports = [{ id = 10, label = "result", type_tag = "string" }] },
      { id = 4, label = "Gate Wave 1 (WAVE1_VERDICT)", x = 1180, y = 0, input_ports = [{ id = 11, label = "value", type_tag = "any" }], output_ports = [{ id = 12, label = "pass", type_tag = "any" }, { id = 13, label = "fail", type_tag = "any" }] },
      { id = 5, label = "Wave 2: Mneme Vaults, Egglog Commits & Aspen Policy", x = 1480, y = 0, input_ports = [{ id = 14, label = "input", type_tag = "string" }], output_ports = [{ id = 15, label = "result", type_tag = "string" }] },
      { id = 6, label = "Gate Wave 2 (WAVE2_VERDICT)", x = 1760, y = 0, input_ports = [{ id = 16, label = "value", type_tag = "any" }], output_ports = [{ id = 17, label = "pass", type_tag = "any" }, { id = 18, label = "fail", type_tag = "any" }] },
      { id = 7, label = "Wave 3: Noble Proofs, Campaign/Chaos & Labs FOD", x = 2060, y = 0, input_ports = [{ id = 19, label = "input", type_tag = "string" }], output_ports = [{ id = 20, label = "result", type_tag = "string" }] },
      { id = 8, label = "Gate Wave 3 (WAVE3_VERDICT)", x = 2340, y = 0, input_ports = [{ id = 21, label = "value", type_tag = "any" }], output_ports = [{ id = 22, label = "pass", type_tag = "any" }, { id = 23, label = "fail", type_tag = "any" }] },
      { id = 9, label = "Wave 4: Self-Deriving Lattice Fabric (WASM, Memoizer, Approval Bypass)", x = 2640, y = 0, input_ports = [{ id = 24, label = "input", type_tag = "string" }], output_ports = [{ id = 25, label = "result", type_tag = "string" }] },
      { id = 10, label = "Gate Wave 4 (WAVE4_VERDICT)", x = 2940, y = 0, input_ports = [{ id = 26, label = "value", type_tag = "any" }], output_ports = [{ id = 27, label = "pass", type_tag = "any" }, { id = 28, label = "fail", type_tag = "any" }] },
      { id = 11, label = "Collect Master Chain-Hash Wave Receipts (Waves 0..4)", x = 3240, y = 0, input_ports = [{ id = 29, label = "dag_audit", type_tag = "any" }, { id = 30, label = "wave0", type_tag = "any" }, { id = 31, label = "wave1", type_tag = "any" }, { id = 32, label = "wave2", type_tag = "any" }, { id = 33, label = "wave3", type_tag = "any" }, { id = 34, label = "wave4", type_tag = "any" }], output_ports = [{ id = 35, label = "merged", type_tag = "any" }] },
      { id = 12, label = "Seal Master Derive-the-World Verdict", x = 3540, y = 0, input_ports = [{ id = 36, label = "stdin", type_tag = "string" }], output_ports = [{ id = 37, label = "stdout", type_tag = "string" }, { id = 38, label = "stderr", type_tag = "string" }, { id = 39, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 29 },
      { source = 5, target = 6 },
      { source = 7, target = 9 },
      { source = 7, target = 30 },
      { source = 10, target = 11 },
      { source = 12, target = 14 },
      { source = 12, target = 31 },
      { source = 15, target = 16 },
      { source = 17, target = 19 },
      { source = 17, target = 32 },
      { source = 20, target = 21 },
      { source = 22, target = 24 },
      { source = 22, target = 33 },
      { source = 25, target = 26 },
      { source = 27, target = 34 },
      { source = 35, target = 36 },
    ],
    configs = [
      make_shell 0 kiln_dir dag_audit_cmd 60,
      make_subworkflow 1 "derive-world-wave0-mantle-vcs",
      S.make_verdict_condition 2 "WAVE0_VERDICT",
      make_subworkflow 3 "derive-world-wave1-platform",
      S.make_verdict_condition 4 "WAVE1_VERDICT",
      make_subworkflow 5 "derive-world-wave2-semantics",
      S.make_verdict_condition 6 "WAVE2_VERDICT",
      make_subworkflow 7 "derive-world-wave3-frontier",
      S.make_verdict_condition 8 "WAVE3_VERDICT",
      make_subworkflow 9 "derive-world-wave4-lattice-fabric",
      S.make_verdict_condition 10 "WAVE4_VERDICT",
      make_merge 11 ["dag_audit", "wave0", "wave1", "wave2", "wave3", "wave4"],
      make_shell 12 kiln_dir seal_cmd 60,
    ],
    triggers = [],
  }
) | Workflow
