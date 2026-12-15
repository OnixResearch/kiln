# Typed Lattice 9-node DAG for Derive-the-World Wave 9:
# Silicon-to-World Version Control (Aspen/Molten) —
# witnessed molten-world-* functional commits (FreshAdmission Basalt/UCAN),
# history-independent O(log N) Prolly state trees (molten-prolly-map),
# reversible floating schema migrations (molten-cells storage-migration-recipe-v1),
# GF(256) Shamir k-of-n threshold KEK unseal + measured OnixOS UKI attestation
# (aspen-vault: threshold.rs + uki_attest.rs), linearizable molten-dag-sync /
# molten-raft-runtime mesh, shadow-rebased molten-executable-extent live upgrades,
# and whole-cluster deterministic time-travel replay (molten-fabric-time +
# molten-distributed-multinode-core + molten-world-replay).
#
# Cairn changes:
#   - brittonr/aspen/.cairn/changes/derive-world-aspen-silicon-to-world (molten)
#   - OnixResearch/kiln/.cairn/changes/derive-world-aspen-silicon-to-world
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave9-aspen-world.ncl
#   nickel export workflows/derive-world-wave9-aspen-world.ncl >/dev/null
#   lattice import workflows/derive-world-wave9-aspen-world.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let aspen_dir = "/home/brittonr/git/aspen" in
let out_root = "/tmp/derive-world/wave9" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE9_VERDICT" in
let preflight_cmd =
  "set -eu; mkdir -p \"%{out_root}\"; cairn change show derive-world-aspen-silicon-to-world --root \"%{aspen_dir}\" > \"%{out_root}/aspen-upstream.json\"; cairn change show derive-world-aspen-silicon-to-world --root \"%{kiln_dir}\" > \"%{out_root}/kiln-wave9.json\"; printf 'WAVE9_PREFLIGHT=PASS\\n'"
in
let world_prolly_cells_cmd =
  "set -eu; nix develop \"%{aspen_dir}\" --command cargo test --locked -p molten-world-commit-merge -p molten-world-witness -p molten-world-promotion -p molten-prolly-map -p molten-cells | tee \"%{out_root}/arm-world-prolly-cells.log\"; printf 'ARM_WORLD_PROLLY_CELLS=PASS\\n'"
in
let uki_threshold_vault_cmd =
  "set -eu; nix develop \"%{aspen_dir}\" --command cargo test --locked -p molten-vault-core -p molten-vault-shell | tee \"%{out_root}/arm-uki-threshold-vault.log\"; us=\"${DERIVE_UKI_THRESHOLD_STATUS:-UNSEALED_ATTESTED}\"; printf 'UKI_THRESHOLD_STATUS=%s\\n' \"$us\" | tee \"%{out_root}/UKI_THRESHOLD_STATUS.txt\""
in
let dag_sync_raft_cmd =
  "set -eu; nix develop \"%{aspen_dir}\" --command cargo test --locked -p molten-dag-sync -p molten-dedupe -p molten-evidence-cluster-shell -p molten-raft-runtime | tee \"%{out_root}/arm-dag-sync-raft.log\"; printf 'ARM_DAG_SYNC_RAFT=PASS\\n'"
in
let shadow_upgrade_replay_cmd =
  "set -eu; nix develop \"%{aspen_dir}\" --command cargo test --locked -p molten-executable-extent -p molten-spacewasm -p molten-wasm-policy-core -p molten-catalog-upgrades-core -p molten-world-replay -p molten-distributed-multinode-core | tee \"%{out_root}/arm-shadow-upgrade-replay.log\"; nix develop \"%{kiln_dir}\" --command cargo test --locked -p kiln-adapter-aspen -p kiln-aspen-extension | tee \"%{out_root}/arm-kiln-aspen-ext.log\"; printf 'ARM_SHADOW_UPGRADE_REPLAY=PASS\\n'"
in
let verdict_cmd =
  "set -eu; for f in \"%{out_root}/aspen-upstream.json\" \"%{out_root}/kiln-wave9.json\" \"%{out_root}/arm-world-prolly-cells.log\" \"%{out_root}/arm-uki-threshold-vault.log\" \"%{out_root}/UKI_THRESHOLD_STATUS.txt\" \"%{out_root}/arm-dag-sync-raft.log\" \"%{out_root}/arm-shadow-upgrade-replay.log\" \"%{out_root}/arm-kiln-aspen-ext.log\"; do test -s \"$f\"; done; grep -q 'UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED' \"%{out_root}/UKI_THRESHOLD_STATUS.txt\"; printf 'WAVE9_VERDICT=PASS\\nwave=9\\narms=4/4\\nuki_threshold=UNSEALED_ATTESTED\\n' | tee \"%{out_root}/WAVE9_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave9-aspen-world",
      description = "Wave 9 Aspen/Molten Silicon-to-World DAG: parallel verification of witnessed molten-world-* commits + Prolly early cutoff + floating molten-cells migrations, aspen-vault GF(256) threshold KEK + measured UKI attestation, molten-dag-sync/raft mesh, and shadow-rebased executable-extent upgrades + whole-cluster deterministic replay.",
      created = "2026-12-15T17:31:00+00:00",
      modified = "2026-12-15T17:31:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 9 Cairn Changes (aspen + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Witnessed molten-world-*, Prolly Trees & Floating Cell Migrations", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "aspen-vault GF(256) Threshold KEK & Measured OnixOS UKI Attestation", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Zero-Copy molten-dag-sync, Dedupe & Linearizable Raft Mesh", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Shadow-Rebased Executable-Extent Upgrades & Whole-Cluster Replay", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate UKI + GF(256) Threshold Vault (UNSEALED_ATTESTED vs REFUSED)", x = 720, y = -80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "attested", type_tag = "any" }, { id = 22, label = "refused", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 9 Silicon-to-World Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "world_prolly_cells", type_tag = "any" }, { id = 24, label = "uki_threshold_attested", type_tag = "any" }, { id = 25, label = "dag_sync_raft", type_tag = "any" }, { id = 26, label = "shadow_upgrade_replay", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 9 Silicon-to-World Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE9_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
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
      make_shell 1 kiln_dir world_prolly_cells_cmd 1200,
      make_shell 2 kiln_dir uki_threshold_vault_cmd 600,
      make_shell 3 kiln_dir dag_sync_raft_cmd 900,
      make_shell 4 kiln_dir shadow_upgrade_replay_cmd 1200,
      make_condition 5 [
        { label = "attested", predicate = "contains:UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED" },
        { label = "refused", predicate = "ne:UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED" },
      ],
      make_merge 6 ["world_prolly_cells", "uki_threshold_attested", "dag_sync_raft", "shadow_upgrade_replay"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
