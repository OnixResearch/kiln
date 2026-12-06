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
let make_agent = fun id dir prompt_file policy => {
  node_id = id, kind = "agent", runtime_kind = "agent", runtime_key = "pi",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = "", cwd = [], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "", file_path = "", file_content = [], overwrite = false, allowed_roots = [],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "pi", agent_prompt = "", agent_prompt_file = [prompt_file], agent_output_mode = "text",
  agent_model_hint = [], agent_tool_policy = policy, agent_context_refs = [], agent_cwd = [dir], agent_session = [],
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
