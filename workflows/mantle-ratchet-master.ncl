# Reusable Composable Master Ratchet DAG for Mantle Zero-Nix, Dominance, KOVA & Distributed CA Store Plane Proofs.
#
# Composes `mantle-nix-elimination-ratchet`, `mantle-dominance-proof`,
# `mantle-octet-vein-aspen-ratchet`, and `mantle-distributed-ca-ratchet`
# (`arm_distributed_ca_plane`) in parallel via native Lattice `subworkflow`
# nodes (`make_subworkflow_with_output`), joins them with `Merge(collect)`,
# classifies the ratchet delta (`monotonic_tightened_or_unchanged` vs
# `ceiling_exception_requested`), routes through a conditional durable non-self
# Basalt/UCAN `Approval` bypass (`prohibit_self_approval = true`), rejoins
# deadlock-free via `Merge(first)`, seals `MANTLE_MASTER_VERDICT=PASS`, and
# gates via `Condition`.
#
# Includes an enabled 6-hour recurring schedule trigger (`mantle-ratchet-master-6h`)
# with non-overlapping execution for continuous end-to-end master ratcheting.
#
# Validate with:
#   nickel typecheck workflows/mantle-ratchet-master.ncl
#   nickel export workflows/mantle-ratchet-master.ncl >/dev/null
#   lattice lint --strict workflows/mantle-ratchet-master.ncl
#   lattice sim --all-branches workflows/mantle-ratchet-master.ncl
#   lattice import workflows/mantle-ratchet-master.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let work_dir = "/tmp" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = S.make_verdict_condition in
let make_subworkflow = S.make_subworkflow_with_output in
let nu_paths =
  "let git_root = ($env.ONIX_GIT_ROOT? | default \"/home/brittonr/git\"); let mantle_dir = ($env.MANTLE_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"mantle\")); let kiln_dir = ($env.KILN_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"kiln\")); let onix_core_dir = ($env.ONIX_CORE_REPO_DIR? | default ($git_root | path join \"onix-core\")); let out_base = ($env.MANTLE_RATCHET_OUT_ROOT? | default \"/tmp/mantle-ratchet\"); let out_master = ($out_base | path join \"master\");"
in
let preflight_cmd =
  "nu -c '%{nu_paths} for d in [$mantle_dir $kiln_dir $onix_core_dir] { if not ($d | path exists) { error make { msg: $\"missing repo root: ($d)\" } } }; mkdir $out_master; cd $kiln_dir; print \"MANTLE_MASTER_PREFLIGHT=PASS\"'"
in
let classify_delta_cmd =
  "nu -c '%{nu_paths} mkdir $out_master; let nix_v = ($out_base | path join \"nix-elimination\" \"NIX_RATCHET_VERDICT.txt\"); let dom_v = ($out_base | path join \"dominance\" \"DOMINANCE_VERDICT.txt\"); let kova_v = ($out_base | path join \"kova\" \"KOVA_VERDICT.txt\"); let ca_v = ($out_base | path join \"distributed-ca\" \"CA_PLANE_VERDICT.txt\"); if (not ($nix_v | path exists)) or (not ($dom_v | path exists)) or (not ($kova_v | path exists)) or (not ($ca_v | path exists)) { error make { msg: \"missing child subworkflow verdict receipts\" } }; let nix_txt = (open --raw $nix_v); let dom_txt = (open --raw $dom_v); let kova_txt = (open --raw $kova_v); let ca_txt = (open --raw $ca_v); if (not ($nix_txt | str contains \"NIX_RATCHET_VERDICT=PASS\")) or (not ($dom_txt | str contains \"DOMINANCE_VERDICT=PASS\")) or (not ($kova_txt | str contains \"KOVA_VERDICT=PASS\")) or (not ($ca_txt | str contains \"CA_PLANE_VERDICT=PASS\")) { error make { msg: \"one or more child subworkflows did not emit PASS\" } }; let exc = ($env.MANTLE_RATCHET_CEILING_EXCEPTION? | default \"0\"); let cls = (if $exc == \"1\" { \"ceiling_exception_requested\" } else { \"monotonic_tightened_or_unchanged\" }); let out_line = $\"RATCHET_DELTA_CLASS=($cls)\\n\"; $out_line | save -f ($out_master | path join \"RATCHET_DELTA_CLASS.txt\"); print -n $out_line'"
in
let seal_cmd =
  "nu -c '%{nu_paths} let cls_file = ($out_master | path join \"RATCHET_DELTA_CLASS.txt\"); let nix_v = ($out_base | path join \"nix-elimination\" \"NIX_RATCHET_VERDICT.txt\"); let dom_v = ($out_base | path join \"dominance\" \"DOMINANCE_VERDICT.txt\"); let kova_v = ($out_base | path join \"kova\" \"KOVA_VERDICT.txt\"); let ca_v = ($out_base | path join \"distributed-ca\" \"CA_PLANE_VERDICT.txt\"); let ok = (($cls_file | path exists) and ($nix_v | path exists) and ($dom_v | path exists) and ($kova_v | path exists) and ($ca_v | path exists) and ((open --raw $nix_v) | str contains \"NIX_RATCHET_VERDICT=PASS\") and ((open --raw $dom_v) | str contains \"DOMINANCE_VERDICT=PASS\") and ((open --raw $kova_v) | str contains \"KOVA_VERDICT=PASS\") and ((open --raw $ca_v) | str contains \"CA_PLANE_VERDICT=PASS\")); let verdict = (if $ok { \"PASS\" } else { \"FAIL\" }); let text = $\"MANTLE_MASTER_VERDICT=($verdict)\\nsubworkflows=4/4\\napproval_bypass_ready=true\\n\"; $text | save -f ($out_master | path join \"MANTLE_MASTER_VERDICT.txt\"); print -n $text'"
in
let pass_sink_cmd =
  "nu -c '%{nu_paths} let p = ($out_master | path join \"MANTLE_MASTER_VERDICT.txt\"); if not ($p | path exists) { error make { msg: \"missing MANTLE_MASTER_VERDICT.txt\" } }; print -n (open --raw $p)'"
in
let fail_sink_cmd =
  "nu -c '%{nu_paths} print -e \"MANTLE_MASTER_VERDICT=FAIL: master ratchet gate failed\"; exit 1'"
in
let approval_cfg =
  S.base_node_config
  & {
    node_id = 8,
    kind = "approval",
    runtime_kind = "approval",
    runtime_key = "default",
    approval = [
      {
        gate_id = "mantle-ratchet-ceiling-exception",
        safe_summary = "Sign off explicit monotonic ratchet ceiling exception before sealing Mantle Ratchet Master verdict.",
        selected_input_ports = ["ratchet_delta_context"],
        required_artifacts = [],
        authority = {
          profile = "basalt_ucan_verified",
          local_actors = [],
          accepted_abilities = ["approve", "reject"],
          prohibit_self_approval = true,
          delegated_policy_reference = "contracts/policy.ncl",
        },
        expiry = {
          decision_ttl_millis = 86400000,
          resume_ttl_millis = 3600000,
          approval_must_be_fresh_at_resume = true,
          clock_source = "utc_wall_clock",
        },
        reason = {
          required = true,
          identity_bound = true,
          max_bytes = 2048,
        },
        resume = {
          values = [
            { name = "approval_receipt_digest", type_tag = "string" },
          ],
          credential_bindings = ["basalt_ucan_signer"],
        },
        terminal = {
          on_rejection = "fail_workflow",
          on_expiry = "fail_workflow",
        },
        required_non_claims = [
          "human identity is not proven",
          "independent review is not proven",
          "Basalt or UCAN verifier correctness is not proven",
          "persistence under arbitrary host loss is not proven",
          "downstream effects are not proven exactly once",
          "production readiness and release eligibility are not proven",
        ],
      },
    ],
  }
in
let bypass_merge_cfg =
  S.base_node_config
  & {
    node_id = 9,
    kind = "merge",
    runtime_kind = "merge",
    runtime_key = "default",
    merge_policy = "first",
    merge_required_inputs = ["monotonic_fast_path", "signed_ceiling_exception"],
  }
in
(
  {
    meta = {
      name = "mantle-ratchet-master",
      description = "Reusable Composable Master DAG combining mantle-nix-elimination-ratchet, mantle-dominance-proof, mantle-octet-vein-aspen-ratchet, and mantle-distributed-ca-ratchet (arm_distributed_ca_plane) via 4 parallel subworkflows, Merge(collect), ratchet-delta classification, conditional durable non-self Basalt/UCAN Approval bypass joined via Merge(first), and MANTLE_MASTER_VERDICT gating.",
      created = "2026-12-23T23:00:00+00:00",
      modified = "2026-12-24T05:25:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Mantle Ratchet Master Context", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Subworkflow: Cross-Repo Nix Elimination Ratchet", x = 340, y = -240, input_ports = [{ id = 4, label = "input", type_tag = "string" }], output_ports = [{ id = 5, label = "result", type_tag = "string" }] },
      { id = 2, label = "Subworkflow: 5-Axis Mantle Dominance Proof", x = 340, y = -80, input_ports = [{ id = 6, label = "input", type_tag = "string" }], output_ports = [{ id = 7, label = "result", type_tag = "string" }] },
      { id = 3, label = "Subworkflow: Kiln Octet Vein Aspen Ratchet", x = 340, y = 80, input_ports = [{ id = 8, label = "input", type_tag = "string" }], output_ports = [{ id = 9, label = "result", type_tag = "string" }] },
      { id = 4, label = "arm_distributed_ca_plane", x = 340, y = 240, input_ports = [{ id = 10, label = "input", type_tag = "string" }], output_ports = [{ id = 11, label = "result", type_tag = "string" }] },
      { id = 5, label = "Collect Nix-Ratchet, Dominance, KOVA & Distributed CA Subworkflows", x = 720, y = 0, input_ports = [{ id = 12, label = "nix_elimination_ratchet", type_tag = "any" }, { id = 13, label = "dominance_proof", type_tag = "any" }, { id = 14, label = "octet_vein_aspen_ratchet", type_tag = "any" }, { id = 15, label = "arm_distributed_ca_plane", type_tag = "any" }], output_ports = [{ id = 16, label = "merged", type_tag = "any" }] },
      { id = 6, label = "Classify Ratchet Delta (monotonic vs ceiling exception)", x = 1060, y = 0, input_ports = [{ id = 17, label = "stdin", type_tag = "string" }], output_ports = [{ id = 18, label = "stdout", type_tag = "string" }, { id = 19, label = "stderr", type_tag = "string" }, { id = 20, label = "exit", type_tag = "exitcode" }] },
      { id = 7, label = "Route Conditional Ceiling-Exception Approval Bypass", x = 1400, y = 0, input_ports = [{ id = 21, label = "value", type_tag = "any" }], output_ports = [{ id = 22, label = "monotonic_tightened_or_unchanged", type_tag = "any" }, { id = 23, label = "ceiling_exception_requested", type_tag = "any" }] },
      { id = 8, label = "Durable Ceiling-Exception Approval (Non-Self Basalt/UCAN)", x = 1740, y = 120, input_ports = [{ id = 24, label = "ratchet_delta_context", type_tag = "any" }], output_ports = [{ id = 25, label = "approved", type_tag = "any" }] },
      { id = 9, label = "Join Monotonic Fast-Path or Signed Exception (Merge First)", x = 2080, y = 0, input_ports = [{ id = 26, label = "monotonic_fast_path", type_tag = "any" }, { id = 27, label = "signed_ceiling_exception", type_tag = "any" }], output_ports = [{ id = 28, label = "merged", type_tag = "any" }] },
      { id = 10, label = "Seal Mantle Ratchet Master Verdict", x = 2400, y = 0, input_ports = [{ id = 29, label = "stdin", type_tag = "string" }], output_ports = [{ id = 30, label = "stdout", type_tag = "string" }, { id = 31, label = "stderr", type_tag = "string" }, { id = 32, label = "exit", type_tag = "exitcode" }] },
      { id = 11, label = "Gate MANTLE_MASTER_VERDICT (PASS vs FAIL)", x = 2720, y = 0, input_ports = [{ id = 33, label = "value", type_tag = "any" }], output_ports = [{ id = 34, label = "pass", type_tag = "any" }, { id = 35, label = "fail", type_tag = "any" }] },
      { id = 12, label = "Emit Sealed Mantle Master PASS Receipt", x = 3040, y = -80, input_ports = [{ id = 36, label = "stdin", type_tag = "string" }], output_ports = [{ id = 37, label = "stdout", type_tag = "string" }, { id = 38, label = "stderr", type_tag = "string" }, { id = 39, label = "exit", type_tag = "exitcode" }] },
      { id = 13, label = "Abort On Mantle Master Ratchet Failure", x = 3040, y = 80, input_ports = [{ id = 40, label = "stdin", type_tag = "string" }], output_ports = [{ id = 41, label = "stdout", type_tag = "string" }, { id = 42, label = "stderr", type_tag = "string" }, { id = 43, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 6 },
      { source = 1, target = 8 },
      { source = 1, target = 10 },
      { source = 5, target = 12 },
      { source = 7, target = 13 },
      { source = 9, target = 14 },
      { source = 11, target = 15 },
      { source = 16, target = 17 },
      { source = 18, target = 21 },
      { source = 22, target = 26 },
      { source = 23, target = 24 },
      { source = 25, target = 27 },
      { source = 28, target = 29 },
      { source = 30, target = 33 },
      { source = 34, target = 36 },
      { source = 35, target = 40 },
    ],
    configs = [
      make_shell 0 work_dir preflight_cmd 60,
      make_subworkflow 1 "mantle-nix-elimination-ratchet" "stdout",
      make_subworkflow 2 "mantle-dominance-proof" "stdout",
      make_subworkflow 3 "mantle-octet-vein-aspen-ratchet" "stdout",
      make_subworkflow 4 "mantle-distributed-ca-ratchet" "stdout",
      make_merge 5 ["nix_elimination_ratchet", "dominance_proof", "octet_vein_aspen_ratchet", "arm_distributed_ca_plane"],
      make_shell 6 work_dir classify_delta_cmd 60,
      make_condition 7 [
        { label = "monotonic_tightened_or_unchanged", predicate = "contains:RATCHET_DELTA_CLASS=monotonic_tightened_or_unchanged" },
        { label = "ceiling_exception_requested", predicate = "contains:RATCHET_DELTA_CLASS=ceiling_exception_requested" },
      ],
      approval_cfg,
      bypass_merge_cfg,
      make_shell 10 work_dir seal_cmd 60,
      make_verdict_condition 11 "MANTLE_MASTER_VERDICT",
      make_shell 12 work_dir pass_sink_cmd 30,
      make_shell 13 work_dir fail_sink_cmd 30,
    ],
    triggers = [
      {
        id = "mantle-ratchet-master-6h",
        workflow_name = "mantle-ratchet-master",
        enabled = true,
        kind = "schedule",
        webhook_method = "",
        webhook_path = "",
        webhook_content_types = [],
        auth_kind = "none",
        auth_provider = "",
        auth_key = "",
        auth_field = [],
        auth_header = "",
        schedule_interval_secs = 21600,
        schedule_next_run_epoch_ms = 0,
        schedule_missed_run_policy = "skip",
        input_bindings = [],
        overlap_policy = "forbid",
        idempotency_policy = "none",
        idempotency_json_pointer = "",
      },
    ],
  }
) | Workflow
