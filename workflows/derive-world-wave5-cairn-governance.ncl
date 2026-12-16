# Typed Lattice 9-node DAG for Derive-the-World Wave 5:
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
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE5_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; CAIRN_DIR=\"$GIT_ROOT/OnixResearch/cairn\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave5\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-cairn-governance --root \"$CAIRN_DIR\" > \"$OUT_ROOT/cairn-upstream.json\"; cairn change show derive-world-cairn-governance --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave5.json\"; printf 'WAVE5_PREFLIGHT=PASS\\n'"
in
let transfer_footprints_cmd =
  "%{prelude} (cd \"$CAIRN_DIR\" && run_logged \"$OUT_ROOT/arm-transfer-footprints.log\" nix develop \"$CAIRN_DIR\" --command cargo test --locked -p cairn-core -- revision_classification concurrent_change); printf 'ARM_TRANSFER_FOOTPRINTS=PASS\\n'"
in
let consistency_refinement_cmd =
  "%{prelude} (cd \"$CAIRN_DIR\" && run_logged \"$OUT_ROOT/arm-consistency-refinement.log\" nix develop \"$CAIRN_DIR\" --command cargo test --locked -p cairn-core -- consistency refinement typed_requirement); printf 'ARM_CONSISTENCY_REFINEMENT=PASS\\n'"
in
let scoped_claim_archive_cmd =
  "%{prelude} (cd \"$CAIRN_DIR\" && run_logged \"$OUT_ROOT/arm-scoped-claim-archive.log\" nix develop \"$CAIRN_DIR\" --command cargo test --locked -p cairn-core -- scoped_claim compact); (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-cairn.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-cairn-service -p kiln-adapter-cairn); printf 'ARM_SCOPED_ARCHIVE=PASS\\n'"
in
let annotation_wasm_sync_cmd =
  "%{prelude} if (cd \"$CAIRN_DIR\" && run_logged \"$OUT_ROOT/arm-annotation-wasm-sync.log\" nix develop \"$CAIRN_DIR\" --command bash -lc 'set -euo pipefail; cargo test --locked -p cairn-core -p cairn-gate-contract --lib -- governance_fabric; cargo test --locked -p cairn-cli --bin cairn --test check_evidence_local') && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-annotation-wasm-sync.log\"; then printf 'ANNOTATION_DRIFT=CLEAN\\n' > \"$OUT_ROOT/ANNOTATION_DRIFT.txt\"; else printf 'ANNOTATION_DRIFT=DRIFT_VETO\\n' > \"$OUT_ROOT/ANNOTATION_DRIFT.txt\"; fi; cat \"$OUT_ROOT/ANNOTATION_DRIFT.txt\""
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/cairn-upstream.json\" \"$OUT_ROOT/kiln-wave5.json\" \"$OUT_ROOT/arm-transfer-footprints.log\" \"$OUT_ROOT/arm-consistency-refinement.log\" \"$OUT_ROOT/arm-scoped-claim-archive.log\" \"$OUT_ROOT/arm-kiln-cairn.log\" \"$OUT_ROOT/arm-annotation-wasm-sync.log\" \"$OUT_ROOT/ANNOTATION_DRIFT.txt\"; do test -s \"$f\"; done; grep -q 'ANNOTATION_DRIFT=CLEAN' \"$OUT_ROOT/ANNOTATION_DRIFT.txt\"; printf 'WAVE5_VERDICT=PASS\\nwave=5\\narms=4/4\\nannotation_drift=CLEAN\\n' > \"$OUT_ROOT/WAVE5_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE5_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave5-cairn-governance",
      description = "Wave 5 Cairn Formal Governance Fabric DAG: parallel verification of qualified revision-classification evidence transfer, concurrent-change-footprint non-interference, floating consistency-analysis & typed refinement proof checkers, zero-bloat Iroh-CAS scoped-claim archives, AST-migrating .qual annotation drift veto, pinned WASM cairn packs, and floating-tip cairn sync.",
      created = "2026-12-15T09:12:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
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
      make_shell 1 cairn_dir transfer_footprints_cmd 600,
      make_shell 2 cairn_dir consistency_refinement_cmd 600,
      make_shell 3 cairn_dir scoped_claim_archive_cmd 600,
      make_shell 4 cairn_dir annotation_wasm_sync_cmd 600,
      make_condition 5 [
        { label = "clean", predicate = "contains:ANNOTATION_DRIFT=CLEAN" },
        { label = "drift_veto", predicate = "contains:ANNOTATION_DRIFT=DRIFT_VETO" },
      ],
      make_merge 6 ["transfer_footprints", "consistency_refinement", "scoped_archive", "annotation_clean"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
