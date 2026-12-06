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
