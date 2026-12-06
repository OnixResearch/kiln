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
let make_subworkflow = fun id name => {
  node_id = id, kind = "subworkflow", runtime_kind = "subworkflow", runtime_key = "default",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = "", cwd = [], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "", file_path = "", file_content = [], overwrite = false, allowed_roots = [],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "", agent_prompt = "", agent_prompt_file = [], agent_output_mode = "",
  agent_model_hint = [], agent_tool_policy = "", agent_context_refs = [], agent_cwd = [], agent_session = [],
  condition_branches = [], merge_policy = "", merge_required_inputs = [],
  subworkflow_name = name,
  subworkflow_input_mappings = [{ parent_input = "input", child_input = "stdin" }],
  subworkflow_output_mappings = [{ child_output = "stdout", parent_output = "result" }],
  approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let make_condition = fun id => {
  node_id = id, kind = "condition", runtime_kind = "condition", runtime_key = "default",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = "", cwd = [], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "", file_path = "", file_content = [], overwrite = false, allowed_roots = [],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "", agent_prompt = "", agent_prompt_file = [], agent_output_mode = "",
  agent_model_hint = [], agent_tool_policy = "", agent_context_refs = [], agent_cwd = [], agent_session = [],
  condition_branches = [
    { label = "pass", predicate = "contains:SLICE_VERDICT=PASS" },
    { label = "fail", predicate = "contains:SLICE_VERDICT=FAIL" },
  ],
  merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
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
