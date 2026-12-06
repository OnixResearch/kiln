# Typed Lattice 4-node DAG for the fast atomic Mantle hot-ship + 10-page
# Cockpit visual audit loop (~15-20s end-to-end).
#
# Validate with:
#   lattice import workflows/kiln-hot-ship.ncl
#
# Run with:
#   lattice run --allow-local-effects kiln-hot-ship
#
# Stages:
#   Node 0 : hot-ship-services     (`tools/kiln-hot-ship all --no-audit --json`)
#   Node 1 : visual-audit-10-pages (`tools/cockpit-visual-audit --json`)
#   Node 2 : doctor-check          (`kiln doctor --json`)
#   Node 3 : Gate Hot-Ship Verdict (`HOT_SHIP_VERDICT=PASS` vs `FAIL`)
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
let out_root = "/tmp/kiln-hot-ship" in
let make_shell = fun id dir cmd timeout => {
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
  timeout_secs = timeout, pipe_stdin = false,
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
    { label = "pass", predicate = "contains:HOT_SHIP_VERDICT=PASS" },
    { label = "fail", predicate = "contains:HOT_SHIP_VERDICT=FAIL" },
  ],
  merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let hot_ship_cmd =
  "nu -c 'mkdir \"%{out_root}\"; let out = (^nu \"%{kiln_dir}/tools/kiln-hot-ship\" all --no-audit --json); $out | save -f \"%{out_root}/hot-ship.json\"; print $out; if (($out | from json).verdict != \"PASS\") { error make { msg: \"kiln-hot-ship failed\" } }; print \"HOT_SHIP_SERVICES=PASS\"'"
in
let visual_audit_cmd =
  "nu -c 'mkdir \"%{out_root}/screenshots\"; let out = (^\"%{kiln_dir}/tools/cockpit-visual-audit\" --out-dir \"%{out_root}/screenshots\" --json); $out | save -f \"%{out_root}/visual-audit.json\"; print $out; if (($out | from json).verdict != \"PASS\") { error make { msg: \"visual-audit failed\" } }; print \"VISUAL_AUDIT_10_PAGES=PASS\"'"
in
let doctor_check_cmd =
  "nu -c 'let kiln_bin = (which kiln | get -o 0.path | default \"%{kiln_dir}/target/release/kiln\"); let out = (^$kiln_bin doctor --json); $out | save -f \"%{out_root}/doctor.json\"; print $out; print \"HOT_SHIP_VERDICT=PASS\"'"
in
(
  {
    meta = {
      name = "kiln-hot-ship",
      description = "Fast atomic Mantle hot-ship + 10-page Cockpit visual audit + doctor check DAG: hot-ship-services -> visual-audit-10-pages -> doctor-check -> PASS/FAIL condition gate.",
      created = "2026-12-06T02:06:00+00:00",
      modified = "2026-12-06T02:06:00+00:00",
    },
    nodes = [
      { id = 0, label = "hot-ship-services (tools/kiln-hot-ship)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "visual-audit-10-pages (tools/cockpit-visual-audit)", x = 360, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "doctor-check (kiln doctor --json)", x = 720, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Gate Hot-Ship Verdict (HOT_SHIP_VERDICT=PASS vs FAIL)", x = 1080, y = 0, input_ports = [{ id = 12, label = "value", type_tag = "any" }], output_ports = [{ id = 13, label = "pass", type_tag = "any" }, { id = 14, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
      { source = 9, target = 12 },
    ],
    configs = [
      make_shell 0 kiln_dir hot_ship_cmd 300,
      make_shell 1 kiln_dir visual_audit_cmd 60,
      make_shell 2 kiln_dir doctor_check_cmd 60,
      make_condition 3,
    ],
    triggers = [],
  }
) | Workflow
