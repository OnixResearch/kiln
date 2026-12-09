# Typed Lattice 3-node callable subworkflow DAG for Kiln decision-trail
# validation and mandatory cross-vendor review via underclass (`gpt-6.2-astra`),
# adapted from pstack `show-me-your-work`.
#
# Terminal Node 2 emits ONLY the single canonical verdict line on stdout:
#   AUDIT_VERDICT=PASS | AUDIT_VERDICT=FAIL
# and writes the same line to `$RUN_DIR/kiln-cross-audit.verdict`.
#
# Validate with:
#   nickel typecheck workflows/kiln-cross-audit.ncl
#   nickel export workflows/kiln-cross-audit.ncl >/dev/null
#   lattice import workflows/kiln-cross-audit.ncl
#
# Stages:
#   Node 0 : Validate `decisions.tsv` (`--require-decisions`) & Bundle Diff + Mandatory Logs (pipe_stdin = true)
#   Node 1 : Cross-Vendor Review (`gpt-6.2-astra` via `kiln-underclass-review --require-complete`)
#   Node 2 : Strictly Validate Line-1 Attribution & Final Verdict Line on stdout (terminal)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let make_shell = S.make_shell_in_dir in
let bundle_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" cross-audit-bundle --repo \"%{kiln_dir}\"" in
let review_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" cross-audit-review" in
let verdict_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" cross-audit-verify --repo \"%{kiln_dir}\"" in
(
  {
    meta = {
      name = "kiln-cross-audit",
      description = "Callable 3-node decision-trail and mandatory cross-vendor audit subworkflow: enforce strict TRUSTED_TOOLS_DIR and EVIDENCE_MANIFEST, validate decisions.tsv with --require-decisions, bundle exact diff (DIFF_FILE or FROM_REV..TO_REV or TARGET_REV) and mandatory current-run logs with explicit omissions, invoke gpt-6.2-astra via kiln-underclass-review --require-complete, and strictly verify exact line-1 attribution and final verdict line on stdout.",
      created = "2026-12-06T22:45:00+00:00",
      modified = "2026-12-06T23:06:00+00:00",
    },
    nodes = [
      { id = 0, label = "Validate Decision Trail & Bundle Diff + Mandatory Logs", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Cross-Vendor Review (gpt-6.2-astra via underclass)", x = 360, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Verify Exact Attribution & Emit Audit Verdict", x = 720, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
    ],
    configs = [
      make_shell 0 kiln_dir bundle_cmd 120 true,
      make_shell 1 kiln_dir review_cmd 300 true,
      make_shell 2 kiln_dir verdict_cmd 60 true,
    ],
    triggers = [],
  }
) | Workflow
