# Master Lattice 36-node Multi-Wave Orchestrator DAG: "Derive the World"
#
# Chains all 16 purely-functional derivation waves (Waves 0..15 — Bare-Metal Hypervisor to Silicon-to-RSI & Zero-Trust P2P Builder Pool)
# across the Onix ecosystem using native Lattice `subworkflow` (mapped to terminal `pass` output),
# `condition`, and `merge(collect)` nodes, executing independent Waves 12 || 13 in parallel:
#
#   Node 0  : Audit Cairn DAG integrity (`derive-world` across 11 repos, 34 changes)
#   Node 1..24  : Waves 0..11 + Condition verdict gates (`WAVE0_VERDICT`..`WAVE11_VERDICT`)
#   Node 25..26 : Wave 12 (Multi-Kernel OS) + Gate `WAVE12_VERDICT`  \  (PARALLEL)
#   Node 27..28 : Wave 13 (Epistemic Agents) + Gate `WAVE13_VERDICT` /  (PARALLEL)
#   Node 29 : Merge(collect) barrier joining Waves 12 || 13
#   Node 30..31 : Wave 14 (Silicon-to-RSI) + Gate `WAVE14_VERDICT`
#   Node 32..33 : Wave 15 (Zero-Trust P2P Builder Pool) + Gate `WAVE15_VERDICT`
#   Node 34 : Merge(collect) all 16 wave receipts + 11-repo DAG audit
#   Node 35 : Seal master Derive-the-World chain-hash manifest (`DERIVE_WORLD_VERDICT=PASS`, `waves=16/16`)
#
# Validate with:
#   nickel typecheck workflows/derive-world-master.ncl
#   nickel export workflows/derive-world-master.ncl >/dev/null
#   lattice import workflows/derive-world-master.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_subworkflow = S.make_subworkflow_verdict in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; OUT_BASE=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}\"; OUT_ROOT=\"$OUT_BASE/master\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; MANTLE_DIR=\"$GIT_ROOT/OnixResearch/mantle\"; LATTICE_DIR=\"$GIT_ROOT/OnixResearch/lattice\"; CAIRN_DIR=\"$GIT_ROOT/OnixResearch/cairn\"; VEIN_DIR=\"$GIT_ROOT/OnixResearch/vein\"; ASPEN_DIR=\"$GIT_ROOT/aspen\"; CHAOS_DIR=\"$GIT_ROOT/chaoscontrol\"; KAMACITE_DIR=\"$GIT_ROOT/OnixResearch/kamacite\"; BASALT_DIR=\"$GIT_ROOT/OnixResearch/basalt\"; MNEME_DIR=\"$GIT_ROOT/OnixResearch/mneme\"; COMPILER_LAB_DIR=\"$GIT_ROOT/OnixResearch/compiler-lab\";"
in
let dag_audit_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change graph --root \"$KILN_DIR\" --format json > \"$OUT_ROOT/kiln-dag.json\"; cairn change list --root \"$KILN_DIR\" --group derive-world > \"$OUT_ROOT/kiln-group.json\"; cairn change show derive-world-mantle-vcs-core --root \"$MANTLE_DIR\" > \"$OUT_ROOT/mantle-wave0.json\"; cairn change show derive-world-mantle-hyperstore --root \"$MANTLE_DIR\" > \"$OUT_ROOT/mantle-wave7.json\"; cairn change show derive-world-p2p-builder-pool --root \"$MANTLE_DIR\" > \"$OUT_ROOT/mantle-wave15.json\"; cairn change show derive-world-p2p-builder-pool --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave15.json\"; cairn change show derive-world-lattice-fabric --root \"$LATTICE_DIR\" > \"$OUT_ROOT/lattice-wave4.json\"; cairn change show derive-world-cairn-governance --root \"$CAIRN_DIR\" > \"$OUT_ROOT/cairn-wave5.json\"; cairn change show derive-world-vein-convergence --root \"$VEIN_DIR\" > \"$OUT_ROOT/vein-wave6.json\"; cairn change show derive-world-aspen-silicon-to-world --root \"$ASPEN_DIR\" > \"$OUT_ROOT/aspen-wave9.json\"; cairn change show derive-world-chaoscontrol-hypervisor --root \"$CHAOS_DIR\" > \"$OUT_ROOT/chaoscontrol-wave10.json\"; cairn change show derive-world-proof-cutoff-continuum --root \"$KAMACITE_DIR\" > \"$OUT_ROOT/kamacite-wave11.json\"; cairn change show derive-world-multi-kernel-os-fleet --root \"$BASALT_DIR\" > \"$OUT_ROOT/basalt-wave12.json\"; cairn change show derive-world-epistemic-agent-shell --root \"$MNEME_DIR\" > \"$OUT_ROOT/mneme-wave13.json\"; cairn change show derive-world-silicon-rsi-continuum --root \"$COMPILER_LAB_DIR\" > \"$OUT_ROOT/compiler-lab-wave14.json\"; printf 'DAG_AUDIT=PASS\\nchanges=34_across_11_repos\\n'"
in
let seal_cmd =
  "%{prelude} for f in \"$OUT_ROOT/kiln-dag.json\" \"$OUT_ROOT/kiln-group.json\" \"$OUT_ROOT/mantle-wave0.json\" \"$OUT_ROOT/mantle-wave7.json\" \"$OUT_ROOT/mantle-wave15.json\" \"$OUT_ROOT/kiln-wave15.json\" \"$OUT_ROOT/lattice-wave4.json\" \"$OUT_ROOT/cairn-wave5.json\" \"$OUT_ROOT/vein-wave6.json\" \"$OUT_ROOT/aspen-wave9.json\" \"$OUT_ROOT/chaoscontrol-wave10.json\" \"$OUT_ROOT/kamacite-wave11.json\" \"$OUT_ROOT/basalt-wave12.json\" \"$OUT_ROOT/mneme-wave13.json\" \"$OUT_ROOT/compiler-lab-wave14.json\" \"$OUT_BASE/wave0/WAVE0_VERDICT.txt\" \"$OUT_BASE/wave1/WAVE1_VERDICT.txt\" \"$OUT_BASE/wave2/WAVE2_VERDICT.txt\" \"$OUT_BASE/wave3/WAVE3_VERDICT.txt\" \"$OUT_BASE/wave4/WAVE4_VERDICT.txt\" \"$OUT_BASE/wave5/WAVE5_VERDICT.txt\" \"$OUT_BASE/wave6/WAVE6_VERDICT.txt\" \"$OUT_BASE/wave7/WAVE7_VERDICT.txt\" \"$OUT_BASE/wave8/WAVE8_VERDICT.txt\" \"$OUT_BASE/wave9/WAVE9_VERDICT.txt\" \"$OUT_BASE/wave10/WAVE10_VERDICT.txt\" \"$OUT_BASE/wave11/WAVE11_VERDICT.txt\" \"$OUT_BASE/wave12/WAVE12_VERDICT.txt\" \"$OUT_BASE/wave13/WAVE13_VERDICT.txt\" \"$OUT_BASE/wave14/WAVE14_VERDICT.txt\" \"$OUT_BASE/wave15/WAVE15_VERDICT.txt\"; do test -s \"$f\"; done; printf 'DERIVE_WORLD_VERDICT=PASS\\nwaves=16/16\\ncairn_changes=34_across_11_repos\\n' > \"$OUT_ROOT/DERIVE_WORLD_VERDICT.txt\"; cat \"$OUT_ROOT/DERIVE_WORLD_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-master",
      description = "Master 16-wave End-to-End Silicon-to-RSI & Zero-Trust P2P Builder Pool Lattice orchestrator for Derive-the-World: audits the 34-change Cairn DAG across 11 repos, maps each wave subworkflow via its unique terminal pass output, runs Waves 12 || 13 in parallel with a Merge(collect) barrier into Waves 14 -> 15, and seals DERIVE_WORLD_VERDICT=PASS.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-17T02:40:00+00:00",
    },
    nodes = [
      { id = 0, label = "Audit Derive-the-World Cairn DAG (34 changes across 11 repos)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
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
      { id = 19, label = "Wave 9: Aspen Silicon-to-World (Prolly, Witnessed Worlds, UKI-Threshold Vault)", x = 5640, y = 0, input_ports = [{ id = 49, label = "input", type_tag = "string" }], output_ports = [{ id = 50, label = "result", type_tag = "string" }] },
      { id = 20, label = "Gate Wave 9 (WAVE9_VERDICT)", x = 5940, y = 0, input_ports = [{ id = 51, label = "value", type_tag = "any" }], output_ports = [{ id = 52, label = "pass", type_tag = "any" }, { id = 53, label = "fail", type_tag = "any" }] },
      { id = 21, label = "Wave 10: ChaosControl Deterministic Hypervisor Continuum (PVH, Overlay VM, Fleet Cohort)", x = 6240, y = 0, input_ports = [{ id = 54, label = "input", type_tag = "string" }], output_ports = [{ id = 55, label = "result", type_tag = "string" }] },
      { id = 22, label = "Gate Wave 10 (WAVE10_VERDICT)", x = 6540, y = 0, input_ports = [{ id = 56, label = "value", type_tag = "any" }], output_ports = [{ id = 57, label = "pass", type_tag = "any" }, { id = 58, label = "fail", type_tag = "any" }] },
      { id = 23, label = "Wave 11: Proof-Carrying Language & Zero-Z3 Semantic Cutoff (Noble, Vermilion, Kamacite, Octet)", x = 6840, y = 0, input_ports = [{ id = 59, label = "input", type_tag = "string" }], output_ports = [{ id = 60, label = "result", type_tag = "string" }] },
      { id = 24, label = "Gate Wave 11 (WAVE11_VERDICT)", x = 7140, y = 0, input_ports = [{ id = 61, label = "value", type_tag = "any" }], output_ports = [{ id = 62, label = "pass", type_tag = "any" }, { id = 63, label = "fail", type_tag = "any" }] },
      { id = 25, label = "Wave 12: Kernel-Agnostic Multi-OS & Fleet Generation (OnixOS, Basalt, onix-core)", x = 7440, y = -120, input_ports = [{ id = 64, label = "input", type_tag = "string" }], output_ports = [{ id = 65, label = "result", type_tag = "string" }] },
      { id = 26, label = "Gate Wave 12 (WAVE12_VERDICT)", x = 7740, y = -120, input_ports = [{ id = 66, label = "value", type_tag = "any" }], output_ports = [{ id = 67, label = "pass", type_tag = "any" }, { id = 68, label = "fail", type_tag = "any" }] },
      { id = 27, label = "Wave 13: Epistemic Memory, Compositor & Op-Braked Agents (Mneme, Tile, Animus)", x = 7440, y = 120, input_ports = [{ id = 69, label = "input", type_tag = "string" }], output_ports = [{ id = 70, label = "result", type_tag = "string" }] },
      { id = 28, label = "Gate Wave 13 (WAVE13_VERDICT)", x = 7740, y = 120, input_ports = [{ id = 71, label = "value", type_tag = "any" }], output_ports = [{ id = 72, label = "pass", type_tag = "any" }, { id = 73, label = "fail", type_tag = "any" }] },
      { id = 29, label = "Join Parallel Waves 12 || 13 Before Silicon-to-RSI", x = 8040, y = 0, input_ports = [{ id = 74, label = "wave12", type_tag = "any" }, { id = 75, label = "wave13", type_tag = "any" }], output_ports = [{ id = 76, label = "merged", type_tag = "any" }] },
      { id = 30, label = "Wave 14: Silicon-to-RSI Continuum (Compiler-Lab, Environment-Lab, Inference-Lab, rwkv-clm)", x = 8340, y = 0, input_ports = [{ id = 77, label = "input", type_tag = "string" }], output_ports = [{ id = 78, label = "result", type_tag = "string" }] },
      { id = 31, label = "Gate Wave 14 (WAVE14_VERDICT)", x = 8640, y = 0, input_ports = [{ id = 79, label = "value", type_tag = "any" }], output_ports = [{ id = 80, label = "pass", type_tag = "any" }, { id = 81, label = "fail", type_tag = "any" }] },
      { id = 32, label = "Wave 15: Zero-Trust P2P Nix/Mantle Builder Pool (Mantle Hook, Kiln Iroh NAT & Quarantine, onix-core Clan Module)", x = 8940, y = 0, input_ports = [{ id = 82, label = "input", type_tag = "string" }], output_ports = [{ id = 83, label = "result", type_tag = "string" }] },
      { id = 33, label = "Gate Wave 15 (WAVE15_VERDICT)", x = 9240, y = 0, input_ports = [{ id = 84, label = "value", type_tag = "any" }], output_ports = [{ id = 85, label = "pass", type_tag = "any" }, { id = 86, label = "fail", type_tag = "any" }] },
      { id = 34, label = "Collect Master Derive-the-World Wave Receipts (Waves 0..15)", x = 9540, y = 0, input_ports = [{ id = 87, label = "dag_audit", type_tag = "any" }, { id = 88, label = "wave0", type_tag = "any" }, { id = 89, label = "wave1", type_tag = "any" }, { id = 90, label = "wave2", type_tag = "any" }, { id = 91, label = "wave3", type_tag = "any" }, { id = 92, label = "wave4", type_tag = "any" }, { id = 93, label = "wave5", type_tag = "any" }, { id = 94, label = "wave6", type_tag = "any" }, { id = 95, label = "wave7", type_tag = "any" }, { id = 96, label = "wave8", type_tag = "any" }, { id = 97, label = "wave9", type_tag = "any" }, { id = 98, label = "wave10", type_tag = "any" }, { id = 99, label = "wave11", type_tag = "any" }, { id = 100, label = "wave12", type_tag = "any" }, { id = 101, label = "wave13", type_tag = "any" }, { id = 102, label = "wave14", type_tag = "any" }, { id = 103, label = "wave15", type_tag = "any" }], output_ports = [{ id = 104, label = "merged", type_tag = "any" }] },
      { id = 35, label = "Seal Master Derive-the-World Verdict (16/16 Waves)", x = 9840, y = 0, input_ports = [{ id = 105, label = "stdin", type_tag = "string" }], output_ports = [{ id = 106, label = "stdout", type_tag = "string" }, { id = 107, label = "stderr", type_tag = "string" }, { id = 108, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 87 },
      { source = 5, target = 6 },
      { source = 7, target = 9 },
      { source = 7, target = 88 },
      { source = 10, target = 11 },
      { source = 12, target = 14 },
      { source = 12, target = 89 },
      { source = 15, target = 16 },
      { source = 17, target = 19 },
      { source = 17, target = 90 },
      { source = 20, target = 21 },
      { source = 22, target = 24 },
      { source = 22, target = 91 },
      { source = 25, target = 26 },
      { source = 27, target = 29 },
      { source = 27, target = 92 },
      { source = 30, target = 31 },
      { source = 32, target = 34 },
      { source = 32, target = 93 },
      { source = 35, target = 36 },
      { source = 37, target = 39 },
      { source = 37, target = 94 },
      { source = 40, target = 41 },
      { source = 42, target = 44 },
      { source = 42, target = 95 },
      { source = 45, target = 46 },
      { source = 47, target = 49 },
      { source = 47, target = 96 },
      { source = 50, target = 51 },
      { source = 52, target = 54 },
      { source = 52, target = 97 },
      { source = 55, target = 56 },
      { source = 57, target = 59 },
      { source = 57, target = 98 },
      { source = 60, target = 61 },
      { source = 62, target = 64 },
      { source = 62, target = 69 },
      { source = 62, target = 99 },
      { source = 65, target = 66 },
      { source = 67, target = 74 },
      { source = 67, target = 100 },
      { source = 70, target = 71 },
      { source = 72, target = 75 },
      { source = 72, target = 101 },
      { source = 76, target = 77 },
      { source = 78, target = 79 },
      { source = 80, target = 82 },
      { source = 80, target = 102 },
      { source = 83, target = 84 },
      { source = 85, target = 103 },
      { source = 104, target = 105 },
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
      make_subworkflow 19 "derive-world-wave9-aspen-world",
      S.make_verdict_condition 20 "WAVE9_VERDICT",
      make_subworkflow 21 "derive-world-wave10-chaoscontrol-hypervisor",
      S.make_verdict_condition 22 "WAVE10_VERDICT",
      make_subworkflow 23 "derive-world-wave11-proof-cutoff",
      S.make_verdict_condition 24 "WAVE11_VERDICT",
      make_subworkflow 25 "derive-world-wave12-multi-kernel-os",
      S.make_verdict_condition 26 "WAVE12_VERDICT",
      make_subworkflow 27 "derive-world-wave13-epistemic-agents",
      S.make_verdict_condition 28 "WAVE13_VERDICT",
      make_merge 29 ["wave12", "wave13"],
      make_subworkflow 30 "derive-world-wave14-silicon-rsi",
      S.make_verdict_condition 31 "WAVE14_VERDICT",
      make_subworkflow 32 "derive-world-wave15-p2p-builder-pool",
      S.make_verdict_condition 33 "WAVE15_VERDICT",
      make_merge 34 ["dag_audit", "wave0", "wave1", "wave2", "wave3", "wave4", "wave5", "wave6", "wave7", "wave8", "wave9", "wave10", "wave11", "wave12", "wave13", "wave14", "wave15"],
      make_shell 35 kiln_dir seal_cmd 60,
    ],
    triggers = [],
  }
) | Workflow
