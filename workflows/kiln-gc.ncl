# Typed Lattice 20-node DAG for Kiln repository garbage collection, isolated
# per-run context handoff, verifier immutability snapshots, baseline score after
# audit, mechanical pre-pass, bounded cleanup agents, hostile comment review,
# strict score gating, cross-vendor audit, and fail-closed termination.
#
# Validate with:
#   nickel typecheck workflows/kiln-gc.ncl
#   nickel export workflows/kiln-gc.ncl >/dev/null
#   lattice import workflows/kiln-gc.ncl
#   lattice authority inspect kiln-gc
#
# Run with:
#   lattice run --allow-local-effects kiln-gc
#
# Stages:
#   Node 0  : Preflight (private mktemp RUN_DIR, unique RUN_ID, verifier snapshot + SHA-256, jj baseline rev, decision log start, kiln doctor status)
#   Nodes 1..4 (parallel read-only audit fan-out):
#     1: Worktree scan (`onix-worktree-gc scan --json`)
#     2: Vein scan (`vein --json` + `--extract` dry-run, fail on non-zero)
#     3: Hygiene audit (`cargo check` log, production `#[allow(`/`#[expect(`, god files >1500 LOC)
#     4: Conformance baseline (`cargo test --locked -p kiln-conformance`)
#   Node 5  : Merge(collect) all 4 audit arms
#   Node 6  : Baseline `kiln-gc-score` (with `--vein-bin` & `--cargo-log`) + Mechanical pre-pass (`onix-worktree-gc --apply` + vein plan count)
#   Node 7  : Agent (`pi`, `prompts/gc-vein-dedup.md`): Vein seam extraction & dedup
#   Node 8  : Merge(collect) trusted context + Vein agent summary
#   Node 9  : Agent (`pi`, `prompts/gc-dead-code-cleanup.md`): Dead-code, suppression & hygiene cleanup
#   Node 10 : Merge(collect) trusted context + Cleanup agent summary
#   Node 11 : Relay trusted context & exact BASELINE_REV..@ diff scope for Comment Sicko
#   Node 12 : Subworkflow (`kiln-comment-sicko`): hostile read-only comment & suppression check
#   Node 13 : Merge(collect) trusted context + Comment Sicko verdict
#   Node 14 : Post-GC verify, verifier SHA-256 check, strict score gate (`--allow-no-op` only on empty diff), and evidence manifest for Cross-Audit
#   Node 15 : Subworkflow (`kiln-cross-audit`): cross-vendor audit via `gpt-6.2-astra` / `underclass`
#   Node 16 : Merge(collect) trusted context + Cross-Vendor audit verdict
#   Node 17 : Enforce positive PASS from every mandatory gate & emit single-line `GC_VERDICT=PASS|FAIL`
#   Node 18 : Condition (`GC_VERDICT=PASS` vs `GC_VERDICT=FAIL`)
#   Node 19 : Terminal failure node on `fail` branch (`exit 1`)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let vein_dir = "/home/brittonr/git/OnixResearch/vein" in
let make_shell = S.make_shell_in_dir in
let make_agent = fun id dir prompt_file => S.make_agent id dir prompt_file "workspace-write-no-push" in
let make_merge = S.make_merge in
let make_subworkflow = S.make_subworkflow in
let make_condition = fun id => S.make_verdict_condition id "GC_VERDICT" in
let preflight_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-preflight --repo \"%{kiln_dir}\"" in
let worktree_scan_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-audit-worktree --repo \"%{kiln_dir}\"" in
let vein_scan_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-audit-vein --repo \"%{kiln_dir}\" --vein-dir \"%{vein_dir}\"" in
let hygiene_audit_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-audit-hygiene --repo \"%{kiln_dir}\"" in
let conformance_baseline_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-audit-conformance --repo \"%{kiln_dir}\"" in
let mechanical_prepass_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-mechanical-prepass --repo \"%{kiln_dir}\"" in
let relay_comment_sicko_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-snapshot-diff --repo \"%{kiln_dir}\"" in
let post_gc_verify_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-post-verify --repo \"%{kiln_dir}\" --vein-dir \"%{vein_dir}\"" in
let verdict_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" gc-verdict --repo \"%{kiln_dir}\"" in
let fail_terminal_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" fail --label GC_WORKFLOW_FAILED" in
(
  {
    meta = {
      name = "kiln-gc",
      description = "Kiln GC & codebase hygiene DAG: private per-run context, verifier SHA-256 snapshot, 4 parallel read-only audit arms, baseline score + mechanical pre-pass, Vein dedup and dead-code cleanup agents, hostile comment-sicko subworkflow, verifier integrity + strict score gate, cross-vendor audit subworkflow, and fail-closed PASS/FAIL termination.",
      created = "2026-12-06T22:25:00+00:00",
      modified = "2026-12-06T23:05:00+00:00",
    },
    nodes = [
      { id = 0, label = "GC Preflight, Verifier Snapshot & Decision Log", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Worktree & Repo Hygiene Scan (onix-worktree-gc)", x = 340, y = -270, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Vein Structural Duplication & Seam Scan", x = 340, y = -90, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Hygiene Audit (Suppressions, God Files, Dead Code)", x = 340, y = 90, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Conformance & Repo-Invariants Baseline", x = 340, y = 270, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Collect All 4 GC Audit Arms", x = 700, y = 0, input_ports = [{ id = 20, label = "worktree_gc", type_tag = "any" }, { id = 21, label = "vein_scan", type_tag = "any" }, { id = 22, label = "hygiene_audit", type_tag = "any" }, { id = 23, label = "conformance_baseline", type_tag = "any" }], output_ports = [{ id = 24, label = "merged", type_tag = "any" }] },
      { id = 6, label = "Baseline Score & Mechanical Pre-Pass", x = 1040, y = 0, input_ports = [{ id = 25, label = "stdin", type_tag = "string" }], output_ports = [{ id = 26, label = "stdout", type_tag = "string" }, { id = 27, label = "stderr", type_tag = "string" }, { id = 28, label = "exit", type_tag = "exitcode" }] },
      { id = 7, label = "Agent: Vein Seam Extraction & Structural Dedup", x = 1380, y = -90, input_ports = [{ id = 29, label = "prompt", type_tag = "string" }, { id = 30, label = "image", type_tag = "image" }, { id = 31, label = "json", type_tag = "json" }], output_ports = [{ id = 32, label = "text", type_tag = "string" }, { id = 33, label = "json", type_tag = "json" }, { id = 34, label = "image", type_tag = "image" }, { id = 35, label = "artifact", type_tag = "bytes" }, { id = 36, label = "metadata", type_tag = "json" }] },
      { id = 8, label = "Combine Trusted Context & Vein Agent", x = 1720, y = 0, input_ports = [{ id = 37, label = "trusted_context", type_tag = "any" }, { id = 38, label = "vein_agent", type_tag = "any" }], output_ports = [{ id = 39, label = "merged", type_tag = "any" }] },
      { id = 9, label = "Agent: Dead-Code, Suppression & Hygiene Cleanup", x = 2060, y = -90, input_ports = [{ id = 40, label = "prompt", type_tag = "string" }, { id = 41, label = "image", type_tag = "image" }, { id = 42, label = "json", type_tag = "json" }], output_ports = [{ id = 43, label = "text", type_tag = "string" }, { id = 44, label = "json", type_tag = "json" }, { id = 45, label = "image", type_tag = "image" }, { id = 46, label = "artifact", type_tag = "bytes" }, { id = 47, label = "metadata", type_tag = "json" }] },
      { id = 10, label = "Combine Trusted Context & Cleanup Agent", x = 2400, y = 0, input_ports = [{ id = 48, label = "trusted_context", type_tag = "any" }, { id = 49, label = "cleanup_agent", type_tag = "any" }], output_ports = [{ id = 50, label = "merged", type_tag = "any" }] },
      { id = 11, label = "Relay Trusted Context & Post-Agent Scope", x = 2740, y = 0, input_ports = [{ id = 51, label = "stdin", type_tag = "string" }], output_ports = [{ id = 52, label = "stdout", type_tag = "string" }, { id = 53, label = "stderr", type_tag = "string" }, { id = 54, label = "exit", type_tag = "exitcode" }] },
      { id = 12, label = "Subworkflow: Comment Sicko Review", x = 3080, y = -90, input_ports = [{ id = 55, label = "input", type_tag = "any" }], output_ports = [{ id = 56, label = "result", type_tag = "any" }] },
      { id = 13, label = "Combine Trusted Context & Comment Sicko Verdict", x = 3420, y = 0, input_ports = [{ id = 57, label = "trusted_context", type_tag = "any" }, { id = 58, label = "comment_sicko", type_tag = "any" }], output_ports = [{ id = 59, label = "merged", type_tag = "any" }] },
      { id = 14, label = "Post-GC Verify, Verifier Check & Strict Score Gate", x = 3760, y = 0, input_ports = [{ id = 60, label = "stdin", type_tag = "string" }], output_ports = [{ id = 61, label = "stdout", type_tag = "string" }, { id = 62, label = "stderr", type_tag = "string" }, { id = 63, label = "exit", type_tag = "exitcode" }] },
      { id = 15, label = "Subworkflow: Cross-Vendor Audit (gpt-6.2-astra)", x = 4100, y = -90, input_ports = [{ id = 64, label = "input", type_tag = "any" }], output_ports = [{ id = 65, label = "result", type_tag = "any" }] },
      { id = 16, label = "Combine Trusted Context & Cross-Audit Verdict", x = 4440, y = 0, input_ports = [{ id = 66, label = "trusted_context", type_tag = "any" }, { id = 67, label = "cross_audit", type_tag = "any" }], output_ports = [{ id = 68, label = "merged", type_tag = "any" }] },
      { id = 17, label = "Enforce Gates & Emit GC_VERDICT", x = 4780, y = 0, input_ports = [{ id = 69, label = "stdin", type_tag = "string" }], output_ports = [{ id = 70, label = "stdout", type_tag = "string" }, { id = 71, label = "stderr", type_tag = "string" }, { id = 72, label = "exit", type_tag = "exitcode" }] },
      { id = 18, label = "Gate GC Verdict (GC_VERDICT=PASS vs FAIL)", x = 5120, y = 0, input_ports = [{ id = 73, label = "value", type_tag = "any" }], output_ports = [{ id = 74, label = "pass", type_tag = "any" }, { id = 75, label = "fail", type_tag = "any" }] },
      { id = 19, label = "Fail GC Workflow (Exit 1)", x = 5460, y = 120, input_ports = [{ id = 76, label = "stdin", type_tag = "string" }], output_ports = [{ id = 77, label = "stdout", type_tag = "string" }, { id = 78, label = "stderr", type_tag = "string" }, { id = 79, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 20 },
      { source = 9, target = 21 },
      { source = 13, target = 22 },
      { source = 17, target = 23 },
      { source = 24, target = 25 },
      { source = 26, target = 29 },
      { source = 26, target = 37 },
      { source = 32, target = 38 },
      { source = 39, target = 40 },
      { source = 26, target = 48 },
      { source = 43, target = 49 },
      { source = 50, target = 51 },
      { source = 52, target = 55 },
      { source = 52, target = 57 },
      { source = 56, target = 58 },
      { source = 59, target = 60 },
      { source = 61, target = 64 },
      { source = 61, target = 66 },
      { source = 65, target = 67 },
      { source = 68, target = 69 },
      { source = 70, target = 73 },
      { source = 75, target = 76 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 120 false,
      make_shell 1 kiln_dir worktree_scan_cmd 120 true,
      make_shell 2 kiln_dir vein_scan_cmd 300 true,
      make_shell 3 kiln_dir hygiene_audit_cmd 300 true,
      make_shell 4 kiln_dir conformance_baseline_cmd 300 true,
      make_merge 5 ["worktree_gc", "vein_scan", "hygiene_audit", "conformance_baseline"],
      make_shell 6 kiln_dir mechanical_prepass_cmd 180 true,
      make_agent 7 kiln_dir "prompts/gc-vein-dedup.md",
      make_merge 8 ["trusted_context", "vein_agent"],
      make_agent 9 kiln_dir "prompts/gc-dead-code-cleanup.md",
      make_merge 10 ["trusted_context", "cleanup_agent"],
      make_shell 11 kiln_dir relay_comment_sicko_cmd 60 true,
      make_subworkflow 12 "kiln-comment-sicko",
      make_merge 13 ["trusted_context", "comment_sicko"],
      make_shell 14 kiln_dir post_gc_verify_cmd 360 true,
      make_subworkflow 15 "kiln-cross-audit",
      make_merge 16 ["trusted_context", "cross_audit"],
      make_shell 17 kiln_dir verdict_cmd 60 true,
      make_condition 18,
      make_shell 19 kiln_dir fail_terminal_cmd 30 false,
    ],
    triggers = [],
  }
) | Workflow
