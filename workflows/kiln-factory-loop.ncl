# Typed Lattice 14-node DAG serving as Kiln's core autonomous software-factory
# orchestration primitive:
#   Preflight & Doctor -> Parallel Discovery (Affected-Slice Build-Graph + Cairn Readiness)
#   -> Parallel CI Step Realization -> Conditional Failure Triage + Mneme Recall
#   -> Merge-Train Contract Gate -> Aspen/Molten Adapter Contract Gate
#   (multi-host Aspen/Molten elastic autoscaling & placement orchestration in workflows/kiln-distributed-aspen.ncl).
#
# r[impl kiln.orch.lattice_aspen_loops]
#
# Validate with:
#   lattice import workflows/kiln-factory-loop.ncl
#   lattice authority inspect kiln-factory-loop
#
# Run with:
#   lattice run --allow-local-effects kiln-factory-loop
#
# Optional environment inputs:
#   FACTORY_RUN_DIR      : Override output root directory (default: /tmp/kiln-factory-loop)
#   FACTORY_CAIRN_CHANGE : Optional Cairn change name for targeted `cairn readiness` check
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
let make_shell = fun id cmd timeout pipe => {
  node_id = id, kind = "shell", runtime_kind = "shell", runtime_key = "default",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = cmd, cwd = [], env = [], secret_env = [],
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
let fl_script = "workflows/scripts/factory-loop.nu" in
let preflight_cmd = "nu --stdin \"%{fl_script}\" preflight" in
let affected_slice_cmd = "nu --stdin \"%{fl_script}\" build-graph" in
let cairn_readiness_cmd = "nu --stdin \"%{fl_script}\" cairn" in
let ci_arm_core_cmd = "nu --stdin \"%{fl_script}\" ci-core" in
let ci_arm_fleet_cmd = "nu --stdin \"%{fl_script}\" ci-fleet" in
let ci_arm_conf_cmd = "nu --stdin \"%{fl_script}\" ci-conf" in
let ci_eval_cmd = "nu --stdin \"%{fl_script}\" ci-eval" in
let failure_triage_cmd = "nu --stdin \"%{fl_script}\" triage" in
let merge_train_cmd = "nu --stdin \"%{fl_script}\" merge-train" in
let aspen_dispatch_cmd = "nu --stdin \"%{fl_script}\" aspen" in
(
  {
    meta = {
      name = "kiln-factory-loop",
      description = "Core autonomous software-factory Lattice contract-gate DAG: workspace preflight -> parallel build-graph tests & Cairn status/adapter check -> parallel CI realization test arms -> conditional failure triage + Mneme recall -> merge-train contract gate -> Aspen/Molten adapter contract gate.",
      created = "2026-12-07T02:55:00+00:00",
      modified = "2026-12-07T02:55:00+00:00",
    },
    nodes = [
      { id = 0, label = "Factory Preflight & Workspace Doctor", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Affected-Slice Build-Graph Discovery (kiln-build-graph)", x = 340, y = -120, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Cairn Readiness & Spec Validation", x = 340, y = 120, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Collect Discovery & Cairn Readiness", x = 680, y = 0, input_ports = [{ id = 12, label = "affected_slice", type_tag = "any" }, { id = 13, label = "cairn_readiness", type_tag = "any" }], output_ports = [{ id = 14, label = "merged", type_tag = "any" }] },
      { id = 4, label = "CI Realization Arm 1: CI Core & Scheduler", x = 1020, y = -180, input_ports = [{ id = 15, label = "stdin", type_tag = "string" }], output_ports = [{ id = 16, label = "stdout", type_tag = "string" }, { id = 17, label = "stderr", type_tag = "string" }, { id = 18, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "CI Realization Arm 2: Fleet & Implementer Control Plane", x = 1020, y = 0, input_ports = [{ id = 19, label = "stdin", type_tag = "string" }], output_ports = [{ id = 20, label = "stdout", type_tag = "string" }, { id = 21, label = "stderr", type_tag = "string" }, { id = 22, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "CI Realization Arm 3: Lattice Adapter & Repo Invariants", x = 1020, y = 180, input_ports = [{ id = 23, label = "stdin", type_tag = "string" }], output_ports = [{ id = 24, label = "stdout", type_tag = "string" }, { id = 25, label = "stderr", type_tag = "string" }, { id = 26, label = "exit", type_tag = "exitcode" }] },
      { id = 7, label = "Collect Parallel CI Realization Arms", x = 1360, y = 0, input_ports = [{ id = 27, label = "ci_core", type_tag = "any" }, { id = 28, label = "fleet_control", type_tag = "any" }, { id = 29, label = "conformance_lattice", type_tag = "any" }], output_ports = [{ id = 30, label = "merged", type_tag = "any" }] },
      { id = 8, label = "Aggregate CI Step Realization & Emit Verdict", x = 1700, y = 0, input_ports = [{ id = 31, label = "stdin", type_tag = "string" }], output_ports = [{ id = 32, label = "stdout", type_tag = "string" }, { id = 33, label = "stderr", type_tag = "string" }, { id = 34, label = "exit", type_tag = "exitcode" }] },
      { id = 9, label = "Route CI Realization (PASS vs FAIL)", x = 2040, y = 0, input_ports = [{ id = 35, label = "value", type_tag = "any" }], output_ports = [{ id = 36, label = "pass", type_tag = "any" }, { id = 37, label = "fail", type_tag = "any" }] },
      { id = 10, label = "Conditional Failure Triage & Mneme Recall", x = 2380, y = 180, input_ports = [{ id = 38, label = "stdin", type_tag = "string" }], output_ports = [{ id = 39, label = "stdout", type_tag = "string" }, { id = 40, label = "stderr", type_tag = "string" }, { id = 41, label = "exit", type_tag = "exitcode" }] },
      { id = 11, label = "Speculative Bisecting Merge-Train Gate", x = 2380, y = -90, input_ports = [{ id = 42, label = "stdin", type_tag = "string" }], output_ports = [{ id = 43, label = "stdout", type_tag = "string" }, { id = 44, label = "stderr", type_tag = "string" }, { id = 45, label = "exit", type_tag = "exitcode" }] },
      { id = 12, label = "Aspen/Molten Adapter Contract Gate", x = 2740, y = -90, input_ports = [{ id = 46, label = "stdin", type_tag = "string" }], output_ports = [{ id = 47, label = "stdout", type_tag = "string" }, { id = 48, label = "stderr", type_tag = "string" }, { id = 49, label = "exit", type_tag = "exitcode" }] },
      { id = 13, label = "Gate Final Factory Verdict (PASS vs FAIL)", x = 3100, y = -90, input_ports = [{ id = 50, label = "value", type_tag = "any" }], output_ports = [{ id = 51, label = "pass", type_tag = "any" }, { id = 52, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 5, target = 12 },
      { source = 9, target = 13 },
      { source = 14, target = 15 },
      { source = 14, target = 19 },
      { source = 14, target = 23 },
      { source = 16, target = 27 },
      { source = 20, target = 28 },
      { source = 24, target = 29 },
      { source = 30, target = 31 },
      { source = 32, target = 35 },
      { source = 37, target = 38 },
      { source = 36, target = 42 },
      { source = 43, target = 46 },
      { source = 47, target = 50 },
    ],
    configs = [
      make_shell 0 preflight_cmd 180 true,
      make_shell 1 affected_slice_cmd 240 true,
      make_shell 2 cairn_readiness_cmd 240 true,
      make_merge 3 ["affected_slice", "cairn_readiness"],
      make_shell 4 ci_arm_core_cmd 300 true,
      make_shell 5 ci_arm_fleet_cmd 300 true,
      make_shell 6 ci_arm_conf_cmd 300 true,
      make_merge 7 ["ci_core", "fleet_control", "conformance_lattice"],
      make_shell 8 ci_eval_cmd 60 true,
      make_condition 9 [
        { label = "pass", predicate = "contains:CI_REALIZATION=PASS" },
        { label = "fail", predicate = "contains:CI_REALIZATION=FAIL" },
      ],
      make_shell 10 failure_triage_cmd 240 true,
      make_shell 11 merge_train_cmd 300 true,
      make_shell 12 aspen_dispatch_cmd 300 true,
      make_condition 13 [
        { label = "pass", predicate = "contains:FACTORY_VERDICT=PASS" },
        { label = "fail", predicate = "contains:FACTORY_VERDICT=FAIL" },
      ],
    ],
    triggers = [],
  }
) | Workflow
