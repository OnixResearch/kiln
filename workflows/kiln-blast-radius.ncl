# Typed Lattice 4-node callable subworkflow DAG for Kiln blast-radius impact
# analysis and trusted Rung >= 4 `cargo test` execution (adapted from pstack
# `blast-radius`).
#
# Terminal Node 3 emits ONLY the single canonical verdict line on stdout:
#   BLAST_RADIUS_VERDICT=PASS | BLAST_RADIUS_VERDICT=FAIL
# and writes the same line to `$RUN_DIR/kiln-blast-radius.verdict`.
#
# Validate with:
#   nickel typecheck workflows/kiln-blast-radius.ncl
#   nickel export workflows/kiln-blast-radius.ncl >/dev/null
#   lattice import workflows/kiln-blast-radius.ncl
#
# Stages:
#   Node 0 : Capture Authoritative Diff, Affected+Reverse-Dep Crate Allowlist & High-Risk Highlights
#   Node 1 : Agent (`pi`, read-only, `prompts/gc-blast-radius.md`): Nominate Allowlisted Proof Target
#   Node 2 : Merge(collect) `trusted_context` (Node 0) + `agent_output` (Node 1)
#   Node 3 : Trusted Verifier Validates & Executes `cargo test --locked -p <crate> <filter>` (terminal)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let make_shell = S.make_shell_in_dir in
let make_agent = S.make_agent in
let make_merge = S.make_merge in
let diff_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" blast-radius-init --repo \"%{kiln_dir}\"" in
let verify_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" blast-radius-verify --repo \"%{kiln_dir}\"" in
(
  {
    meta = {
      name = "kiln-blast-radius",
      description = "Callable 4-node blast-radius impact and trusted Rung >= 4 execution subworkflow: derive authoritative diff paths and affected+reverse-dependent crate allowlist via cargo metadata, run read-only blast-radius agent to nominate PROOF_CRATE and PROOF_TEST_FILTER (or NO_RELEVANT_PROOF), merge trusted_context and agent_output, execute cargo test in terminal Node 3 verifying exit 0 and passed >= 1, and emit a single-line BLAST_RADIUS_VERDICT on stdout.",
      created = "2026-12-06T22:45:00+00:00",
      modified = "2026-12-06T23:06:00+00:00",
    },
    nodes = [
      { id = 0, label = "Capture Authoritative Diff & Affected Crate Allowlist", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Agent: Blast-Radius Analysis & Proof Nomination (Read-Only)", x = 360, y = -90, input_ports = [{ id = 4, label = "prompt", type_tag = "string" }, { id = 5, label = "image", type_tag = "image" }, { id = 6, label = "json", type_tag = "json" }], output_ports = [{ id = 7, label = "text", type_tag = "string" }, { id = 8, label = "json", type_tag = "json" }, { id = 9, label = "image", type_tag = "image" }, { id = 10, label = "artifact", type_tag = "bytes" }, { id = 11, label = "metadata", type_tag = "json" }] },
      { id = 2, label = "Collect Trusted Context & Agent Report", x = 720, y = 0, input_ports = [{ id = 12, label = "trusted_context", type_tag = "any" }, { id = 13, label = "agent_output", type_tag = "any" }], output_ports = [{ id = 14, label = "merged", type_tag = "any" }] },
      { id = 3, label = "Execute Allowlisted Cargo Test & Emit Blast-Radius Verdict", x = 1080, y = 0, input_ports = [{ id = 15, label = "stdin", type_tag = "string" }], output_ports = [{ id = 16, label = "stdout", type_tag = "string" }, { id = 17, label = "stderr", type_tag = "string" }, { id = 18, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 12 },
      { source = 7, target = 13 },
      { source = 14, target = 15 },
    ],
    configs = [
      make_shell 0 kiln_dir diff_cmd 120 true,
      make_agent 1 kiln_dir "prompts/gc-blast-radius.md" "read-only",
      make_merge 2 ["trusted_context", "agent_output"],
      make_shell 3 kiln_dir verify_cmd 300 true,
    ],
    triggers = [],
  }
) | Workflow
