# Typed Lattice 6-node standalone DAG for Kiln Markdown prose cleanup (adapted
# from pstack `unslop` 33 numbered rules) plus deterministic prose lint,
# fenced code block integrity, workspace boundary verification, and non-zero
# terminal failure on FAIL.
#
# Validate with:
#   nickel typecheck workflows/kiln-unslop-prose.ncl
#   nickel export workflows/kiln-unslop-prose.ncl >/dev/null
#   lattice import workflows/kiln-unslop-prose.ncl
#
# Run with:
#   lattice run --allow-local-effects kiln-unslop-prose
#
# Stages:
#   Node 0 : Canonicalize Touched Markdown Targets (excluding workflows/prompts/*.md by default) & Snapshot Pre-Agent State + Fenced Digests
#   Node 1 : Agent (`pi`, workspace-write-no-push, `prompts/gc-prose-unslop.md`): Clean AI Prose
#   Node 2 : Merge(collect) `trusted_context` (Node 0) + `agent_output` (Node 1)
#   Node 3 : Verify Scope + Fenced Block Digests + Deterministic Prose Lint & Emit Single-Line UNSLOP_VERDICT on stdout
#   Node 4 : Condition (`pass` / `fail`)
#   Node 5 : Terminal Fail Shell on `fail` branch (exits non-zero)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let make_shell = S.make_shell_in_dir in
let make_agent = S.make_agent in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let list_targets_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" unslop-init --repo \"%{kiln_dir}\"" in
let lint_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" unslop-verify --repo \"%{kiln_dir}\"" in
let fail_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" fail --label UNSLOP_WORKFLOW_FAILED" in
(
  {
    meta = {
      name = "kiln-unslop-prose",
      description = "Standalone 6-node Markdown prose cleanup DAG adapted from pstack unslop 33 rules: canonicalize touched .md targets (excluding workflows/prompts/*.md by default) and snapshot pre-agent non-target hashes plus target fenced code digests, clean AI prose via bounded write agent, merge trusted_context and agent_output, verify workspace scope + non-truncation + fenced code block digests + deterministic prose lint, branch on PASS vs FAIL, and exit non-zero via terminal fail shell node on FAIL.",
      created = "2026-12-06T22:45:00+00:00",
      modified = "2026-12-06T23:06:00+00:00",
    },
    nodes = [
      { id = 0, label = "Canonicalize Touched Markdown Targets & Snapshot Workspace", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Agent: Unslop Markdown Prose (33 Rules)", x = 360, y = -90, input_ports = [{ id = 4, label = "prompt", type_tag = "string" }, { id = 5, label = "image", type_tag = "image" }, { id = 6, label = "json", type_tag = "json" }], output_ports = [{ id = 7, label = "text", type_tag = "string" }, { id = 8, label = "json", type_tag = "json" }, { id = 9, label = "image", type_tag = "image" }, { id = 10, label = "artifact", type_tag = "bytes" }, { id = 11, label = "metadata", type_tag = "json" }] },
      { id = 2, label = "Collect Trusted Context & Agent Output", x = 720, y = 0, input_ports = [{ id = 12, label = "trusted_context", type_tag = "any" }, { id = 13, label = "agent_output", type_tag = "any" }], output_ports = [{ id = 14, label = "merged", type_tag = "any" }] },
      { id = 3, label = "Verify Scope, Fenced Digests & Deterministic Prose Lint", x = 1080, y = 0, input_ports = [{ id = 15, label = "stdin", type_tag = "string" }], output_ports = [{ id = 16, label = "stdout", type_tag = "string" }, { id = 17, label = "stderr", type_tag = "string" }, { id = 18, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Gate Unslop Verdict (PASS vs FAIL)", x = 1440, y = 0, input_ports = [{ id = 19, label = "value", type_tag = "any" }], output_ports = [{ id = 20, label = "pass", type_tag = "any" }, { id = 21, label = "fail", type_tag = "any" }] },
      { id = 5, label = "Fail Standalone Run on UNSLOP_VERDICT=FAIL", x = 1800, y = 90, input_ports = [{ id = 22, label = "stdin", type_tag = "string" }], output_ports = [{ id = 23, label = "stdout", type_tag = "string" }, { id = 24, label = "stderr", type_tag = "string" }, { id = 25, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 12 },
      { source = 7, target = 13 },
      { source = 14, target = 15 },
      { source = 16, target = 19 },
      { source = 21, target = 22 },
    ],
    configs = [
      make_shell 0 kiln_dir list_targets_cmd 60 true,
      make_agent 1 kiln_dir "prompts/gc-prose-unslop.md" "workspace-write-no-push",
      make_merge 2 ["trusted_context", "agent_output"],
      make_shell 3 kiln_dir lint_cmd 60 true,
      make_condition 4 [
        { label = "pass", predicate = "contains:UNSLOP_VERDICT=PASS" },
        { label = "fail", predicate = "contains:UNSLOP_VERDICT=FAIL" },
      ],
      make_shell 5 kiln_dir fail_cmd 30 false,
    ],
    triggers = [],
  }
) | Workflow
