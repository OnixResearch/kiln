# Typed Lattice 4-node DAG for on-demand cross-repo Vein structural seam scans
# across /home/brittonr/git/OnixResearch/* (triggered externally by Lattice
# scheduler or cron).
#
# Validate with:
#   lattice import workflows/kiln-vein-org.ncl
#   lattice authority inspect kiln-vein-org
#
# Run with:
#   lattice run --allow-local-effects kiln-vein-org
#
# Stages:
#   Node 0 : Discover >=2 active, non-unborn Rust repos with .rs sources into an
#            owner-private RUN_DIR and derive deterministic BASE_REV and
#            IDEMPOTENCY_KEY from the sorted <repo>:<head-commit> SHA-256 manifest
#   Node 1 : Resolve installed vein binary first (Nix build fallback only if absent),
#            verify per-repo Vein indexing coverage across >=2 repos, and run
#            `vein --json --cross-repo-only --min-jaccard 0.45 --max-matches 100000
#            --emit-mneme ...`
#   Node 2 : Strictly validate org-vein-report.json, per-repo-coverage.json, and
#            mneme-candidates.json schemas (strict int/bool checks, finite [0,1]
#            similarity scores, >=2 indexed repos), cluster >=3-repo seams into
#            cairn-seam-proposals.md, and emit VEIN_ORG_VERDICT=PASS or FAIL
#   Node 3 : Condition (`VEIN_ORG_VERDICT=PASS` vs `FAIL`)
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
let org_root = "/home/brittonr/git/OnixResearch" in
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
    { label = "pass", predicate = "contains:VEIN_ORG_VERDICT=PASS" },
    { label = "fail", predicate = "contains:VEIN_ORG_VERDICT=FAIL" },
  ],
  merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let discover_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" vein-org-discover --root \"%{org_root}\"" in
let scan_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" vein-org-scan --vein-dir \"%{vein_dir}\"" in
let cluster_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" vein-org-cluster" in
let fail_terminal_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" fail --label VEIN_ORG_WORKFLOW_FAILED" in
(
  {
    meta = {
      name = "kiln-vein-org",
      description = "On-demand cross-repo Vein structural seam scan across /home/brittonr/git/OnixResearch/* (triggered externally by Lattice scheduler or cron): discovers >=2 active, non-unborn Rust repositories with .rs sources in an owner-private RUN_DIR, derives deterministic BASE_REV and IDEMPOTENCY_KEY from the sorted <repo>:<head-commit> SHA-256 manifest, resolves installed vein binary before any build fallback, verifies per-repo indexing coverage across >=2 repos with strict integer validation, runs vein --json --cross-repo-only --min-jaccard 0.45 --max-matches 100000 --emit-mneme, strictly validates report and Mneme schemas (int vs bool, finite [0,1] similarity, >=2 indexed repos), clusters >=3-repo seams into Cairn seam proposals, and gates PASS vs FAIL with a non-zero terminal fail node.",
      created = "2026-12-06T22:40:00+00:00",
      modified = "2026-12-06T23:14:00+00:00",
    },
    nodes = [
      { id = 0, label = "Discover >=2 Rust Repos & Commit Manifest", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Cross-Repo Vein Scan & Per-Repo Coverage", x = 360, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Validate Schemas, Cluster >=3-Repo Seams & Verdict", x = 720, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Gate Org Vein Verdict (PASS vs FAIL)", x = 1080, y = 0, input_ports = [{ id = 12, label = "value", type_tag = "any" }], output_ports = [{ id = 13, label = "pass", type_tag = "any" }, { id = 14, label = "fail", type_tag = "any" }] },
      { id = 4, label = "Fail Terminal (VEIN_ORG_WORKFLOW_FAILED)", x = 1420, y = 120, input_ports = [{ id = 15, label = "stdin", type_tag = "string" }], output_ports = [{ id = 16, label = "stdout", type_tag = "string" }, { id = 17, label = "stderr", type_tag = "string" }, { id = 18, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
      { source = 9, target = 12 },
      { source = 14, target = 15 },
    ],
    configs = [
      make_shell 0 kiln_dir discover_cmd 60 false,
      make_shell 1 kiln_dir scan_cmd 600 true,
      make_shell 2 kiln_dir cluster_cmd 120 true,
      make_condition 3,
      make_shell 4 kiln_dir fail_terminal_cmd 30 false,
    ],
    triggers = [],
  }
) | Workflow
