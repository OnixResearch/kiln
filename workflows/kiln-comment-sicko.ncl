# Typed Lattice 4-node callable subworkflow DAG for Kiln Comment Sicko review
# (adapted from pstack Comment Sicko + no-comments for Rust/Kiln).
#
# Terminal Node 3 emits ONLY the single canonical verdict line on stdout:
#   COMMENT_SICKO_VERDICT=PASS | COMMENT_SICKO_VERDICT=ACTION_REQUIRED | COMMENT_SICKO_VERDICT=FAIL
# and writes the same line to `$RUN_DIR/kiln-comment-sicko.verdict`.
#
# Validate with:
#   nickel typecheck workflows/kiln-comment-sicko.ncl
#   nickel export workflows/kiln-comment-sicko.ncl >/dev/null
#   lattice import workflows/kiln-comment-sicko.ncl
#
# Stages:
#   Node 0 : Capture Diff Scope & Suppression Scan (pipe_stdin = true)
#   Node 1 : Agent (`pi`, read-only, `prompts/gc-comment-sicko.md`): Comment Sicko Review
#   Node 2 : Merge(collect) `trusted_context` (Node 0) + `agent_output` (Node 1)
#   Node 3 : Strictly Validate Dispositions & Findings, Emit Single-Line Verdict on stdout (terminal)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let make_shell = S.make_shell_in_dir in
let make_agent = S.make_agent in
let make_merge = S.make_merge in
let scope_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" comment-sicko-init --repo \"%{kiln_dir}\"" in
let verify_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" comment-sicko-verify --repo \"%{kiln_dir}\"" in
(
  {
    meta = {
      name = "kiln-comment-sicko",
      description = "Callable 4-node read-only Rust comment and lint-suppression audit subworkflow: capture diff (DIFF_FILE, FROM_REV..TO_REV, or TARGET_REV) and suppression scan into an owner-private run dir, run read-only Comment Sicko agent against the 5-item keep list, merge trusted_context and agent_output, and strictly validate per-target dispositions and findings to emit a single-line COMMENT_SICKO_VERDICT on stdout.",
      created = "2026-12-06T22:45:00+00:00",
      modified = "2026-12-06T23:06:00+00:00",
    },
    nodes = [
      { id = 0, label = "Capture Diff Scope & Suppression Scan", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Agent: Comment Sicko Review (Read-Only)", x = 360, y = -90, input_ports = [{ id = 4, label = "prompt", type_tag = "string" }, { id = 5, label = "image", type_tag = "image" }, { id = 6, label = "json", type_tag = "json" }], output_ports = [{ id = 7, label = "text", type_tag = "string" }, { id = 8, label = "json", type_tag = "json" }, { id = 9, label = "image", type_tag = "image" }, { id = 10, label = "artifact", type_tag = "bytes" }, { id = 11, label = "metadata", type_tag = "json" }] },
      { id = 2, label = "Collect Trusted Context & Agent Report", x = 720, y = 0, input_ports = [{ id = 12, label = "trusted_context", type_tag = "any" }, { id = 13, label = "agent_output", type_tag = "any" }], output_ports = [{ id = 14, label = "merged", type_tag = "any" }] },
      { id = 3, label = "Validate Dispositions & Emit Comment Sicko Verdict", x = 1080, y = 0, input_ports = [{ id = 15, label = "stdin", type_tag = "string" }], output_ports = [{ id = 16, label = "stdout", type_tag = "string" }, { id = 17, label = "stderr", type_tag = "string" }, { id = 18, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 12 },
      { source = 7, target = 13 },
      { source = 14, target = 15 },
    ],
    configs = [
      make_shell 0 kiln_dir scope_cmd 120 true,
      make_agent 1 kiln_dir "prompts/gc-comment-sicko.md" "read-only",
      make_merge 2 ["trusted_context", "agent_output"],
      make_shell 3 kiln_dir verify_cmd 60 true,
    ],
    triggers = [],
  }
) | Workflow
