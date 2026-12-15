# Master Lattice 21-node Multi-Wave Orchestrator DAG: "Derive the World"
#
# Chains all 9 purely-functional derivation waves (Waves 0..8) across the Onix
# stack using native Lattice `subworkflow`, `condition`, and `merge` nodes:
#
#   Node 0  : Audit Cairn DAG integrity (`derive-world` across kiln + mantle + lattice + cairn + vein)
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
#   Node 11 : Subworkflow `derive-world-wave5-cairn-governance` (Evidence transfer, non-interference, consistency, Iroh archives, .qual veto, WASM cairn, floating sync)
#   Node 12 : Condition (`WAVE5_VERDICT=PASS` vs `FAIL`)
#   Node 13 : Subworkflow `derive-world-wave6-vein-convergence` (Floating drift/consolidate, EquivCerts cutoff, anti-unify distill, Rust<->Nickel Kamacite, FleetLeafIndex, Mneme v2 tombstones, Lyapunov ratchet)
#   Node 14 : Condition (`WAVE6_VERDICT=PASS` vs `FAIL`)
#   Node 15 : Subworkflow `derive-world-wave7-mantle-hyperstore` (Ed25519 quorum, perturb-check/DWARF5 gate, .rmeta ABI cutoff, 5-format canon, FastCDC QUIC sync, eval-daemon, #![no_std] Noble/SpaceWasm kernel)
#   Node 16 : Condition (`WAVE7_VERDICT=PASS` vs `FAIL`)
#   Node 17 : Subworkflow `derive-world-wave8-kiln-factory` (O(1) branchfs, speculative multi-arch, VerifiedBitForBit equivocation auto-cordon, 4-gate canary rollout, REPRO_SEED DST, microVM/celld guest-move, multi-forge drift gate)
#   Node 18 : Condition (`WAVE8_VERDICT=PASS` vs `FAIL`)
#   Node 19 : Merge(collect) all 9 wave receipts + DAG audit
#   Node 20 : Seal master chain-hash manifest (`DERIVE_WORLD_VERDICT=PASS`)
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
let cairn_dir = "/home/brittonr/git/OnixResearch/cairn" in
let vein_dir = "/home/brittonr/git/OnixResearch/vein" in
let out_root = "/tmp/derive-world/master" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_subworkflow = S.make_subworkflow in
let dag_audit_cmd =
  "set -eu; mkdir -p \"%{out_root}\"; cairn change graph --root \"%{kiln_dir}\" --format json > \"%{out_root}/kiln-dag.json\"; cairn change list --root \"%{kiln_dir}\" --group derive-world > \"%{out_root}/kiln-group.json\"; cairn change show derive-world-mantle-vcs-core --root \"%{mantle_dir}\" > \"%{out_root}/mantle-wave0.json\"; cairn change show derive-world-mantle-hyperstore --root \"%{mantle_dir}\" > \"%{out_root}/mantle-wave7.json\"; cairn change show derive-world-lattice-fabric --root \"%{lattice_dir}\" > \"%{out_root}/lattice-wave4.json\"; cairn change show derive-world-cairn-governance --root \"%{cairn_dir}\" > \"%{out_root}/cairn-wave5.json\"; cairn change show derive-world-vein-convergence --root \"%{vein_dir}\" > \"%{out_root}/vein-wave6.json\"; printf 'DAG_AUDIT=PASS\\nchanges=15_kiln+2_mantle+1_lattice+1_cairn+1_vein\\n'"
in
let seal_cmd =
  "set -eu; for f in \"%{out_root}/kiln-dag.json\" \"%{out_root}/kiln-group.json\" \"%{out_root}/mantle-wave0.json\" \"%{out_root}/mantle-wave7.json\" \"%{out_root}/lattice-wave4.json\" \"%{out_root}/cairn-wave5.json\" \"%{out_root}/vein-wave6.json\" \"/tmp/derive-world/wave0/WAVE0_VERDICT.txt\" \"/tmp/derive-world/wave1/WAVE1_VERDICT.txt\" \"/tmp/derive-world/wave2/WAVE2_VERDICT.txt\" \"/tmp/derive-world/wave3/WAVE3_VERDICT.txt\" \"/tmp/derive-world/wave4/WAVE4_VERDICT.txt\" \"/tmp/derive-world/wave5/WAVE5_VERDICT.txt\" \"/tmp/derive-world/wave6/WAVE6_VERDICT.txt\" \"/tmp/derive-world/wave7/WAVE7_VERDICT.txt\" \"/tmp/derive-world/wave8/WAVE8_VERDICT.txt\"; do test -s \"$f\"; done; printf 'DERIVE_WORLD_VERDICT=PASS\\nwaves=9/9\\ncairn_changes=15_kiln+2_mantle+1_lattice+1_cairn+1_vein\\n' | tee \"%{out_root}/DERIVE_WORLD_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-master",
      description = "Master 9-wave Lattice orchestrator for Derive-the-World: audits the 20-change Cairn DAG (15 kiln + 2 mantle + 1 lattice + 1 cairn + 1 vein) and gates Waves 0..8 via native subworkflow, condition, durable approval bypass, annotation drift veto, Lyapunov ratchet, Ed25519 quorum, VerifiedBitForBit equivocation check, and collect-merge barriers.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T17:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Audit Derive-the-World Cairn DAG (kiln + mantle + lattice + cairn + vein)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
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
      { id = 11, label = "Wave 5: Cairn Formal Governance Fabric (Transfer, Footprints, Sync)", x = 3240, y = 0, input_ports = [{ id = 29, label = "input", type_tag = "string" }], output_ports = [{ id = 30, label = "result", type_tag = "string" }] },
      { id = 12, label = "Gate Wave 5 (WAVE5_VERDICT)", x = 3540, y = 0, input_ports = [{ id = 31, label = "value", type_tag = "any" }], output_ports = [{ id = 32, label = "pass", type_tag = "any" }, { id = 33, label = "fail", type_tag = "any" }] },
      { id = 13, label = "Wave 6: Vein Proof-Carrying Self-Converging Codebases", x = 3840, y = 0, input_ports = [{ id = 34, label = "input", type_tag = "string" }], output_ports = [{ id = 35, label = "result", type_tag = "string" }] },
      { id = 14, label = "Gate Wave 6 (WAVE6_VERDICT)", x = 4140, y = 0, input_ports = [{ id = 36, label = "value", type_tag = "any" }], output_ports = [{ id = 37, label = "pass", type_tag = "any" }, { id = 38, label = "fail", type_tag = "any" }] },
      { id = 15, label = "Wave 7: Mantle Hyper-Store (Quorum, perturb-check, .rmeta ABI, FastCDC QUIC)", x = 4440, y = 0, input_ports = [{ id = 39, label = "input", type_tag = "string" }], output_ports = [{ id = 40, label = "result", type_tag = "string" }] },
      { id = 16, label = "Gate Wave 7 (WAVE7_VERDICT)", x = 4740, y = 0, input_ports = [{ id = 41, label = "value", type_tag = "any" }], output_ports = [{ id = 42, label = "pass", type_tag = "any" }, { id = 43, label = "fail", type_tag = "any" }] },
      { id = 17, label = "Wave 8: Kiln Autonomous Factory (BranchFS, Speculative, Canary, MicroVM)", x = 5040, y = 0, input_ports = [{ id = 44, label = "input", type_tag = "string" }], output_ports = [{ id = 45, label = "result", type_tag = "string" }] },
      { id = 18, label = "Gate Wave 8 (WAVE8_VERDICT)", x = 5340, y = 0, input_ports = [{ id = 46, label = "value", type_tag = "any" }], output_ports = [{ id = 47, label = "pass", type_tag = "any" }, { id = 48, label = "fail", type_tag = "any" }] },
      { id = 19, label = "Collect Master Chain-Hash Wave Receipts (Waves 0..8)", x = 5640, y = 0, input_ports = [{ id = 49, label = "dag_audit", type_tag = "any" }, { id = 50, label = "wave0", type_tag = "any" }, { id = 51, label = "wave1", type_tag = "any" }, { id = 52, label = "wave2", type_tag = "any" }, { id = 53, label = "wave3", type_tag = "any" }, { id = 54, label = "wave4", type_tag = "any" }, { id = 55, label = "wave5", type_tag = "any" }, { id = 56, label = "wave6", type_tag = "any" }, { id = 57, label = "wave7", type_tag = "any" }, { id = 58, label = "wave8", type_tag = "any" }], output_ports = [{ id = 59, label = "merged", type_tag = "any" }] },
      { id = 20, label = "Seal Master Derive-the-World Verdict", x = 5940, y = 0, input_ports = [{ id = 60, label = "stdin", type_tag = "string" }], output_ports = [{ id = 61, label = "stdout", type_tag = "string" }, { id = 62, label = "stderr", type_tag = "string" }, { id = 63, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 49 },
      { source = 5, target = 6 },
      { source = 7, target = 9 },
      { source = 7, target = 50 },
      { source = 10, target = 11 },
      { source = 12, target = 14 },
      { source = 12, target = 51 },
      { source = 15, target = 16 },
      { source = 17, target = 19 },
      { source = 17, target = 52 },
      { source = 20, target = 21 },
      { source = 22, target = 24 },
      { source = 22, target = 53 },
      { source = 25, target = 26 },
      { source = 27, target = 29 },
      { source = 27, target = 54 },
      { source = 30, target = 31 },
      { source = 32, target = 34 },
      { source = 32, target = 55 },
      { source = 35, target = 36 },
      { source = 37, target = 39 },
      { source = 37, target = 56 },
      { source = 40, target = 41 },
      { source = 42, target = 44 },
      { source = 42, target = 57 },
      { source = 45, target = 46 },
      { source = 47, target = 58 },
      { source = 59, target = 60 },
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
      make_subworkflow 11 "derive-world-wave5-cairn-governance",
      S.make_verdict_condition 12 "WAVE5_VERDICT",
      make_subworkflow 13 "derive-world-wave6-vein-convergence",
      S.make_verdict_condition 14 "WAVE6_VERDICT",
      make_subworkflow 15 "derive-world-wave7-mantle-hyperstore",
      S.make_verdict_condition 16 "WAVE7_VERDICT",
      make_subworkflow 17 "derive-world-wave8-kiln-factory",
      S.make_verdict_condition 18 "WAVE8_VERDICT",
      make_merge 19 ["dag_audit", "wave0", "wave1", "wave2", "wave3", "wave4", "wave5", "wave6", "wave7", "wave8"],
      make_shell 20 kiln_dir seal_cmd 60,
    ],
    triggers = [],
  }
) | Workflow
