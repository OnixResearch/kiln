# Typed Lattice 4-node DAG for multi-host Aspen/Molten elastic autoscaling &
# placement orchestration across `britton-desktop`, `aspen3`, `aspen1`, and
# Cloud Hypervisor MicroVMs (pure Nickel + Nushell + Rust; zero Python/POSIX):
#   Node 0: Discover host capacity, queue backlog, and MicroVM pool snapshot
#           (live Kiln fleet HTTP endpoint OR deterministic hermetic fixture/dry-run mode)
#   Node 1: Compute typed `kiln-fleet-core::{autoscaler, placement}` scale & placement plan
#           (bounded worker caps, hourly budget ceiling, FDB limits, disruption guards,
#            pairwise disjoint scopes, fail-closed rejection on invalid/over-budget plans)
#   Node 2: Emit digest-sealed Aspen/Molten realization plan + dispatch handoff receipt
#           (dry-run by default; requires explicit operator opt-in + live mode to mutate)
#   Node 3: Fail-closed verdict & schema verifier (`DISTRIBUTED_ASPEN_VERDICT=PASS|FAIL`)
#
# r[impl kiln.aspen_molten.lattice_elastic_autoscale]
# r[impl kiln.orch.lattice_aspen_loops]
#
# Validate with:
#   nickel typecheck workflows/kiln-distributed-aspen.ncl
#   lattice import workflows/kiln-distributed-aspen.ncl
#   lattice authority inspect kiln-distributed-aspen
#
# Run in hermetic dry-run mode:
#   lattice run --allow-local-effects kiln-distributed-aspen
#
# Optional environment inputs:
#   DISTRIBUTED_ASPEN_MODE             : dry-run (default) | fixture | live
#   DISTRIBUTED_ASPEN_SCENARIO         : backlog-burst (default) | idle-drain | over-budget | invalid-capacity | disruption-blocked
#   DISTRIBUTED_ASPEN_FIXTURE_FILE     : Optional JSON fixture file path overriding built-in scenario
#   DISTRIBUTED_ASPEN_RUN_DIR          : Optional explicit output directory for run receipts
#   DISTRIBUTED_ASPEN_APPLY            : Set to "true" (with live mode + operator confirm) to apply scale mutations
#   DISTRIBUTED_ASPEN_OPERATOR_CONFIRM : Must equal "I_ACCEPT_LIVE_MUTATION" for live apply
#   KILN_FLEET_SERVER                  : Live kiln-fleet HTTP base URL when DISTRIBUTED_ASPEN_MODE=live
#   KILN_FLEET_TOKEN                   : Optional bearer token for live kiln-fleet HTTP requests
#   KILN_FLEET_BIN                     : Optional explicit path to kiln-fleet binary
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
let discover_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-discover.nu\"" in
let plan_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-plan.nu\"" in
let realize_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-realize.nu\"" in
let verdict_cmd = "nu --stdin \"workflows/scripts/distributed-aspen-verdict.nu\"" in
(
  {
    meta = {
      name = "kiln-distributed-aspen",
      description = "Typed Lattice 4-node elastic autoscaling and multi-host placement DAG across britton-desktop, aspen3, aspen1, and Cloud Hypervisor MicroVMs (pure Rust/Nushell/Nickel): (0) discover live HTTP or hermetic fixture host/MicroVM snapshot, (1) compute bounded kiln-fleet-core::{autoscaler, placement} plan with budget/FDB/disruption gates, (2) emit digest-sealed Aspen/Molten realization plan & handoff receipt (dry-run by default), (3) fail-closed DISTRIBUTED_ASPEN_VERDICT=PASS|FAIL schema & digest verifier.",
      created = "2026-12-07T20:15:00+00:00",
      modified = "2026-12-07T20:15:00+00:00",
    },
    nodes = [
      { id = 0, label = "Discover Aspen Host Capacity & MicroVM Snapshot (Nushell)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Compute kiln-fleet-core Autoscale & Placement Plan", x = 380, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Emit Sealed Aspen/Molten Realization Plan & Receipt", x = 760, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Fail-Closed Verdict & Schema Verifier (PASS|FAIL)", x = 1140, y = 0, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
      { source = 9, target = 12 },
    ],
    configs = [
      make_shell 0 discover_cmd 120 true,
      make_shell 1 plan_cmd 180 true,
      make_shell 2 realize_cmd 180 true,
      make_shell 3 verdict_cmd 60 true,
    ],
    triggers = [],
  }
) | Workflow
