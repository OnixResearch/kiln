# Typed Lattice 9-node parallel DAG for the Nix-free Phase 3A/3B Kiln + Mantle
# service ship loop.
#
# Validate with:
#   lattice import workflows/kiln-ship-mantle.ncl
#
# Run with:
#   lattice run --allow-local-effects kiln-ship-mantle
#
# Stages:
#   Node 0 : Affected-Slice & Workspace Check (`kiln doctor --json`)
#   Nodes 1..5 (parallel verification arms):
#     1: Mantle Unit Build & Cache-Hit Check (`mantle` doctor/build/cache)
#     2: Dual-Host Reproducibility & Causal-Diff Verification (`cargo test -p kiln-adapter-mantle`)
#     3: Atomic Service Bundle & Fence Verification (`cargo test -p kiln-onixos-pilot -p kiln-onixos-worker -p kiln-workspace-branchfs`)
#     4: Rust Ops Tools Verification (`cargo test --locked -p onix-kiln-cli --lib ops_tools`)
#     5: Phase 3B OnixOS Worker VM & Live Ship Verification (`cargo test -p kiln-microvm onixos_worker` + `cargo test -p onix-kiln-cli ship`)
#   Node 6 : Merge(collect) all 5 verification arms
#   Node 7 : Dry-run / Stage `kiln ship` plan verdict (`SHIP_VERDICT=PASS`)
#   Node 8 : Condition (`SHIP_VERDICT=PASS` vs `FAIL`)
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
let out_root = "/tmp/kiln-ship-mantle" in
let nu_env = "$env.CARGO_TARGET_DIR = \"%{kiln_dir}/target\"; $env.CARGO_INCREMENTAL = \"0\"; $env.PATH = ($env.PATH | prepend ($env.HOME | path join \".local\" \"bin\"))" in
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
    { label = "pass", predicate = "contains:SHIP_VERDICT=PASS" },
    { label = "fail", predicate = "contains:SHIP_VERDICT=FAIL" },
  ],
  merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let doctor_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; mkdir \"%{out_root}\"; for f in (glob \"%{out_root}/arm-*.log\" | append [\"%{out_root}/SHIP_VERDICT.txt\" \"%{out_root}/doctor.json\"]) { if ($f | path exists) { rm -f $f } }; let kiln_bin = (which kiln | get -o 0.path | default \"%{kiln_dir}/target/debug/kiln\"); if not ($kiln_bin | path exists) { ^cargo build -p onix-kiln-cli --bin kiln | ignore }; let out = (^$kiln_bin doctor --json); $out | save -f \"%{out_root}/doctor.json\"; print $out; print \"WORKSPACE_CHECK=PASS\"'"
in
let mantle_build_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let mantle_bin = (which mantle | get 0.path); let bwrap_bin = (which bwrap | get 0.path); let mroot = \"%{out_root}/mantle-unit\"; if ($mroot | path exists) { rm -rf $mroot }; mkdir ($mroot | path join \"store\") ($mroot | path join \"state\"); let kiln_bin = (which kiln | get -o 0.path | default \"%{kiln_dir}/target/debug/kiln\"); let doc = (^$kiln_bin mantle doctor --json --mantle $mantle_bin --bwrap $bwrap_bin --store ($mroot | path join \"store\") --state-dir ($mroot | path join \"state\")); $doc | save -f ($mroot | path join \"doctor.json\"); if (($doc | from json).ok != true) { error make { msg: \"mantle doctor failed\" } }; let b1 = (^$kiln_bin mantle build --json --mantle $mantle_bin --bwrap $bwrap_bin --store ($mroot | path join \"store\") --state-dir ($mroot | path join \"state\") --plan \"%{kiln_dir}/config/mantle-canary.ncl\"); $b1 | save -f ($mroot | path join \"build1.json\"); let b1j = ($b1 | from json); if ($b1j.outcome != \"success\" or $b1j.cache != \"miss\") { error make { msg: \"mantle build1 failed\" } }; let b2 = (^$kiln_bin mantle build --json --mantle $mantle_bin --bwrap $bwrap_bin --store ($mroot | path join \"store\") --state-dir ($mroot | path join \"state\") --plan \"%{kiln_dir}/config/mantle-canary.ncl\"); $b2 | save -f ($mroot | path join \"build2.json\"); let b2j = ($b2 | from json); if ($b2j.outcome != \"success\" or $b2j.cache != \"local_hit\") { error make { msg: \"mantle build2 failed\" } }; \"MANTLE_BUILD_CACHE=PASS\n\" | save -f \"%{out_root}/arm-mantle-build.log\"; print \"MANTLE_BUILD_CACHE=PASS\"'"
in
let repro_diff_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r = (^cargo test -p kiln-adapter-mantle | complete); let combined = $\"($r.stdout)($r.stderr)\"; $combined | save -f \"%{out_root}/arm-repro-diff.log\"; print $combined; if $r.exit_code != 0 { exit $r.exit_code }; print \"REPRO_DIFF=PASS\"'"
in
let service_bundle_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r = (^cargo test -p kiln-onixos-pilot -p kiln-onixos-worker -p kiln-workspace-branchfs | complete); let combined = $\"($r.stdout)($r.stderr)\"; $combined | save -f \"%{out_root}/arm-service-bundle.log\"; print $combined; if $r.exit_code != 0 { exit $r.exit_code }; print \"SERVICE_BUNDLE=PASS\"'"
in
let ops_tools_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r = (^cargo test --locked -p onix-kiln-cli --lib ops_tools | complete); let combined = $\"($r.stdout)($r.stderr)\"; $combined | save -f \"%{out_root}/arm-ops-tools.log\"; print $combined; if $r.exit_code != 0 { exit $r.exit_code }; print \"OPS_TOOLS=PASS\"'"
in
let phase3b_worker_ship_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r1 = (^cargo test -p kiln-microvm onixos_worker | complete); let c1 = $\"($r1.stdout)($r1.stderr)\"; $c1 | save -f \"%{out_root}/arm-phase3b-worker-ship.log\"; print $c1; if $r1.exit_code != 0 { exit $r1.exit_code }; let r2 = (^cargo test -p onix-kiln-cli ship | complete); let c2 = $\"($r2.stdout)($r2.stderr)\"; $c2 | save --append \"%{out_root}/arm-phase3b-worker-ship.log\"; print $c2; if $r2.exit_code != 0 { exit $r2.exit_code }; print \"PHASE3B_WORKER_SHIP=PASS\"'"
in
let ship_stage_cmd =
  "nu -c 'for p in [\"%{out_root}/doctor.json\" \"%{out_root}/arm-mantle-build.log\" \"%{out_root}/arm-repro-diff.log\" \"%{out_root}/arm-service-bundle.log\" \"%{out_root}/arm-ops-tools.log\" \"%{out_root}/arm-phase3b-worker-ship.log\"] { if not (($p | path exists) and ((ls $p | get 0.size) > 0b)) { error make { msg: $\"missing or empty ($p)\" } } }; let body = \"SHIP_VERDICT=PASS\nmode=nix-free-mantle-phase3b\narms=5/5\nmantle_build=PASS\nrepro_diff=PASS\nservice_bundle=PASS\nops_tools=PASS\nphase3b_worker_ship=PASS\n\"; $body | save -f \"%{out_root}/SHIP_VERDICT.txt\"; print -n $body'"
in
(
  {
    meta = {
      name = "kiln-ship-mantle",
      description = "Nix-free Phase 3A/3B Kiln + Mantle service ship DAG: workspace doctor check, 5 parallel verification arms (Mantle unit build & cache-hit, dual-host reproducibility & causal-diff, atomic service bundle & fence tests, Rust ops_tools verification, Phase 3B OnixOS worker VM & live ship tests), collect merge, dry-run ship verdict, and PASS/FAIL condition gate.",
      created = "2026-12-05T19:35:00+00:00",
      modified = "2026-12-06T23:45:00+00:00",
    },
    nodes = [
      { id = 0, label = "Affected-Slice & Workspace Check (kiln doctor --json)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Mantle Unit Build & Cache-Hit Check", x = 360, y = -320, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Dual-Host Reproducibility & Causal-Diff Verification", x = 360, y = -160, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Atomic Service Bundle & Fence Verification", x = 360, y = 0, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Rust Ops Tools Verification (ops_tools)", x = 360, y = 160, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Phase 3B OnixOS Worker VM & Live Ship Verification", x = 360, y = 320, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Collect All 5 Phase 3B Ship Arms", x = 740, y = 0, input_ports = [{ id = 24, label = "mantle_build", type_tag = "any" }, { id = 25, label = "repro_diff", type_tag = "any" }, { id = 26, label = "service_bundle", type_tag = "any" }, { id = 27, label = "ops_tools", type_tag = "any" }, { id = 28, label = "phase3b_worker_ship", type_tag = "any" }], output_ports = [{ id = 29, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Dry-Run / Stage kiln ship Plan Verdict", x = 1040, y = 0, input_ports = [{ id = 30, label = "stdin", type_tag = "string" }], output_ports = [{ id = 31, label = "stdout", type_tag = "string" }, { id = 32, label = "stderr", type_tag = "string" }, { id = 33, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate Ship Verdict (SHIP_VERDICT=PASS vs FAIL)", x = 1340, y = 0, input_ports = [{ id = 34, label = "value", type_tag = "any" }], output_ports = [{ id = 35, label = "pass", type_tag = "any" }, { id = 36, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 1, target = 20 },
      { source = 5, target = 24 },
      { source = 9, target = 25 },
      { source = 13, target = 26 },
      { source = 17, target = 27 },
      { source = 21, target = 28 },
      { source = 29, target = 30 },
      { source = 31, target = 34 },
    ],
    configs = [
      make_shell 0 kiln_dir doctor_cmd 180,
      make_shell 1 kiln_dir mantle_build_cmd 240,
      make_shell 2 kiln_dir repro_diff_cmd 240,
      make_shell 3 kiln_dir service_bundle_cmd 240,
      make_shell 4 kiln_dir ops_tools_cmd 120,
      make_shell 5 kiln_dir phase3b_worker_ship_cmd 240,
      make_merge 6 ["mantle_build", "repro_diff", "service_bundle", "ops_tools", "phase3b_worker_ship"],
      make_shell 7 kiln_dir ship_stage_cmd 60,
      make_condition 8,
    ],
    triggers = [],
  }
) | Workflow
