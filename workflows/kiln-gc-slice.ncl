# Typed Lattice 8-node DAG for fast (~60s) post-merge / pre-ship scoped GC
# checks on a single explicit revision in OnixResearch/kiln.
#
# Validate with:
#   nickel typecheck workflows/kiln-gc-slice.ncl
#   nickel export workflows/kiln-gc-slice.ncl >/dev/null
#   lattice import workflows/kiln-gc-slice.ncl
#   lattice authority inspect kiln-gc-slice
#
# Run with:
#   lattice run --allow-local-effects kiln-gc-slice
#
# Stages:
#   Node 0 : Preflight & Single Revision Scope (private mktemp RUN_DIR, explicit TARGET_REV, scope manifest, scoped score)
#   Nodes 1..3 (parallel, all fed identical RUN_DIR/TARGET_REV/SCOPE_FILES/DIFF_FILE on stdin):
#     1: Scoped Vein scan on touched crates
#     2: Subworkflow (`kiln-comment-sicko`)
#     3: Subworkflow (`kiln-blast-radius`)
#   Node 4 : Merge(collect) all 3 slice arms
#   Node 5 : Affected-slice `cargo test --locked` + enforce positive PASS from all mandatory children & Vein schema -> single-line `SLICE_VERDICT=PASS|FAIL`
#   Node 6 : Condition (`SLICE_VERDICT=PASS` vs `SLICE_VERDICT=FAIL`)
#   Node 7 : Terminal failure node on `fail` branch (`exit 1`)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let vein_dir = "/home/brittonr/git/OnixResearch/vein" in
let make_shell = S.make_shell_in_dir in
let make_merge = S.make_merge in
let make_subworkflow = S.make_subworkflow in
let make_condition = fun id => S.make_verdict_condition id "SLICE_VERDICT" in
let preflight_scope_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" slice-init --repo \"%{kiln_dir}\" --vein-dir \"%{vein_dir}\"" in
let scoped_vein_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" slice-vein --repo \"%{kiln_dir}\" --vein-dir \"%{vein_dir}\"" in
let slice_verify_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" slice-verify --repo \"%{kiln_dir}\"" in
let fail_terminal_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" fail --label SLICE_WORKFLOW_FAILED" in
(
  {
    meta = {
      name = "kiln-gc-slice",
      description = "Fast post-merge and pre-ship scoped GC workflow for OnixResearch/kiln: private per-run directory, single explicit TARGET_REV manifest and scoped score, parallel scoped Vein scan + comment-sicko + blast-radius subworkflows, affected-crate cargo test verification, and fail-closed PASS/FAIL termination.",
      created = "2026-12-06T22:42:00+00:00",
      modified = "2026-12-06T23:05:00+00:00",
    },
    nodes = [
      { id = 0, label = "Slice Preflight, Single Revision Scope & Score", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Scoped Vein Scan (Touched Crates)", x = 340, y = -180, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Subworkflow: Comment Sicko Review", x = 340, y = 0, input_ports = [{ id = 8, label = "input", type_tag = "any" }], output_ports = [{ id = 9, label = "result", type_tag = "any" }] },
      { id = 3, label = "Subworkflow: Blast Radius Proof", x = 340, y = 180, input_ports = [{ id = 10, label = "input", type_tag = "any" }], output_ports = [{ id = 11, label = "result", type_tag = "any" }] },
      { id = 4, label = "Collect All 3 Slice Checks", x = 700, y = 0, input_ports = [{ id = 12, label = "vein_slice", type_tag = "any" }, { id = 13, label = "comment_sicko", type_tag = "any" }, { id = 14, label = "blast_radius", type_tag = "any" }], output_ports = [{ id = 15, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Affected-Slice Verify & Emit SLICE_VERDICT", x = 1040, y = 0, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Gate Slice Verdict (SLICE_VERDICT=PASS vs FAIL)", x = 1380, y = 0, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "pass", type_tag = "any" }, { id = 22, label = "fail", type_tag = "any" }] },
      { id = 7, label = "Fail Slice Workflow (Exit 1)", x = 1720, y = 120, input_ports = [{ id = 23, label = "stdin", type_tag = "string" }], output_ports = [{ id = 24, label = "stdout", type_tag = "string" }, { id = 25, label = "stderr", type_tag = "string" }, { id = 26, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 10 },
      { source = 5, target = 12 },
      { source = 9, target = 13 },
      { source = 11, target = 14 },
      { source = 15, target = 16 },
      { source = 17, target = 20 },
      { source = 22, target = 23 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_scope_cmd 120 false,
      make_shell 1 kiln_dir scoped_vein_cmd 180 true,
      make_subworkflow 2 "kiln-comment-sicko",
      make_subworkflow 3 "kiln-blast-radius",
      make_merge 4 ["vein_slice", "comment_sicko", "blast_radius"],
      make_shell 5 kiln_dir slice_verify_cmd 240 true,
      make_condition 6,
      make_shell 7 kiln_dir fail_terminal_cmd 30 false,
    ],
    triggers = [],
  }
) | Workflow
