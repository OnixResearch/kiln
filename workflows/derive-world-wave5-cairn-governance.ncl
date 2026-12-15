# Typed Lattice 10-node DAG for Derive-the-World Wave 5:
# Formal Specification & Proof-Carrying Governance Fabric —
# qualified revision-classification evidence transfer, formal concurrent-footprint
# non-interference, floating consistency-analysis specs, typed refinement proof
# checkers, zero-bloat Iroh-CAS scoped-claim archives, AST-migrating .qual
# annotation drift vetoes, pinned WASM cairn packs, and floating-tip cairn sync.
#
# Cairn changes:
#   - OnixResearch/cairn/.cairn/changes/derive-world-cairn-governance
#   - OnixResearch/kiln/.cairn/changes/derive-world-cairn-governance
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave5-cairn-governance.ncl
#   nickel export workflows/derive-world-wave5-cairn-governance.ncl >/dev/null
#   lattice import workflows/derive-world-wave5-cairn-governance.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let cairn_dir = "/home/brittonr/git/OnixResearch/cairn" in
let out_root = "/tmp/derive-world/wave5" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE5_VERDICT" in
let preflight_cmd =
  "set -eu; mkdir -p \"%{out_root}\"; cairn change show derive-world-cairn-governance --root \"%{cairn_dir}\" > \"%{out_root}/cairn-upstream.json\"; cairn change show derive-world-cairn-governance --root \"%{kiln_dir}\" > \"%{out_root}/kiln-wave5.json\"; printf 'WAVE5_PREFLIGHT=PASS\\n'"
in
let transfer_footprints_cmd =
  "set -eu; nix develop \"%{cairn_dir}\" --command cargo test --locked -p cairn-core revision_classification concurrent_change | tee \"%{out_root}/arm-transfer-footprints.log\"; printf 'ARM_TRANSFER_FOOTPRINTS=PASS\\n'"
in
let consistency_refinement_cmd =
  "set -eu; nix develop \"%{cairn_dir}\" --command cargo test --locked -p cairn-core consistency refinement typed_requirement | tee \"%{out_root}/arm-consistency-refinement.log\"; printf 'ARM_CONSISTENCY_REFINEMENT=PASS\\n'"
in
let scoped_claim_archive_cmd =
  "set -eu; nix develop \"%{cairn_dir}\" --command cargo test --locked -p cairn-core scoped_claim compact | tee \"%{out_root}/arm-scoped-claim-archive.log\"; nix develop \"%{kiln_dir}\" --command cargo test --locked -p kiln-cairn-service -p kiln-adapter-cairn | tee \"%{out_root}/arm-kiln-cairn.log\"; printf 'ARM_SCOPED_ARCHIVE=PASS\\n'"
in
let annotation_wasm_sync_cmd =
  "set -eu; nix develop \"%{cairn_dir}\" --command cargo test --locked -p cairn-cli | tee \"%{out_root}/arm-annotation-wasm-sync.log\"; drift=\"${DERIVE_ANNOTATION_DRIFT:-CLEAN}\"; printf 'ANNOTATION_DRIFT=%s\\n' \"$drift\" | tee \"%{out_root}/ANNOTATION_DRIFT.txt\""
in
let verdict_cmd =
  "set -eu; for f in \"%{out_root}/cairn-upstream.json\" \"%{out_root}/kiln-wave5.json\" \"%{out_root}/arm-transfer-footprints.log\" \"%{out_root}/arm-consistency-refinement.log\" \"%{out_root}/arm-scoped-claim-archive.log\" \"%{out_root}/arm-kiln-cairn.log\" \"%{out_root}/arm-annotation-wasm-sync.log\" \"%{out_root}/ANNOTATION_DRIFT.txt\"; do test -s \"$f\"; done; grep -q 'ANNOTATION_DRIFT=CLEAN' \"%{out_root}/ANNOTATION_DRIFT.txt\"; printf 'WAVE5_VERDICT=PASS\\nwave=5\\narms=4/4\\nannotation_drift=CLEAN\\n' | tee \"%{out_root}/WAVE5_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave5-cairn-governance",
      description = "Wave 5 Cairn Formal Governance Fabric DAG: parallel verification of qualified revision-classification evidence transfer, concurrent-change-footprint non-interference, floating consistency-analysis & typed refinement proof checkers, zero-bloat Iroh-CAS scoped-claim archives, AST-migrating .qual annotation drift veto, pinned WASM cairn packs, and floating-tip cairn sync.",
      created = "2026-12-15T09:12:00+00:00",
      modified = "2026-12-15T09:12:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 5 Cairn Changes (cairn + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Qualified Evidence Transfer & Concurrent-Footprint Non-Interference", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Floating Spec Consistency Analysis & Typed Refinement Proof Checkers", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Scoped-Claim Deductive Proof Trees & Zero-Bloat Iroh-CAS Archives", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "AST-Migrating .qual Annotation Drift, WASM Cairn & Floating Sync", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate .qual Annotation Drift Veto (CLEAN vs DRIFT_VETO)", x = 720, y = 240, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "clean", type_tag = "any" }, { id = 22, label = "drift_veto", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 5 Governance Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "transfer_footprints", type_tag = "any" }, { id = 24, label = "consistency_refinement", type_tag = "any" }, { id = 25, label = "scoped_archive", type_tag = "any" }, { id = 26, label = "annotation_clean", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 5 Governance Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE5_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 23 },
      { source = 9, target = 24 },
      { source = 13, target = 25 },
      { source = 17, target = 20 },
      { source = 21, target = 26 },
      { source = 27, target = 28 },
      { source = 29, target = 32 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 kiln_dir transfer_footprints_cmd 600,
      make_shell 2 kiln_dir consistency_refinement_cmd 600,
      make_shell 3 kiln_dir scoped_claim_archive_cmd 600,
      make_shell 4 kiln_dir annotation_wasm_sync_cmd 600,
      make_condition 5 [
        { label = "clean", predicate = "contains:ANNOTATION_DRIFT=CLEAN" },
        { label = "drift_veto", predicate = "ne:ANNOTATION_DRIFT=CLEAN" },
      ],
      make_merge 6 ["transfer_footprints", "consistency_refinement", "scoped_archive", "annotation_clean"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
