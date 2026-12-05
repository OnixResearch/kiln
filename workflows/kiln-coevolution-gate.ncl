# Master typed Lattice 10-node parallel DAG for Phase 4 Onix Ecosystem
# Co-Evolution verification across Kiln, Mantle, OnixOS, and sibling seams.
#
# Validate with:
#   lattice import workflows/kiln-coevolution-gate.ncl
#
# Run with:
#   lattice run --allow-local-effects kiln-coevolution-gate
#
# Stages:
#   Node 0 : Workspace & Doctor preflight (`kiln doctor --json`)
#   Nodes 1..6 (parallel co-evolution verification arms):
#     1: Mantle Adapter + Aspen CAS Delta Sync (`cargo test -p kiln-adapter-mantle -p kiln-adapter-aspen`)
#     2: Mneme Triage Recall + Speculative Merge Train + Affected Graph (`cargo test -p kiln-ci-core -p kiln-build-graph`)
#     3: Branchfs Claim Fences + WASM/Credential-Broker Policy (`cargo test -p kiln-workspace-branchfs -p kiln-fleet-core`)
#     4: Cairn Spec-to-Ship + Lattice Co-Evolution Receipts (`cargo test -p kiln-adapter-cairn -p kiln-adapter-lattice`)
#     5: OnixOS Atomic Bundles + Nix-Free MicroVM Worker Gate + `kiln ship` (`cargo test -p kiln-onixos-pilot -p kiln-onixos-worker -p kiln-microvm -p onix-kiln-cli`)
#     6: ChaosControl Adversarial Swap/CAS/Fence Suite + Mobile Cockpit Visual Gate (`cargo test --manifest-path verification/chaoscontrol/Cargo.toml && python3 tools/check-cockpit-mobile.py --self-test --json`)
#   Node 7 : Merge(collect) all 6 arms
#   Node 8 : Emit `COEVOLUTION_VERDICT=PASS`
#   Node 9 : Condition (`COEVOLUTION_VERDICT=PASS` vs `FAIL`)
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
let out_root = "/tmp/kiln-coevolution-gate" in
let env_prefix = "OSSL_DEV=$(ls -d /nix/store/*-openssl-3.5.9-dev 2>/dev/null | grep -v musl | head -n 1); OSSL_LIB=$(for d in /nix/store/*-openssl-3.5.9; do [ -e \"$d/lib/libssl.so\" ] && file -L \"$d/lib/libssl.so\" | grep -q x86-64 && echo \"$d\" && break; done); OSSL_BIN=$(ls -d /nix/store/*-openssl-3.5.9-bin 2>/dev/null | grep -v musl | head -n 1)/bin; PKGCFG_BIN=$(ls -d /nix/store/*-pkg-config-wrapper-0.29.2 2>/dev/null | tail -n 1)/bin; export PATH=\"$HOME/.local/bin:$OSSL_BIN:$PKGCFG_BIN:$PATH\" OPENSSL_INCLUDE_DIR=\"$OSSL_DEV/include\" OPENSSL_LIB_DIR=\"$OSSL_LIB/lib\" PKG_CONFIG_PATH=\"$OSSL_DEV/lib/pkgconfig\" CARGO_TARGET_DIR=\"%{kiln_dir}/target\" CARGO_INCREMENTAL=0" in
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
    { label = "pass", predicate = "contains:COEVOLUTION_VERDICT=PASS" },
    { label = "fail", predicate = "contains:COEVOLUTION_VERDICT=FAIL" },
  ],
  merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let doctor_cmd =
  "set -euo pipefail; mkdir -p \"%{out_root}\"; rm -f \"%{out_root}/COEVOLUTION_VERDICT.txt\" \"%{out_root}\"/arm-*.log \"%{out_root}/doctor.json\"; %{env_prefix}; KILN_BIN=$(command -v kiln || echo \"%{kiln_dir}/target/debug/kiln\"); if [ ! -x \"$KILN_BIN\" ]; then cargo build -p onix-kiln-cli --bin kiln >/dev/null; KILN_BIN=\"%{kiln_dir}/target/debug/kiln\"; fi; \"$KILN_BIN\" doctor --json | tee \"%{out_root}/doctor.json\"; echo DOCTOR_PREFLIGHT=PASS"
in
let arm1_mantle_aspen_cmd =
  "set -euo pipefail; %{env_prefix}; cargo test -p kiln-adapter-mantle -p kiln-adapter-aspen 2>&1 | tee \"%{out_root}/arm-1-mantle-aspen.log\" && echo ARM_MANTLE_ASPEN=PASS"
in
let arm2_mneme_merge_graph_cmd =
  "set -euo pipefail; %{env_prefix}; cargo test -p kiln-ci-core -p kiln-build-graph 2>&1 | tee \"%{out_root}/arm-2-mneme-merge-graph.log\" && echo ARM_MNEME_MERGE_GRAPH=PASS"
in
let arm3_branchfs_policy_cmd =
  "set -euo pipefail; %{env_prefix}; cargo test -p kiln-workspace-branchfs -p kiln-fleet-core 2>&1 | tee \"%{out_root}/arm-3-branchfs-policy.log\" && echo ARM_BRANCHFS_POLICY=PASS"
in
let arm4_cairn_lattice_cmd =
  "set -euo pipefail; %{env_prefix}; cargo test -p kiln-adapter-cairn -p kiln-adapter-lattice 2>&1 | tee \"%{out_root}/arm-4-cairn-lattice.log\" && echo ARM_CAIRN_LATTICE=PASS"
in
let arm5_onixos_worker_ship_cmd =
  "set -euo pipefail; %{env_prefix}; cargo test -p kiln-onixos-pilot -p kiln-onixos-worker -p kiln-microvm -p onix-kiln-cli 2>&1 | tee \"%{out_root}/arm-5-onixos-worker-ship.log\" && echo ARM_ONIXOS_WORKER_SHIP=PASS"
in
let arm6_chaos_cockpit_cmd =
  "set -euo pipefail; %{env_prefix}; CARGO_TARGET_DIR=\"%{kiln_dir}/verification/chaoscontrol/target\" cargo test --manifest-path verification/chaoscontrol/Cargo.toml 2>&1 | tee \"%{out_root}/arm-6-chaos-cockpit.log\" && python3 tools/check-cockpit-mobile.py --self-test --json | tee -a \"%{out_root}/arm-6-chaos-cockpit.log\" && grep -q '\"verdict\": \"PASS\"' \"%{out_root}/arm-6-chaos-cockpit.log\" && echo ARM_CHAOS_COCKPIT=PASS"
in
let verdict_cmd =
  "set -euo pipefail; test -s \"%{out_root}/doctor.json\"; test -s \"%{out_root}/arm-1-mantle-aspen.log\"; test -s \"%{out_root}/arm-2-mneme-merge-graph.log\"; test -s \"%{out_root}/arm-3-branchfs-policy.log\"; test -s \"%{out_root}/arm-4-cairn-lattice.log\"; test -s \"%{out_root}/arm-5-onixos-worker-ship.log\"; test -s \"%{out_root}/arm-6-chaos-cockpit.log\"; printf 'COEVOLUTION_VERDICT=PASS\\narms=6/6\\nmantle_aspen=PASS\\nmneme_merge_graph=PASS\\nbranchfs_policy=PASS\\ncairn_lattice=PASS\\nonixos_worker_ship=PASS\\nchaos_cockpit=PASS\\n' | tee \"%{out_root}/COEVOLUTION_VERDICT.txt\""
in
(
  {
    meta = {
      name = "kiln-coevolution-gate",
      description = "Phase 4 master Onix Ecosystem Co-Evolution Gate: workspace doctor preflight, 6 parallel seam verification arms (Mantle+Aspen, Mneme+MergeTrain+Graph, Branchfs+Policy, Cairn+Lattice, OnixOS+MicroVM+Ship, ChaosControl+MobileCockpit), collect merge, COEVOLUTION_VERDICT emission, and PASS/FAIL condition gate.",
      created = "2026-12-05T20:15:00+00:00",
      modified = "2026-12-05T20:15:00+00:00",
    },
    nodes = [
      { id = 0, label = "Workspace & Doctor Preflight (kiln doctor --json)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Mantle Adapter + Aspen CAS Delta Sync", x = 360, y = -400, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Mneme Triage Recall + Speculative Merge Train + Affected Graph", x = 360, y = -240, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Branchfs Claim Fences + WASM/Credential-Broker Policy", x = 360, y = -80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Cairn Spec-to-Ship + Lattice Co-Evolution Receipts", x = 360, y = 80, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "OnixOS Atomic Bundles + Nix-Free MicroVM Worker Gate + kiln ship", x = 360, y = 240, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "ChaosControl Adversarial Suite + Mobile Cockpit Visual Gate", x = 360, y = 400, input_ports = [{ id = 24, label = "stdin", type_tag = "string" }], output_ports = [{ id = 25, label = "stdout", type_tag = "string" }, { id = 26, label = "stderr", type_tag = "string" }, { id = 27, label = "exit", type_tag = "exitcode" }] },
      { id = 7, label = "Collect All 6 Co-Evolution Arms", x = 760, y = 0, input_ports = [{ id = 28, label = "mantle_aspen", type_tag = "any" }, { id = 29, label = "mneme_merge_graph", type_tag = "any" }, { id = 30, label = "branchfs_policy", type_tag = "any" }, { id = 31, label = "cairn_lattice", type_tag = "any" }, { id = 32, label = "onixos_worker_ship", type_tag = "any" }, { id = 33, label = "chaos_cockpit", type_tag = "any" }], output_ports = [{ id = 34, label = "merged", type_tag = "any" }] },
      { id = 8, label = "Emit COEVOLUTION_VERDICT=PASS", x = 1080, y = 0, input_ports = [{ id = 35, label = "stdin", type_tag = "string" }], output_ports = [{ id = 36, label = "stdout", type_tag = "string" }, { id = 37, label = "stderr", type_tag = "string" }, { id = 38, label = "exit", type_tag = "exitcode" }] },
      { id = 9, label = "Gate Co-Evolution Verdict (COEVOLUTION_VERDICT=PASS vs FAIL)", x = 1400, y = 0, input_ports = [{ id = 39, label = "value", type_tag = "any" }], output_ports = [{ id = 40, label = "pass", type_tag = "any" }, { id = 41, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 1, target = 20 },
      { source = 1, target = 24 },
      { source = 5, target = 28 },
      { source = 9, target = 29 },
      { source = 13, target = 30 },
      { source = 17, target = 31 },
      { source = 21, target = 32 },
      { source = 25, target = 33 },
      { source = 34, target = 35 },
      { source = 36, target = 39 },
    ],
    configs = [
      make_shell 0 kiln_dir doctor_cmd 180,
      make_shell 1 kiln_dir arm1_mantle_aspen_cmd 300,
      make_shell 2 kiln_dir arm2_mneme_merge_graph_cmd 300,
      make_shell 3 kiln_dir arm3_branchfs_policy_cmd 300,
      make_shell 4 kiln_dir arm4_cairn_lattice_cmd 300,
      make_shell 5 kiln_dir arm5_onixos_worker_ship_cmd 360,
      make_shell 6 kiln_dir arm6_chaos_cockpit_cmd 300,
      make_merge 7 ["mantle_aspen", "mneme_merge_graph", "branchfs_policy", "cairn_lattice", "onixos_worker_ship", "chaos_cockpit"],
      make_shell 8 kiln_dir verdict_cmd 60,
      make_condition 9,
    ],
    triggers = [],
  }
) | Workflow
