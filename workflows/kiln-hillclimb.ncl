# Typed Lattice 6-node DAG for Kiln hillclimb deslopping:
# frozen baseline in disposable worktree -> single grounded hypothesis ->
# trusted_context merge -> trusted post-gate (verifier hashes, BASE_COMMIT diff,
# affected/workspace tests, repo_invariants >=1 passed, strict score compare) ->
# keep-or-revert enforcer (pre-validated decisions.tsv, clean operator checkout
# check, conditional promotion, strict worktree cleanup) -> KEPT/REVERTED gate.
#
# Validate with:
#   lattice import workflows/kiln-hillclimb.ncl
#   lattice authority inspect kiln-hillclimb
#
# Run with:
#   lattice run --allow-local-effects kiln-hillclimb
#
# Stages:
#   Node 0 : Baseline Freeze (owner-private RUN_DIR, trusted-tools + SHA-256,
#            disposable onix-worktree-gc worktree, decisions.tsv start, baseline)
#   Node 1 : Agent (`pi`, `prompts/gc-hillclimb-worker.md`): single hypothesis
#   Node 2 : Merge(collect) `trusted_context` + `worker_out`
#   Node 3 : Trusted Post-Gate (hashes, hypothesis, BASE_COMMIT diff, tests, score)
#   Node 4 : Keep-or-Revert Enforcer & Scoped Worktree Cleanup
#   Node 5 : Condition (`HILLCLIMB_VERDICT=KEPT` vs `REVERTED`)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let vein_dir = "/home/brittonr/git/OnixResearch/vein" in
let make_shell = S.make_shell_in_dir in
let make_agent = fun id dir prompt_file => S.make_agent id dir prompt_file "workspace-write-no-push" in
let make_merge = S.make_merge in
let make_condition = fun id => S.make_condition id [
  { label = "kept", predicate = "contains:HILLCLIMB_VERDICT=KEPT" },
  { label = "reverted", predicate = "contains:HILLCLIMB_VERDICT=REVERTED" },
] in
let baseline_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" hillclimb-init --repo \"%{kiln_dir}\" --vein-dir \"%{vein_dir}\"" in
let post_gate_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" hillclimb-post --repo \"%{kiln_dir}\"" in
let enforcer_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" hillclimb-enforce --repo \"%{kiln_dir}\"" in
(
  {
    meta = {
      name = "kiln-hillclimb",
      description = "Kiln hillclimb keep-or-revert deslopping DAG: freezes baseline and trusted verifier SHA-256 hashes inside a disposable onix-worktree-gc worktree with per-run RUN_DIR carried over trusted_context merge arms, runs one grounded hypothesis (with attack-the-premise pivot after 2 reverts), validates hashes, BASE_COMMIT diff, affected/workspace tests, explicit repo_invariants (>=1 passed), and strict kiln-gc-score delta, pre-validates decisions.tsv and clean operator checkout before promotion, removes only the allocated disposable worktree, and branches on KEPT vs REVERTED.",
      created = "2026-12-06T22:40:00+00:00",
      modified = "2026-12-06T23:05:00+00:00",
    },
    nodes = [
      { id = 0, label = "Baseline Freeze & Disposable Worktree Setup", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Agent: Single Grounded Hypothesis Edit", x = 340, y = -120, input_ports = [{ id = 4, label = "prompt", type_tag = "string" }, { id = 5, label = "image", type_tag = "image" }, { id = 6, label = "json", type_tag = "json" }], output_ports = [{ id = 7, label = "text", type_tag = "string" }, { id = 8, label = "json", type_tag = "json" }, { id = 9, label = "image", type_tag = "image" }, { id = 10, label = "artifact", type_tag = "bytes" }, { id = 11, label = "metadata", type_tag = "json" }] },
      { id = 2, label = "Merge Trusted Context & Worker Output", x = 680, y = 0, input_ports = [{ id = 12, label = "trusted_context", type_tag = "any" }, { id = 13, label = "worker_out", type_tag = "any" }], output_ports = [{ id = 14, label = "merged", type_tag = "any" }] },
      { id = 3, label = "Trusted Post-Gate (Hashes, Tests & Strict Score)", x = 1020, y = 0, input_ports = [{ id = 15, label = "stdin", type_tag = "string" }], output_ports = [{ id = 16, label = "stdout", type_tag = "string" }, { id = 17, label = "stderr", type_tag = "string" }, { id = 18, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Keep-or-Revert Enforcer & Worktree Cleanup", x = 1360, y = 0, input_ports = [{ id = 19, label = "stdin", type_tag = "string" }], output_ports = [{ id = 20, label = "stdout", type_tag = "string" }, { id = 21, label = "stderr", type_tag = "string" }, { id = 22, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Hillclimb Verdict (KEPT vs REVERTED)", x = 1700, y = 0, input_ports = [{ id = 23, label = "value", type_tag = "any" }], output_ports = [{ id = 24, label = "kept", type_tag = "any" }, { id = 25, label = "reverted", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 12 },
      { source = 7, target = 13 },
      { source = 14, target = 15 },
      { source = 16, target = 19 },
      { source = 20, target = 23 },
    ],
    configs = [
      make_shell 0 kiln_dir baseline_cmd 360 false,
      make_agent 1 kiln_dir "prompts/gc-hillclimb-worker.md",
      make_merge 2 ["trusted_context", "worker_out"],
      make_shell 3 kiln_dir post_gate_cmd 360 true,
      make_shell 4 kiln_dir enforcer_cmd 120 true,
      make_condition 5,
    ],
    triggers = [],
  }
) | Workflow
