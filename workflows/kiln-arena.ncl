# Typed Lattice 12-node DAG for Kiln multi-model arena deslopping:
# Frame (external ARENA_RUBRIC_FILE isolation + trusted-tools SHA-256 + 3
# isolated worktrees) -> 3 parallel candidate agents -> trusted_context merge ->
# trusted BASE_COMMIT diff extraction, independent per-candidate tests + score
# delta, strict cross-vendor judge & graft provisioner -> condition routing
# WINNER=NONE around graft agent -> graft agent in disposable worktree ->
# trusted_context merge -> verify graft + winner binding + clean promotion +
# strict worktree cleanup -> PASS/FAIL gate.
#
# Validate with:
#   lattice import workflows/kiln-arena.ncl
#   lattice authority inspect kiln-arena
#
# Run with:
#   ARENA_RUBRIC_FILE=/path/to/external-rubric.md lattice run --allow-local-effects kiln-arena
#
# Stages:
#   Node 0  : Frame (owner-private RUN_DIR, external ARENA_RUBRIC_FILE in judge-only/,
#             trusted-tools + SHA-256, baseline before.json, 3 verified worktrees)
#   Nodes 1..3 (parallel candidate agents, `pi`, `prompts/gc-arena-candidate.md`):
#     1: claude-opus-5-5-high
#     2: gemini-4-neon-high
#     3: gpt-6.2-astra
#   Node 4  : Merge(collect) `trusted_context` + all 3 candidates
#   Node 5  : Trusted Diff Exporter, Per-Candidate Tests + Score Delta, Strict Judge &
#             Disposable Graft Worktree Provisioner
#   Node 6  : Condition (`ARENA_JUDGE_ROUTE=GRAFT` vs `SKIP_GRAFT`)
#   Node 7  : Agent (`pi`, `prompts/gc-arena-graft.md`): graft in disposable worktree
#   Node 8  : Merge(collect) `trusted_context` + `graft_out`
#   Node 9  : Verify Graft & Winner Binding, Clean Promotion & Scoped Cleanup
#   Node 10 : Condition (`ARENA_VERDICT=PASS` vs `FAIL`)
#   Node 11 : Emit `ARENA_VERDICT=FAIL` on `SKIP_GRAFT` branch
let Port = { id | Number, label | String, type_tag | String } in
let Node = { id | Number, label | String, x | Number, y | Number, input_ports | Array Port, output_ports | Array Port } in
let Edge = { source | Number, target | Number } in
let EnvVar = { key | String, value | String } in
let SecretEnvVar = { name | String, provider | String, key | String, field | Array String, value | optional | Dyn } in
let ConditionBranch = { label | String, predicate | String } in
let SubworkflowInputMapping = { parent_input | String, child_input | String } in
let SubworkflowOutputMapping = { child_output | String, parent_output | String } in
let ApprovalAuthority = { profile | String, local_actors | Array String, accepted_abilities | Array String, prohibit_self_approval | Bool, delegated_policy_reference | Dyn } in
let ApprovalExpiry = { decision_ttl_millis | Number, resume_ttl_millis | Number, approval_must_be_fresh_at_resume | Bool, clock_source | String } in
let ApprovalReason = { required | Bool, identity_bound | Bool, max_bytes | Number } in
let ApprovalResumeValue = { name | String, type_tag | String } in
let ApprovalResume = { values | Array ApprovalResumeValue, credential_bindings | Array String } in
let ApprovalTerminal = { on_rejection | String, on_expiry | String } in
let ApprovalNodeConfig = { gate_id | String, safe_summary | String, selected_input_ports | Array String, required_artifacts | Array String, authority | ApprovalAuthority, expiry | ApprovalExpiry, reason | ApprovalReason, resume | ApprovalResume, terminal | ApprovalTerminal, required_non_claims | Array String } in
let NodeConfig = { node_id | Number, kind | String, runtime_kind | String, runtime_key | String, effect_policy | String, cache_policy | String, retry_policy | String, artifact_policy | String, command | String, cwd | Array String, env | Array EnvVar, secret_env | Array SecretEnvVar, http_method | String, url | String, headers | Array EnvVar, body | Array String, file_operation | String, file_path | String, file_content | Array String, overwrite | Bool, allowed_roots | Array String, image_path | String, image_allowed_roots | Array String, image_max_bytes | Number, agent_target | String, agent_prompt | String, agent_prompt_file | Array String, agent_output_mode | String, agent_model_hint | Array String, agent_tool_policy | String, agent_context_refs | Array String, agent_cwd | Array String, agent_session | Array String, condition_branches | Array ConditionBranch | default = [], merge_policy | String | default = "", merge_required_inputs | Array String | default = [], subworkflow_name | String | default = "", subworkflow_input_mappings | Array SubworkflowInputMapping | default = [], subworkflow_output_mappings | Array SubworkflowOutputMapping | default = [], approval | Array ApprovalNodeConfig | default = [], timeout_secs | Number, pipe_stdin | Bool } in
let TriggerInputBinding = { input_label | String, source_kind | String, source_name | String, type_tag | String, required | Bool } in
let Trigger = { id | String, workflow_name | String, enabled | Bool, kind | String, webhook_method | String, webhook_path | String, webhook_content_types | Array String, auth_kind | String, auth_provider | String, auth_key | String, auth_field | Array String, auth_header | String, schedule_interval_secs | Number, schedule_next_run_epoch_ms | Number, schedule_missed_run_policy | String, input_bindings | Array TriggerInputBinding, overlap_policy | String, idempotency_policy | String, idempotency_json_pointer | String } in
let Meta = { name | String, description | String, created | String, modified | String } in
let Workflow = { meta | Meta, nodes | Array Node, edges | Array Edge, configs | Array NodeConfig, triggers | Array Trigger } in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let vein_dir = "/home/brittonr/git/OnixResearch/vein" in
let make_shell = fun id dir cmd timeout pipe => {
  node_id = id, kind = "shell", runtime_kind = "shell", runtime_key = "default",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = cmd, cwd = [dir], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "", file_path = "", file_content = [], overwrite = false, allowed_roots = [],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "", agent_prompt = "", agent_prompt_file = [], agent_output_mode = "",
  agent_model_hint = [], agent_tool_policy = "", agent_context_refs = [], agent_cwd = [], agent_session = [],
  condition_branches = [], merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = timeout, pipe_stdin = pipe,
} in
let make_agent = fun id dir prompt_file model_hint context_refs session => {
  node_id = id, kind = "agent", runtime_kind = "agent", runtime_key = "pi",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = "", cwd = [], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "", file_path = "", file_content = [], overwrite = false, allowed_roots = [],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "pi", agent_prompt = "", agent_prompt_file = [prompt_file], agent_output_mode = "text",
  agent_model_hint = model_hint, agent_tool_policy = "workspace-write-no-push", agent_context_refs = context_refs, agent_cwd = [dir], agent_session = session,
  condition_branches = [], merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let make_merge = fun id req_inputs => {
  node_id = id, kind = "merge", runtime_kind = "merge", runtime_key = "default",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = "", cwd = [], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "", file_path = "", file_content = [], overwrite = false, allowed_roots = [],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "", agent_prompt = "", agent_prompt_file = [], agent_output_mode = "",
  agent_model_hint = [], agent_tool_policy = "", agent_context_refs = [], agent_cwd = [], agent_session = [],
  condition_branches = [], merge_policy = "collect", merge_required_inputs = req_inputs,
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let make_condition = fun id branches => {
  node_id = id, kind = "condition", runtime_kind = "condition", runtime_key = "default",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = "", cwd = [], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "", file_path = "", file_content = [], overwrite = false, allowed_roots = [],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "", agent_prompt = "", agent_prompt_file = [], agent_output_mode = "",
  agent_model_hint = [], agent_tool_policy = "", agent_context_refs = [], agent_cwd = [], agent_session = [],
  condition_branches = branches,
  merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let frame_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" arena-frame --repo \"%{kiln_dir}\" --vein-dir \"%{vein_dir}\"" in
let judge_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" arena-judge --repo \"%{kiln_dir}\"" in
let verify_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" arena-verify --repo \"%{kiln_dir}\"" in
let skip_fail_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" fail --stdout ARENA_VERDICT=FAIL --label ARENA_WORKFLOW_FAILED" in
let fail_terminal_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" fail --label ARENA_WORKFLOW_FAILED" in
(
  {
    meta = {
      name = "kiln-arena",
      description = "Kiln multi-model arena DAG: isolates external operator ARENA_RUBRIC_FILE in owner-private judge-only storage with RUN_DIR passed strictly over trusted_context merge arms, snapshots trusted verifier SHA-256 hashes, provisions 3 verified BASE_COMMIT candidate worktrees, fans out to claude-opus-5-5-high, gemini-4-neon-high, and gpt-6.2-astra, extracts trusted BASE_COMMIT diffs with independent tests and strict kiln-gc-score deltas, invokes read-only gpt-6.2-astra judge with --require-complete and --require-model-attribution plus strict per-candidate rubric scores, required sections, and winner/SHA-256 validation, pre-applies winner patch onto disposable graft worktree, routes WINNER=NONE to a non-zero fail terminal, verifies winner hunk preservation, anchored repo_invariants (>=1 passed), post-test diff SHA-256 stability, and strict score delta before clean promotion to operator checkout, surfaces worktree cleanup errors without global prune, and fails non-zero on every FAIL route.",
      created = "2026-12-06T22:40:00+00:00",
      modified = "2026-12-06T23:14:00+00:00",
    },
    nodes = [
      { id = 0, label = "Frame Task, External Rubric & 3 Isolated Worktrees", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Candidate 1 (claude-opus-5-5-high)", x = 360, y = -180, input_ports = [{ id = 4, label = "prompt", type_tag = "string" }, { id = 5, label = "image", type_tag = "image" }, { id = 6, label = "json", type_tag = "json" }], output_ports = [{ id = 7, label = "text", type_tag = "string" }, { id = 8, label = "json", type_tag = "json" }, { id = 9, label = "image", type_tag = "image" }, { id = 10, label = "artifact", type_tag = "bytes" }, { id = 11, label = "metadata", type_tag = "json" }] },
      { id = 2, label = "Candidate 2 (gemini-4-neon-high)", x = 360, y = 0, input_ports = [{ id = 12, label = "prompt", type_tag = "string" }, { id = 13, label = "image", type_tag = "image" }, { id = 14, label = "json", type_tag = "json" }], output_ports = [{ id = 15, label = "text", type_tag = "string" }, { id = 16, label = "json", type_tag = "json" }, { id = 17, label = "image", type_tag = "image" }, { id = 18, label = "artifact", type_tag = "bytes" }, { id = 19, label = "metadata", type_tag = "json" }] },
      { id = 3, label = "Candidate 3 (gpt-6.2-astra)", x = 360, y = 180, input_ports = [{ id = 20, label = "prompt", type_tag = "string" }, { id = 21, label = "image", type_tag = "image" }, { id = 22, label = "json", type_tag = "json" }], output_ports = [{ id = 23, label = "text", type_tag = "string" }, { id = 24, label = "json", type_tag = "json" }, { id = 25, label = "image", type_tag = "image" }, { id = 26, label = "artifact", type_tag = "bytes" }, { id = 27, label = "metadata", type_tag = "json" }] },
      { id = 4, label = "Collect Trusted Context & 3 Arena Candidates", x = 720, y = 0, input_ports = [{ id = 28, label = "trusted_context", type_tag = "any" }, { id = 29, label = "candidate_1", type_tag = "any" }, { id = 30, label = "candidate_2", type_tag = "any" }, { id = 31, label = "candidate_3", type_tag = "any" }], output_ports = [{ id = 32, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Trusted Export, Tests, Score Delta & Strict Judge", x = 1060, y = 0, input_ports = [{ id = 33, label = "stdin", type_tag = "string" }], output_ports = [{ id = 34, label = "stdout", type_tag = "string" }, { id = 35, label = "stderr", type_tag = "string" }, { id = 36, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Route Judge Verdict (GRAFT vs SKIP_GRAFT)", x = 1400, y = 0, input_ports = [{ id = 37, label = "value", type_tag = "any" }], output_ports = [{ id = 38, label = "graft", type_tag = "any" }, { id = 39, label = "skip", type_tag = "any" }] },
      { id = 7, label = "Agent: Graft Winning Base in Disposable Worktree", x = 1740, y = -120, input_ports = [{ id = 40, label = "prompt", type_tag = "string" }, { id = 41, label = "image", type_tag = "image" }, { id = 42, label = "json", type_tag = "json" }], output_ports = [{ id = 43, label = "text", type_tag = "string" }, { id = 44, label = "json", type_tag = "json" }, { id = 45, label = "image", type_tag = "image" }, { id = 46, label = "artifact", type_tag = "bytes" }, { id = 47, label = "metadata", type_tag = "json" }] },
      { id = 8, label = "Collect Trusted Context & Graft Output", x = 2080, y = -60, input_ports = [{ id = 48, label = "trusted_context", type_tag = "any" }, { id = 49, label = "graft_out", type_tag = "any" }], output_ports = [{ id = 50, label = "merged", type_tag = "any" }] },
      { id = 9, label = "Verify Graft, Promote & Clean Up Arena Worktrees", x = 2420, y = -60, input_ports = [{ id = 51, label = "stdin", type_tag = "string" }], output_ports = [{ id = 52, label = "stdout", type_tag = "string" }, { id = 53, label = "stderr", type_tag = "string" }, { id = 54, label = "exit", type_tag = "exitcode" }] },
      { id = 10, label = "Gate Arena Verdict (ARENA_VERDICT=PASS vs FAIL)", x = 2760, y = -60, input_ports = [{ id = 55, label = "value", type_tag = "any" }], output_ports = [{ id = 56, label = "pass", type_tag = "any" }, { id = 57, label = "fail", type_tag = "any" }] },
      { id = 11, label = "Fail Terminal on Skipped Graft", x = 1740, y = 180, input_ports = [{ id = 58, label = "stdin", type_tag = "string" }], output_ports = [{ id = 59, label = "stdout", type_tag = "string" }, { id = 60, label = "stderr", type_tag = "string" }, { id = 61, label = "exit", type_tag = "exitcode" }] },
      { id = 12, label = "Fail Terminal (ARENA_WORKFLOW_FAILED)", x = 3100, y = 60, input_ports = [{ id = 62, label = "stdin", type_tag = "string" }], output_ports = [{ id = 63, label = "stdout", type_tag = "string" }, { id = 64, label = "stderr", type_tag = "string" }, { id = 65, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 12 },
      { source = 1, target = 20 },
      { source = 1, target = 28 },
      { source = 7, target = 29 },
      { source = 15, target = 30 },
      { source = 23, target = 31 },
      { source = 32, target = 33 },
      { source = 34, target = 37 },
      { source = 38, target = 40 },
      { source = 38, target = 48 },
      { source = 43, target = 49 },
      { source = 50, target = 51 },
      { source = 52, target = 55 },
      { source = 39, target = 58 },
      { source = 57, target = 62 },
    ],
    configs = [
      make_shell 0 kiln_dir frame_cmd 360 false,
      make_agent 1 kiln_dir "prompts/gc-arena-candidate.md" ["claude-opus-5-5-high"] ["candidate_id=1"] ["arena-candidate-1"],
      make_agent 2 kiln_dir "prompts/gc-arena-candidate.md" ["gemini-4-neon-high"] ["candidate_id=2"] ["arena-candidate-2"],
      make_agent 3 kiln_dir "prompts/gc-arena-candidate.md" ["gpt-6.2-astra"] ["candidate_id=3"] ["arena-candidate-3"],
      make_merge 4 ["trusted_context", "candidate_1", "candidate_2", "candidate_3"],
      make_shell 5 kiln_dir judge_cmd 600 true,
      make_condition 6 [
        { label = "graft", predicate = "contains:ARENA_JUDGE_ROUTE=GRAFT" },
        { label = "skip", predicate = "contains:ARENA_JUDGE_ROUTE=SKIP_GRAFT" },
      ],
      make_agent 7 kiln_dir "prompts/gc-arena-graft.md" [] ["role=arena-graft"] ["arena-graft"],
      make_merge 8 ["trusted_context", "graft_out"],
      make_shell 9 kiln_dir verify_cmd 420 true,
      make_condition 10 [
        { label = "pass", predicate = "contains:ARENA_VERDICT=PASS" },
        { label = "fail", predicate = "contains:ARENA_VERDICT=FAIL" },
      ],
      make_shell 11 kiln_dir skip_fail_cmd 30 false,
      make_shell 12 kiln_dir fail_terminal_cmd 30 false,
    ],
    triggers = [],
  }
) | Workflow
