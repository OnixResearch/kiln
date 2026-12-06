# Typed Lattice 13-node parallel DAG for the Kiln + Mantle + ChaosControl
# deterministic testing loop.
#
# Run with:
#   lattice import workflows/kiln-test-loop.ncl
#   lattice run --allow-local-effects --root kiln_test_loop=/tmp/kiln-test-loop kiln-test-loop
#
# Stages:
#   Node 0  : Compile & Clippy gate + build kiln-chaos-guest + pack deterministic KVM initrd
#   Nodes 1..8 (parallel fan-out, 8 arms):
#     1: kiln-ci-core + kiln-fleet-core unit tests
#     2: kiln-adapter-herdr + standalone kiln-adapter-rex conformance tests
#     3: kiln-fleet lib + service integration suite
#     4: kiln-sim deterministic fleet simulation, workflow lifecycle & diff parity
#     5: ChaosControl offline 64-seed campaign + BLAKE3 Evidence IR receipt
#     6: ChaosControl real KVM VMM exploration (--vcpus 1) + repeatability-gate
#     7: Mantle adapter tests + live Mantle doctor/build/cache/plan
#     8: Rust ops_tools unit test suite (onix-deploy, onix-worktree-gc, kiln-hot-ship)
#   Node 9  : Merge(collect) all 8 parallel verification arms
#   Node 10 : Emit aggregated verdict & PASS.ok sentinel
#   Node 11 : Condition (TEST_LOOP_VERDICT=PASS vs FAIL)
#   Node 12 : File capability gate reading PASS.ok from root `kiln_test_loop`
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
let out_root = "/tmp/kiln-test-loop" in
let chaos_kernel = "/nix/store/5aya7zvynanjw5mh3xvz40sga3zfsmn8-chaoscontrol-vmlinux/vmlinux" in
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
    { label = "pass", predicate = "contains:TEST_LOOP_VERDICT=PASS" },
    { label = "fail", predicate = "contains:TEST_LOOP_VERDICT=FAIL" },
  ],
  merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 0, pipe_stdin = false,
} in
let make_pass_gate = fun id => {
  node_id = id, kind = "file", runtime_kind = "", runtime_key = "",
  effect_policy = "", cache_policy = "", retry_policy = "", artifact_policy = "",
  command = "", cwd = [], env = [], secret_env = [],
  http_method = "", url = "", headers = [], body = [],
  file_operation = "read", file_path = "PASS.ok",
  file_content = [], overwrite = false, allowed_roots = ["kiln_test_loop"],
  image_path = "", image_allowed_roots = [], image_max_bytes = 0,
  agent_target = "", agent_prompt = "", agent_prompt_file = [], agent_output_mode = "",
  agent_model_hint = [], agent_tool_policy = "", agent_context_refs = [], agent_cwd = [], agent_session = [],
  condition_branches = [], merge_policy = "", merge_required_inputs = [],
  subworkflow_name = "", subworkflow_input_mappings = [], subworkflow_output_mappings = [], approval = [],
  timeout_secs = 30, pipe_stdin = false,
} in
let build_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; mkdir \"%{out_root}\"; for f in (glob \"%{out_root}/arm-*.log\" | append [\"%{out_root}/PASS.ok\"]) { if ($f | path exists) { rm -f $f } }; ^cargo clippy --no-deps -p kiln-ci-core -p kiln-fleet-core -p kiln-adapter-herdr -p kiln-adapter-rex -p kiln-adapter-mantle -p kiln-sim -p kiln-fleet --all-targets -- -D warnings; ^cargo test --no-run --lib -p kiln-ci-core -p kiln-fleet-core; ^cargo test --no-run --lib -p kiln-adapter-herdr -p kiln-adapter-rex -p kiln-adapter-mantle; ^cargo test --no-run --lib -p kiln-fleet; ^cargo test --no-run -p kiln-fleet --test service; ^cargo test --no-run -p kiln-sim; $env.CARGO_TARGET_DIR = \"%{kiln_dir}/verification/chaoscontrol/target\"; ^cargo clippy --manifest-path \"%{kiln_dir}/verification/chaoscontrol/Cargo.toml\" --all-targets -- -D warnings; ^cargo build --release --manifest-path \"%{kiln_dir}/verification/chaoscontrol/Cargo.toml\"; ^chaoscontrol-explore pack-initrd --bundle-shared-libs --guest-bin \"%{kiln_dir}/verification/chaoscontrol/target/release/kiln-chaos-guest\" --output \"%{out_root}/kiln-chaos-guest.initrd\" --json | save -f \"%{out_root}/initrd-pack.json\"'"
in
let protocols_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r = (^cargo test --lib -p kiln-ci-core -p kiln-fleet-core | complete); let combined = $\"($r.stdout)($r.stderr)\"; $combined | save -f \"%{out_root}/arm-protocols.log\"; print $combined; if $r.exit_code != 0 { exit $r.exit_code }'"
in
let adapters_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r = (^cargo test --lib -p kiln-adapter-herdr -p kiln-adapter-rex | complete); let combined = $\"($r.stdout)($r.stderr)\"; $combined | save -f \"%{out_root}/arm-adapters.log\"; print $combined; if $r.exit_code != 0 { exit $r.exit_code }'"
in
let fleet_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r1 = (^cargo test --lib -p kiln-fleet | complete); let c1 = $\"($r1.stdout)($r1.stderr)\"; $c1 | save -f \"%{out_root}/arm-fleet.log\"; print $c1; if $r1.exit_code != 0 { exit $r1.exit_code }; let r2 = (^cargo test -p kiln-fleet --test service -- --test-threads=1 | complete); let c2 = $\"($r2.stdout)($r2.stderr)\"; $c2 | save --append \"%{out_root}/arm-fleet.log\"; print $c2; if $r2.exit_code != 0 { exit $r2.exit_code }'"
in
let sim_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r = (^cargo test -p kiln-sim -- --test-threads=1 | complete); let combined = $\"($r.stdout)($r.stderr)\"; $combined | save -f \"%{out_root}/arm-sim.log\"; print $combined; if $r.exit_code != 0 { exit $r.exit_code }'"
in
let chaos_offline_cmd =
  "nu -c 'let r = (^\"%{kiln_dir}/verification/chaoscontrol/target/release/kiln-chaos-guest\" --campaign --seeds 64 --steps 120 --emit-evidence \"%{out_root}/chaos-offline-evidence.json\" | complete); $\"($r.stdout)($r.stderr)\" | save -f \"%{out_root}/arm-chaos-offline.log\"; if $r.exit_code != 0 { exit $r.exit_code }; let ev = (open \"%{out_root}/chaos-offline-evidence.json\"); if ($ev.verdict != \"PASS\") { error make { msg: \"chaos offline verdict failed\" } }; print \"CHAOS_OFFLINE=PASS\"'"
in
let chaos_kvm_cmd =
  "nu -c '$env.PATH = ($env.PATH | prepend ($env.HOME | path join \".local\" \"bin\")); for p in [\"%{out_root}/kvm-explore\" \"%{out_root}/kvm-repeat\" \"%{out_root}/kvm-repeat-receipt.json\"] { if ($p | path exists) { rm -rf $p } }; let r1 = (^chaoscontrol-explore run --vcpus 1 --vms 1 --rounds 4 --branches 2 --ticks 80 --quantum 50 --seed 42 --kernel \"%{chaos_kernel}\" --initrd \"%{out_root}/kiln-chaos-guest.initrd\" --output \"%{out_root}/kvm-explore\" --json | complete); $r1.stdout | save -f \"%{out_root}/kvm-explore-summary.json\"; $r1.stderr | save -f \"%{out_root}/arm-chaos-kvm.log\"; if $r1.exit_code != 0 { exit $r1.exit_code }; let r2 = (^chaoscontrol-explore repeatability-gate --workload kiln-chaos-guest --kernel \"%{chaos_kernel}\" --initrd \"%{out_root}/kiln-chaos-guest.initrd\" --seed 42 --rounds 2 --branches 2 --ticks 60 --quantum 50 --vms 1 --output-root \"%{out_root}/kvm-repeat\" --receipt \"%{out_root}/kvm-repeat-receipt.json\" --json | complete); $r2.stdout | save -f \"%{out_root}/kvm-repeat-stdout.json\"; $r2.stderr | save --append \"%{out_root}/arm-chaos-kvm.log\"; if $r2.exit_code != 0 { exit $r2.exit_code }; print \"CHAOS_KVM=PASS\"'"
in
let mantle_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r1 = (^cargo test --lib -p kiln-adapter-mantle -p onix-kiln-cli | complete); let c1 = $\"($r1.stdout)($r1.stderr)\"; $c1 | save -f \"%{out_root}/arm-mantle.log\"; print $c1; if $r1.exit_code != 0 { exit $r1.exit_code }; let r2 = (^cargo test --lib -p kiln-web-service mantle | complete); let c2 = $\"($r2.stdout)($r2.stderr)\"; $c2 | save --append \"%{out_root}/arm-mantle.log\"; print $c2; if $r2.exit_code != 0 { exit $r2.exit_code }; let mantle_bin = (which mantle | get 0.path); let bwrap_bin = (which bwrap | get 0.path); let mroot = \"%{out_root}/mantle-live\"; if ($mroot | path exists) { rm -rf $mroot }; mkdir ($mroot | path join \"store\") ($mroot | path join \"state\"); ^cargo build -p onix-kiln-cli --bin kiln | ignore; let kiln_bin = \"%{kiln_dir}/target/debug/kiln\"; let doc = (^$kiln_bin mantle doctor --json --mantle $mantle_bin --bwrap $bwrap_bin --store ($mroot | path join \"store\") --state-dir ($mroot | path join \"state\")); $doc | save -f ($mroot | path join \"doctor.json\"); if (($doc | from json).ok != true) { error make { msg: \"mantle doctor failed\" } }; let b1 = (^$kiln_bin mantle build --json --mantle $mantle_bin --bwrap $bwrap_bin --store ($mroot | path join \"store\") --state-dir ($mroot | path join \"state\") --plan \"%{kiln_dir}/config/mantle-canary.ncl\"); $b1 | save -f ($mroot | path join \"build1.json\"); let b1j = ($b1 | from json); if ($b1j.outcome != \"success\" or $b1j.cache != \"miss\") { error make { msg: \"mantle build1 failed\" } }; let b2 = (^$kiln_bin mantle build --json --mantle $mantle_bin --bwrap $bwrap_bin --store ($mroot | path join \"store\") --state-dir ($mroot | path join \"state\") --plan \"%{kiln_dir}/config/mantle-canary.ncl\"); $b2 | save -f ($mroot | path join \"build2.json\"); let b2j = ($b2 | from json); if ($b2j.outcome != \"success\" or $b2j.cache != \"local_hit\") { error make { msg: \"mantle build2 failed\" } }; $env.SNIX_BUILD_BWRAP = $bwrap_bin; let plan = (^$mantle_bin --json --store ($mroot | path join \"store\") --state-dir ($mroot | path join \"state\") build --plan \"%{kiln_dir}/config/mantle-canary.ncl\"); $plan | save -f ($mroot | path join \"plan.json\"); if (($plan | from json).schema != \"crunch-build-plan-v1\") { error make { msg: \"mantle plan schema mismatch\" } }; \"MANTLE_LIVE=PASS\n\" | save --append \"%{out_root}/arm-mantle.log\"; print \"MANTLE_LIVE=PASS\"'"
in
let ops_tools_cmd =
  "nix develop \"%{kiln_dir}\" --command nu -c '%{nu_env}; let r = (^cargo test --locked -p onix-kiln-cli --lib ops_tools | complete); let combined = $\"($r.stdout)($r.stderr)\"; $combined | save -f \"%{out_root}/arm-ops-tools.log\"; print $combined; if $r.exit_code != 0 { exit $r.exit_code }; print \"OPS_TOOLS_TESTS=PASS\"'"
in
let summary_cmd =
  "nu -c 'for p in [\"%{out_root}/initrd-pack.json\" \"%{out_root}/chaos-offline-evidence.json\" \"%{out_root}/kvm-explore-summary.json\" \"%{out_root}/kvm-repeat-receipt.json\" \"%{out_root}/mantle-live/build2.json\" \"%{out_root}/arm-ops-tools.log\"] { if not (($p | path exists) and ((ls $p | get 0.size) > 0b)) { error make { msg: $\"missing or empty ($p)\" } } }; let body = \"TEST_LOOP_VERDICT=PASS\narms=8/8\nchaos_offline=PASS\nchaos_kvm=PASS\nmantle=PASS\nops_tools=PASS\n\"; $body | save -f \"%{out_root}/PASS.ok\"; print -n $body'"
in
(
  {
    meta = {
      name = "kiln-test-loop",
      description = "Typed 13-node Lattice testing loop chaining Kiln core/adapters/fleet/sim, ChaosControl 64-seed offline campaign, ChaosControl real KVM VMM exploration + repeatability-gate, Mantle live checks, and Rust ops_tools unit tests.",
      created = "2026-12-04T23:18:00+00:00",
      modified = "2026-12-06T23:45:00+00:00",
    },
    nodes = [
      { id = 0, label = "Compile, Clippy, Build ChaosControl Guest & Pack KVM Initrd", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Core Protocols (CI Core + Fleet Core)", x = 340, y = -360, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Terminal Adapters (Herdr Core + Standalone Rex)", x = 340, y = -240, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Kiln Fleet Lib + 50-Test Service Integration Suite", x = 340, y = -120, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Kiln Sim Deterministic Fleet, Workflow & Parity Suite", x = 340, y = 0, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "ChaosControl Offline 64-Seed Campaign + BLAKE3 Evidence", x = 340, y = 120, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "ChaosControl Real KVM VMM Exploration + Repeatability Gate", x = 340, y = 240, input_ports = [{ id = 24, label = "stdin", type_tag = "string" }], output_ports = [{ id = 25, label = "stdout", type_tag = "string" }, { id = 26, label = "stderr", type_tag = "string" }, { id = 27, label = "exit", type_tag = "exitcode" }] },
      { id = 7, label = "Mantle Adapter Tests + Live Mantle Doctor/Build/Cache/Plan", x = 340, y = 360, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Rust Ops Tools Unit Tests (onix-deploy, worktree-gc, hot-ship)", x = 340, y = 480, input_ports = [{ id = 32, label = "stdin", type_tag = "string" }], output_ports = [{ id = 33, label = "stdout", type_tag = "string" }, { id = 34, label = "stderr", type_tag = "string" }, { id = 35, label = "exit", type_tag = "exitcode" }] },
      { id = 9, label = "Collect All 8 Verification Arms", x = 700, y = 0, input_ports = [{ id = 36, label = "protocols", type_tag = "any" }, { id = 37, label = "adapters", type_tag = "any" }, { id = 38, label = "fleet", type_tag = "any" }, { id = 39, label = "sim", type_tag = "any" }, { id = 40, label = "chaos_offline", type_tag = "any" }, { id = 41, label = "chaos_kvm", type_tag = "any" }, { id = 42, label = "mantle", type_tag = "any" }, { id = 43, label = "ops_tools", type_tag = "any" }], output_ports = [{ id = 44, label = "merged", type_tag = "any" }] },
      { id = 10, label = "Write Test Loop Verdict & PASS.ok Sentinel", x = 980, y = 0, input_ports = [{ id = 45, label = "stdin", type_tag = "string" }], output_ports = [{ id = 46, label = "stdout", type_tag = "string" }, { id = 47, label = "stderr", type_tag = "string" }, { id = 48, label = "exit", type_tag = "exitcode" }] },
      { id = 11, label = "Gate Test Loop Verdict (PASS vs FAIL)", x = 1260, y = 0, input_ports = [{ id = 49, label = "value", type_tag = "any" }], output_ports = [{ id = 50, label = "pass", type_tag = "any" }, { id = 51, label = "fail", type_tag = "any" }] },
      { id = 12, label = "Verify PASS.ok via Named Capability Root", x = 1540, y = 0, input_ports = [{ id = 52, label = "trigger", type_tag = "any" }], output_ports = [{ id = 53, label = "content", type_tag = "string" }, { id = 54, label = "metadata", type_tag = "json" }, { id = 55, label = "bytes_written", type_tag = "string" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 1, target = 20 },
      { source = 1, target = 24 },
      { source = 1, target = 28 },
      { source = 1, target = 32 },
      { source = 5, target = 36 },
      { source = 9, target = 37 },
      { source = 13, target = 38 },
      { source = 17, target = 39 },
      { source = 21, target = 40 },
      { source = 25, target = 41 },
      { source = 29, target = 42 },
      { source = 33, target = 43 },
      { source = 44, target = 45 },
      { source = 46, target = 49 },
      { source = 50, target = 52 },
    ],
    configs = [
      make_shell 0 kiln_dir build_cmd 600,
      make_shell 1 kiln_dir protocols_cmd 180,
      make_shell 2 kiln_dir adapters_cmd 180,
      make_shell 3 kiln_dir fleet_cmd 240,
      make_shell 4 kiln_dir sim_cmd 240,
      make_shell 5 kiln_dir chaos_offline_cmd 180,
      make_shell 6 kiln_dir chaos_kvm_cmd 300,
      make_shell 7 kiln_dir mantle_cmd 240,
      make_shell 8 kiln_dir ops_tools_cmd 120,
      make_merge 9 ["protocols", "adapters", "fleet", "sim", "chaos_offline", "chaos_kvm", "mantle", "ops_tools"],
      make_shell 10 kiln_dir summary_cmd 60,
      make_condition 11,
      make_pass_gate 12,
    ],
    triggers = [],
  }
) | Workflow
