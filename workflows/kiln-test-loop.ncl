# Typed Lattice 15-node parallel DAG for the Kiln + Cockpit + ChaosControl
# deterministic testing loop.
#
# Run with:
#   lattice import workflows/kiln-test-loop.ncl
#   lattice run --allow-local-effects --root kiln_test_loop=/tmp/kiln-test-loop kiln-test-loop
#
# Stages:
#   Node 0  : Compile & Clippy gate + build kiln-chaos-guest + pack deterministic KVM initrd
#   Nodes 1..7, 12..14 (parallel fan-out, 10 arms):
#     1: kiln-ui-core (OSC 7501/7577/7) + kiln-fleet-core unit tests
#     2: kiln-adapter-herdr + standalone kiln-adapter-rex conformance tests
#     3: kiln-fleet lib + service integration suite
#     4: kiln-sim deterministic fleet simulation, workflow lifecycle & diff parity
#     5: ChaosControl offline 64-seed campaign + BLAKE3 Evidence IR receipt
#     6: ChaosControl real KVM VMM exploration (--vcpus 1) + repeatability-gate
#     7: kiln-cockpit-gui unit tests (including Bombadil 1100-step & mobile 390x844 invariants)
#    12: Mantle adapter tests + live Mantle doctor/build/cache/plan
#    13: Cockpit mobile/desktop visual gate offline self-test (tools/check-cockpit-mobile.py --self-test)
#    14: onix-deploy guard & unit test suite (tools/tests/test_onix_deploy.py)
#   Node 8  : Merge(collect) all 10 parallel verification arms
#   Node 9  : Emit aggregated verdict & PASS.ok sentinel
#   Node 10 : Condition (TEST_LOOP_VERDICT=PASS vs FAIL)
#   Node 11 : File capability gate reading PASS.ok from root `kiln_test_loop`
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
let cockpit_dir = "/home/brittonr/git/OnixResearch/kiln-cockpit-gui" in
let out_root = "/tmp/kiln-test-loop" in
let chaos_kernel = "/nix/store/5aya7zvynanjw5mh3xvz40sga3zfsmn8-chaoscontrol-vmlinux/vmlinux" in
let ossl_prefix = "OSSL_DEV=$(ls -d /nix/store/*-openssl-3.5.9-dev 2>/dev/null | grep -v musl | head -n 1); OSSL_LIB=$(for d in /nix/store/*-openssl-3.5.9; do [ -e \"$d/lib/libssl.so\" ] && file -L \"$d/lib/libssl.so\" | grep -q x86-64 && echo \"$d\" && break; done); PKGCFG_BIN=$(ls -d /nix/store/*-pkg-config-wrapper-0.29.2 2>/dev/null | tail -n 1)/bin; export PATH=\"$HOME/.local/bin:$PKGCFG_BIN:$PATH\" OPENSSL_INCLUDE_DIR=\"$OSSL_DEV/include\" OPENSSL_LIB_DIR=\"$OSSL_LIB/lib\" PKG_CONFIG_PATH=\"$OSSL_DEV/lib/pkgconfig\" CARGO_TARGET_DIR=\"%{kiln_dir}/target\" CARGO_INCREMENTAL=0" in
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
  "set -euo pipefail; mkdir -p \"%{out_root}\"; rm -f \"%{out_root}/PASS.ok\" \"%{out_root}\"/arm-*.log; %{ossl_prefix}; cargo clippy --no-deps -p kiln-ui-core -p kiln-ci-core -p kiln-fleet-core -p kiln-adapter-herdr -p kiln-adapter-rex -p kiln-adapter-mantle -p kiln-sim -p kiln-fleet --all-targets -- -D warnings; cargo test --no-run --lib -p kiln-ui-core -p kiln-ci-core -p kiln-fleet-core; cargo test --no-run --lib -p kiln-adapter-herdr -p kiln-adapter-rex -p kiln-adapter-mantle; cargo test --no-run --lib -p kiln-fleet; cargo test --no-run -p kiln-fleet --test service; cargo test --no-run -p kiln-sim; CARGO_TARGET_DIR=\"%{kiln_dir}/verification/chaoscontrol/target\" cargo clippy --manifest-path \"%{kiln_dir}/verification/chaoscontrol/Cargo.toml\" --all-targets -- -D warnings; CARGO_TARGET_DIR=\"%{kiln_dir}/verification/chaoscontrol/target\" cargo build --release --manifest-path \"%{kiln_dir}/verification/chaoscontrol/Cargo.toml\"; chaoscontrol-explore pack-initrd --bundle-shared-libs --guest-bin \"%{kiln_dir}/verification/chaoscontrol/target/release/kiln-chaos-guest\" --output \"%{out_root}/kiln-chaos-guest.initrd\" --json > \"%{out_root}/initrd-pack.json\""
in
let protocols_cmd =
  "set -euo pipefail; %{ossl_prefix}; cargo test --lib -p kiln-ui-core -p kiln-ci-core -p kiln-fleet-core 2>&1 | tee \"%{out_root}/arm-protocols.log\""
in
let adapters_cmd =
  "set -euo pipefail; %{ossl_prefix}; cargo test --lib -p kiln-adapter-herdr -p kiln-adapter-rex 2>&1 | tee \"%{out_root}/arm-adapters.log\""
in
let fleet_cmd =
  "set -euo pipefail; %{ossl_prefix}; (cargo test --lib -p kiln-fleet && cargo test -p kiln-fleet --test service -- --test-threads=1) 2>&1 | tee \"%{out_root}/arm-fleet.log\""
in
let sim_cmd =
  "set -euo pipefail; %{ossl_prefix}; cargo test -p kiln-sim -- --test-threads=1 2>&1 | tee \"%{out_root}/arm-sim.log\""
in
let chaos_offline_cmd =
  "set -euo pipefail; \"%{kiln_dir}/verification/chaoscontrol/target/release/kiln-chaos-guest\" --campaign --seeds 64 --steps 120 --emit-evidence \"%{out_root}/chaos-offline-evidence.json\" > \"%{out_root}/arm-chaos-offline.log\" 2>&1 && grep -q '\"verdict\": \"PASS\"' \"%{out_root}/chaos-offline-evidence.json\" && echo CHAOS_OFFLINE=PASS"
in
let chaos_kvm_cmd =
  "set -euo pipefail; export PATH=\"$HOME/.local/bin:$PATH\"; rm -rf \"%{out_root}/kvm-explore\" \"%{out_root}/kvm-repeat\" \"%{out_root}/kvm-repeat-receipt.json\"; chaoscontrol-explore run --vcpus 1 --vms 1 --rounds 4 --branches 2 --ticks 80 --quantum 50 --seed 42 --kernel \"%{chaos_kernel}\" --initrd \"%{out_root}/kiln-chaos-guest.initrd\" --output \"%{out_root}/kvm-explore\" --json > \"%{out_root}/kvm-explore-summary.json\" 2>\"%{out_root}/arm-chaos-kvm.log\"; chaoscontrol-explore repeatability-gate --workload kiln-chaos-guest --kernel \"%{chaos_kernel}\" --initrd \"%{out_root}/kiln-chaos-guest.initrd\" --seed 42 --rounds 2 --branches 2 --ticks 60 --quantum 50 --vms 1 --output-root \"%{out_root}/kvm-repeat\" --receipt \"%{out_root}/kvm-repeat-receipt.json\" --json > \"%{out_root}/kvm-repeat-stdout.json\" 2>>\"%{out_root}/arm-chaos-kvm.log\"; echo CHAOS_KVM=PASS"
in
let cockpit_cmd =
  "set -euo pipefail; CARGO_TARGET_DIR=\"%{cockpit_dir}/target\" CARGO_INCREMENTAL=0 cargo test --lib --ignore-rust-version --locked 2>&1 | tee \"%{out_root}/arm-cockpit.log\""
in
let mantle_cmd =
  "set -euo pipefail; %{ossl_prefix}; (cargo test --lib -p kiln-adapter-mantle -p onix-kiln-cli && cargo test --lib -p kiln-web-service mantle && python3 -m unittest discover -s tools/tests -p 'test_onix_deploy.py') 2>&1 | tee \"%{out_root}/arm-mantle.log\"; MANTLE_BIN=$(command -v mantle || ls -1 /nix/store/*-mantle-*/bin/mantle 2>/dev/null | tail -n 1); BWRAP_BIN=$(command -v bwrap || ls -1 /nix/store/*-bubblewrap-*/bin/bwrap 2>/dev/null | tail -n 1); test -x \"$MANTLE_BIN\"; test -x \"$BWRAP_BIN\"; MROOT=\"%{out_root}/mantle-live\"; rm -rf \"$MROOT\"; mkdir -p \"$MROOT/store\" \"$MROOT/state\"; cargo build -p onix-kiln-cli --bin kiln >/dev/null; KILN_BIN=\"%{kiln_dir}/target/debug/kiln\"; test -x \"$KILN_BIN\"; PATH=\"$(dirname \"$MANTLE_BIN\"):$(dirname \"$BWRAP_BIN\"):$PATH\" \"$KILN_BIN\" mantle doctor --json --mantle \"$MANTLE_BIN\" --bwrap \"$BWRAP_BIN\" --store \"$MROOT/store\" --state-dir \"$MROOT/state\" > \"$MROOT/doctor.json\"; grep -q '\"ok\": true' \"$MROOT/doctor.json\"; PATH=\"$(dirname \"$MANTLE_BIN\"):$(dirname \"$BWRAP_BIN\"):$PATH\" \"$KILN_BIN\" mantle build --json --mantle \"$MANTLE_BIN\" --bwrap \"$BWRAP_BIN\" --store \"$MROOT/store\" --state-dir \"$MROOT/state\" --plan \"%{kiln_dir}/config/mantle-canary.ncl\" > \"$MROOT/build1.json\"; grep -q '\"outcome\": \"success\"' \"$MROOT/build1.json\"; grep -q '\"cache\": \"miss\"' \"$MROOT/build1.json\"; PATH=\"$(dirname \"$MANTLE_BIN\"):$(dirname \"$BWRAP_BIN\"):$PATH\" \"$KILN_BIN\" mantle build --json --mantle \"$MANTLE_BIN\" --bwrap \"$BWRAP_BIN\" --store \"$MROOT/store\" --state-dir \"$MROOT/state\" --plan \"%{kiln_dir}/config/mantle-canary.ncl\" > \"$MROOT/build2.json\"; grep -q '\"outcome\": \"success\"' \"$MROOT/build2.json\"; grep -q '\"cache\": \"local_hit\"' \"$MROOT/build2.json\"; SNIX_BUILD_BWRAP=\"$BWRAP_BIN\" \"$MANTLE_BIN\" --json --store \"$MROOT/store\" --state-dir \"$MROOT/state\" build --plan \"%{kiln_dir}/config/mantle-canary.ncl\" > \"$MROOT/plan.json\"; grep -q '\"schema\": \"crunch-build-plan-v1\"' \"$MROOT/plan.json\"; echo MANTLE_LIVE=PASS | tee -a \"%{out_root}/arm-mantle.log\""
in
let cockpit_mobile_cmd =
  "set -euo pipefail; python3 tools/check-cockpit-mobile.py --self-test --json | tee \"%{out_root}/arm-cockpit-mobile.log\" && grep -q '\"verdict\": \"PASS\"' \"%{out_root}/arm-cockpit-mobile.log\" && echo COCKPIT_MOBILE_SELFTEST=PASS"
in
let onix_deploy_cmd =
  "set -euo pipefail; python3 -m unittest tools/tests/test_onix_deploy.py 2>&1 | tee \"%{out_root}/arm-onix-deploy.log\" && echo ONIX_DEPLOY_TESTS=PASS"
in
let summary_cmd =
  "set -euo pipefail; test -s \"%{out_root}/initrd-pack.json\"; test -s \"%{out_root}/chaos-offline-evidence.json\"; test -s \"%{out_root}/kvm-explore-summary.json\"; test -s \"%{out_root}/kvm-repeat-receipt.json\"; test -s \"%{out_root}/mantle-live/build2.json\"; test -s \"%{out_root}/arm-cockpit-mobile.log\"; test -s \"%{out_root}/arm-onix-deploy.log\"; printf 'TEST_LOOP_VERDICT=PASS\\narms=10/10\\nchaos_offline=PASS\\nchaos_kvm=PASS\\nmantle=PASS\\ncockpit_mobile=PASS\\nonix_deploy=PASS\\n' | tee \"%{out_root}/PASS.ok\""
in
(
  {
    meta = {
      name = "kiln-test-loop",
      description = "Typed 15-node Lattice testing loop chaining Kiln core/adapters/fleet/sim, ChaosControl 64-seed offline campaign, ChaosControl real KVM VMM exploration + repeatability-gate, Cockpit GUI tests, Mantle live checks, Cockpit mobile visual gate self-test, and onix-deploy unit tests.",
      created = "2026-12-04T23:18:00+00:00",
      modified = "2026-12-05T17:50:00+00:00",
    },
    nodes = [
      { id = 0, label = "Compile, Clippy, Build ChaosControl Guest & Pack KVM Initrd", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Core & Terminal Protocols (OSC 7501/7577/7 + Fleet Core)", x = 340, y = -360, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Terminal Adapters (Herdr Core + Standalone Rex)", x = 340, y = -240, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Kiln Fleet Lib + 50-Test Service Integration Suite", x = 340, y = -120, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Kiln Sim Deterministic Fleet, Workflow & Parity Suite", x = 340, y = 0, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "ChaosControl Offline 64-Seed Campaign + BLAKE3 Evidence", x = 340, y = 120, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "ChaosControl Real KVM VMM Exploration + Repeatability Gate", x = 340, y = 240, input_ports = [{ id = 24, label = "stdin", type_tag = "string" }], output_ports = [{ id = 25, label = "stdout", type_tag = "string" }, { id = 26, label = "stderr", type_tag = "string" }, { id = 27, label = "exit", type_tag = "exitcode" }] },
      { id = 7, label = "Cockpit GUI Suite (253 Tests + Bombadil + Mobile 390px)", x = 340, y = 360, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 12, label = "Mantle Adapter Tests + Live Mantle Doctor/Build/Cache/Plan", x = 340, y = 480, input_ports = [{ id = 51, label = "stdin", type_tag = "string" }], output_ports = [{ id = 52, label = "stdout", type_tag = "string" }, { id = 53, label = "stderr", type_tag = "string" }, { id = 54, label = "exit", type_tag = "exitcode" }] },
      { id = 13, label = "Cockpit Mobile Visual Gate Offline Self-Test", x = 340, y = 600, input_ports = [{ id = 56, label = "stdin", type_tag = "string" }], output_ports = [{ id = 57, label = "stdout", type_tag = "string" }, { id = 58, label = "stderr", type_tag = "string" }, { id = 59, label = "exit", type_tag = "exitcode" }] },
      { id = 14, label = "Onix Deploy Guard & Unit Tests", x = 340, y = 720, input_ports = [{ id = 60, label = "stdin", type_tag = "string" }], output_ports = [{ id = 61, label = "stdout", type_tag = "string" }, { id = 62, label = "stderr", type_tag = "string" }, { id = 63, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Collect All 10 Verification Arms", x = 700, y = 0, input_ports = [{ id = 32, label = "protocols", type_tag = "any" }, { id = 33, label = "adapters", type_tag = "any" }, { id = 34, label = "fleet", type_tag = "any" }, { id = 35, label = "sim", type_tag = "any" }, { id = 36, label = "chaos_offline", type_tag = "any" }, { id = 37, label = "chaos_kvm", type_tag = "any" }, { id = 38, label = "cockpit", type_tag = "any" }, { id = 55, label = "mantle", type_tag = "any" }, { id = 64, label = "cockpit_mobile", type_tag = "any" }, { id = 65, label = "onix_deploy", type_tag = "any" }], output_ports = [{ id = 39, label = "merged", type_tag = "any" }] },
      { id = 9, label = "Write Test Loop Verdict & PASS.ok Sentinel", x = 980, y = 0, input_ports = [{ id = 40, label = "stdin", type_tag = "string" }], output_ports = [{ id = 41, label = "stdout", type_tag = "string" }, { id = 42, label = "stderr", type_tag = "string" }, { id = 43, label = "exit", type_tag = "exitcode" }] },
      { id = 10, label = "Gate Test Loop Verdict (PASS vs FAIL)", x = 1260, y = 0, input_ports = [{ id = 44, label = "value", type_tag = "any" }], output_ports = [{ id = 45, label = "pass", type_tag = "any" }, { id = 46, label = "fail", type_tag = "any" }] },
      { id = 11, label = "Verify PASS.ok via Named Capability Root", x = 1540, y = 0, input_ports = [{ id = 47, label = "trigger", type_tag = "any" }], output_ports = [{ id = 48, label = "content", type_tag = "string" }, { id = 49, label = "metadata", type_tag = "json" }, { id = 50, label = "bytes_written", type_tag = "string" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 1, target = 20 },
      { source = 1, target = 24 },
      { source = 1, target = 28 },
      { source = 1, target = 51 },
      { source = 1, target = 56 },
      { source = 1, target = 60 },
      { source = 5, target = 32 },
      { source = 9, target = 33 },
      { source = 13, target = 34 },
      { source = 17, target = 35 },
      { source = 21, target = 36 },
      { source = 25, target = 37 },
      { source = 29, target = 38 },
      { source = 52, target = 55 },
      { source = 57, target = 64 },
      { source = 61, target = 65 },
      { source = 39, target = 40 },
      { source = 41, target = 44 },
      { source = 45, target = 47 },
    ],
    configs = [
      make_shell 0 kiln_dir build_cmd 600,
      make_shell 1 kiln_dir protocols_cmd 180,
      make_shell 2 kiln_dir adapters_cmd 180,
      make_shell 3 kiln_dir fleet_cmd 240,
      make_shell 4 kiln_dir sim_cmd 240,
      make_shell 5 kiln_dir chaos_offline_cmd 180,
      make_shell 6 kiln_dir chaos_kvm_cmd 300,
      make_shell 7 cockpit_dir cockpit_cmd 300,
      make_shell 12 kiln_dir mantle_cmd 240,
      make_shell 13 kiln_dir cockpit_mobile_cmd 60,
      make_shell 14 kiln_dir onix_deploy_cmd 120,
      make_merge 8 ["protocols", "adapters", "fleet", "sim", "chaos_offline", "chaos_kvm", "cockpit", "mantle", "cockpit_mobile", "onix_deploy"],
      make_shell 9 kiln_dir summary_cmd 60,
      make_condition 10,
      make_pass_gate 11,
    ],
    triggers = [],
  }
) | Workflow
