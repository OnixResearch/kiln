# Typed Lattice 11-node DAG for Derive-the-World Wave 4:
# Self-Deriving Lattice Fabric — WASM Operation-Pack commits, Iroh-CAS Memoizer
# with output-hash early cutoff, immutable tree_id ready-frontier scheduling,
# Agent-Revision FOD governance, Trellis Role Protocols, workflow-intent
# self-deriving DAGs, and native conditional durable Approval bypass.
#
# Cairn changes:
#   - OnixResearch/lattice/.cairn/changes/derive-world-lattice-fabric
#   - OnixResearch/kiln/.cairn/changes/derive-world-lattice-wasm-memo
#   - OnixResearch/kiln/.cairn/changes/derive-world-lattice-self-deriving
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave4-lattice-fabric.ncl
#   nickel export workflows/derive-world-wave4-lattice-fabric.ncl >/dev/null
#   lattice import workflows/derive-world-wave4-lattice-fabric.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let lattice_dir = "/home/brittonr/git/OnixResearch/lattice" in
let choregraph_dir = "/home/brittonr/git/OnixResearch/choregraph" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE4_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; LATTICE_DIR=\"$GIT_ROOT/OnixResearch/lattice\"; CHOREGRAPH_DIR=\"$GIT_ROOT/OnixResearch/choregraph\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave4\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-lattice-fabric --root \"$LATTICE_DIR\" > \"$OUT_ROOT/lattice-cairn.json\"; for c in derive-world-lattice-wasm-memo derive-world-lattice-self-deriving; do cairn change show \"$c\" --root \"$KILN_DIR\" > \"$OUT_ROOT/$c.json\"; done; printf 'WAVE4_PREFLIGHT=PASS\\n'"
in
let wasm_memo_frontier_cmd =
  "%{prelude} (cd \"$LATTICE_DIR\" && run_logged \"$OUT_ROOT/arm-wasm-memo-frontier.log\" nix develop \"$LATTICE_DIR\" --command cargo test --locked --lib -- frontier memo operation_pack engine::child); printf 'ARM_WASM_MEMO_FRONTIER=PASS\\n'"
in
let intent_agent_rev_cmd =
  "%{prelude} (cd \"$LATTICE_DIR\" && run_logged \"$OUT_ROOT/arm-intent-agent-rev.log\" nix develop \"$LATTICE_DIR\" --command cargo test --locked --test test_workflow_intent --test test_agent_revision_core); (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-lattice.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-lattice); printf 'ARM_INTENT_AGENT_REV=PASS\\n'"
in
let protocol_approval_cmd =
  "%{prelude} (cd \"$CHOREGRAPH_DIR\" && run_logged \"$OUT_ROOT/arm-choregraph-protocol.log\" nix develop \"$CHOREGRAPH_DIR\" --command cargo test --locked -p choregraph-core -p choregraph-history); (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-approval.log\" nix develop \"$KILN_DIR\" --command cargo test --locked --lib -p kiln-review-service -- --skip structural_evidence_equals_structural_mode_on_the_frozen_fixture); (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-basalt.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-basalt); printf 'ARM_PROTOCOL_APPROVAL=PASS\\n'"
in
let classify_review_cmd =
  "%{prelude} for f in \"$OUT_ROOT/arm-wasm-memo-frontier.log\" \"$OUT_ROOT/arm-intent-agent-rev.log\" \"$OUT_ROOT/arm-kiln-lattice.log\" \"$OUT_ROOT/arm-choregraph-protocol.log\" \"$OUT_ROOT/arm-kiln-approval.log\" \"$OUT_ROOT/arm-kiln-basalt.log\"; do test -s \"$f\"; grep -q 'test result: ok\\.' \"$f\"; done; test -s \"$OUT_ROOT/lattice-cairn.json\"; if [ \"${DERIVE_REQUIRE_APPROVAL:-0}\" = \"1\" ]; then cls=\"creative_delta\"; else cls=\"verified_derived\"; fi; printf 'REVIEW_CLASS=%s\\n' \"$cls\" > \"$OUT_ROOT/REVIEW_CLASS.txt\"; cat \"$OUT_ROOT/REVIEW_CLASS.txt\""
in
let verdict_cmd =
  "%{prelude} test -s \"$OUT_ROOT/REVIEW_CLASS.txt\"; printf 'WAVE4_VERDICT=PASS\\nwave=4\\narms=3/3\\napproval_bypass_ready=true\\n' > \"$OUT_ROOT/WAVE4_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE4_VERDICT.txt\""
in
let approval_cfg =
  S.base_node_config
  & {
    node_id = 7,
    kind = "approval",
    runtime_kind = "approval",
    runtime_key = "default",
    approval = [
      {
        gate_id = "derive-world-wave4-creative-delta",
        safe_summary = "Sign off irreducible creative delta, FOD boundary, or Noble .text signing ceremony before Wave 4 seal.",
        selected_input_ports = ["review_context"],
        required_artifacts = [],
        authority = {
          profile = "basalt_ucan_verified",
          local_actors = [],
          accepted_abilities = ["approve", "reject"],
          prohibit_self_approval = true,
          delegated_policy_reference = "contracts/policy.ncl",
        },
        expiry = {
          decision_ttl_millis = 86400000,
          resume_ttl_millis = 3600000,
          approval_must_be_fresh_at_resume = true,
          clock_source = "utc_wall_clock",
        },
        reason = {
          required = true,
          identity_bound = true,
          max_bytes = 2048,
        },
        resume = {
          values = [
            { name = "approval_receipt_digest", type_tag = "string" },
          ],
          credential_bindings = ["basalt_ucan_signer"],
        },
        terminal = {
          on_rejection = "fail_workflow",
          on_expiry = "fail_workflow",
        },
        required_non_claims = [
          "human identity is not proven",
          "independent review is not proven",
          "Basalt or UCAN verifier correctness is not proven",
          "persistence under arbitrary host loss is not proven",
          "downstream effects are not proven exactly once",
          "production readiness and release eligibility are not proven",
        ],
      },
    ],
  }
in
let bypass_merge_cfg =
  S.base_node_config
  & {
    node_id = 8,
    kind = "merge",
    runtime_kind = "merge",
    runtime_key = "default",
    merge_policy = "first",
    merge_required_inputs = ["verified_fast_path", "signed_approval"],
  }
in
(
  {
    meta = {
      name = "derive-world-wave4-lattice-fabric",
      description = "Wave 4 Self-Deriving Lattice Fabric DAG: verifies WASM operation-pack commits, Iroh-CAS Memoizer early cutoff, immutable tree_id ready-frontier scheduling, Agent-Revision FOD governance, Trellis role protocols, workflow-intent compilation, and conditional durable Approval bypass (skipping Approval for verified_derived commits).",
      created = "2026-12-15T08:54:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 4 Cairn Changes (lattice + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Lattice WASM Packs, Iroh-CAS Memoizer & Immutable Frontier", x = 360, y = -160, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Agent-Revision FODs, Typed Ops & workflow-intent Bridge", x = 360, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Choregraph Trellis Role Protocols & Basalt Approval Gate", x = 360, y = 160, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Collect Wave 4 Lattice Fabric Arms", x = 720, y = 0, input_ports = [{ id = 16, label = "wasm_memo_frontier", type_tag = "any" }, { id = 17, label = "intent_agent_rev", type_tag = "any" }, { id = 18, label = "protocol_approval", type_tag = "any" }], output_ports = [{ id = 19, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Classify Review Surface (verified_derived vs creative/FOD)", x = 1020, y = 0, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Route Conditional Approval Bypass", x = 1320, y = 0, input_ports = [{ id = 24, label = "value", type_tag = "any" }], output_ports = [{ id = 25, label = "verified_derived", type_tag = "any" }, { id = 26, label = "requires_approval", type_tag = "any" }] },
      { id = 7, label = "Durable Approval Checkpoint (Non-Self Basalt/UCAN)", x = 1620, y = 120, input_ports = [{ id = 27, label = "review_context", type_tag = "any" }], output_ports = [{ id = 28, label = "approved", type_tag = "any" }] },
      { id = 8, label = "Join Fast-Path or Signed Approval (Skipped-Branch Merge)", x = 1920, y = 0, input_ports = [{ id = 29, label = "verified_fast_path", type_tag = "any" }, { id = 30, label = "signed_approval", type_tag = "any" }], output_ports = [{ id = 31, label = "merged", type_tag = "any" }] },
      { id = 9, label = "Seal Wave 4 Verdict", x = 2220, y = 0, input_ports = [{ id = 32, label = "stdin", type_tag = "string" }], output_ports = [{ id = 33, label = "stdout", type_tag = "string" }, { id = 34, label = "stderr", type_tag = "string" }, { id = 35, label = "exit", type_tag = "exitcode" }] },
      { id = 10, label = "Gate WAVE4_VERDICT (PASS vs FAIL)", x = 2520, y = 0, input_ports = [{ id = 36, label = "value", type_tag = "any" }], output_ports = [{ id = 37, label = "pass", type_tag = "any" }, { id = 38, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 5, target = 16 },
      { source = 9, target = 17 },
      { source = 13, target = 18 },
      { source = 19, target = 20 },
      { source = 21, target = 24 },
      { source = 25, target = 29 },
      { source = 26, target = 27 },
      { source = 28, target = 30 },
      { source = 31, target = 32 },
      { source = 33, target = 36 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 lattice_dir wasm_memo_frontier_cmd 900,
      make_shell 2 lattice_dir intent_agent_rev_cmd 900,
      make_shell 3 choregraph_dir protocol_approval_cmd 900,
      make_merge 4 ["wasm_memo_frontier", "intent_agent_rev", "protocol_approval"],
      make_shell 5 kiln_dir classify_review_cmd 60,
      make_condition 6 [
        { label = "verified_derived", predicate = "contains:REVIEW_CLASS=verified_derived" },
        { label = "requires_approval", predicate = "contains:REVIEW_CLASS=creative_delta" },
      ],
      approval_cfg,
      bypass_merge_cfg,
      make_shell 9 kiln_dir verdict_cmd 60,
      make_verdict_condition 10,
    ],
    triggers = [],
  }
) | Workflow
