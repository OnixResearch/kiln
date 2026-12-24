# Reusable Cross-Repo 6-Ratchet Monotonic Gate DAG for Zero-Nix Verification.
#
# Executes pure-Nushell monotonic ratchets in parallel across `OnixResearch/mantle`,
# `OnixResearch/kiln`, and `onixcomputer/onix-core`, verifying zero legacy Nix
# toolchain invocations (`nix_invocations == 0`) on every arm before sealing
# `NIX_RATCHET_VERDICT=PASS`.
#
# Includes a disabled-by-default 6-hour recurring schedule trigger
# (`mantle-nix-ratchet-6h`) that operators can enable for continuous ratcheting.
#
# Validate with:
#   nickel typecheck workflows/mantle-nix-elimination-ratchet.ncl
#   nickel export workflows/mantle-nix-elimination-ratchet.ncl >/dev/null
#   lattice lint --strict workflows/mantle-nix-elimination-ratchet.ncl
#   lattice sim --all-branches workflows/mantle-nix-elimination-ratchet.ncl
#   lattice import workflows/mantle-nix-elimination-ratchet.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let mantle_dir = "/home/brittonr/git/OnixResearch/mantle" in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let onix_core_dir = "/home/brittonr/git/onix-core" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_verdict_condition = S.make_verdict_condition in
let nu_paths =
  "let git_root = ($env.ONIX_GIT_ROOT? | default \"/home/brittonr/git\"); let mantle_dir = ($env.MANTLE_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"mantle\")); let kiln_dir = ($env.KILN_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"kiln\")); let onix_core_dir = ($env.ONIX_CORE_REPO_DIR? | default ($git_root | path join \"onix-core\")); let out_root = (($env.MANTLE_RATCHET_OUT_ROOT? | default \"/tmp/mantle-ratchet\") | path join \"nix-elimination\");"
in
let preflight_cmd =
  "nu -c '%{nu_paths} for d in [$mantle_dir $kiln_dir $onix_core_dir] { if not ($d | path exists) { error make { msg: $\"missing repo root: ($d)\" } } }; mkdir $out_root; cd $mantle_dir; let res = (^nu benchmarks/mantle_shell.nu --check --json | complete); if $res.exit_code != 0 { print -e $res.stderr; error make { msg: \"mantle_shell.nu --check failed\" } }; let doc = ($res.stdout | from json); if (not ($doc.ok? | default false)) or (($doc.nix_invocations? | default (-1)) != 0) { error make { msg: \"preflight zero-Nix invariant failed\" } }; $res.stdout | save -f ($out_root | path join \"preflight.json\"); print \"NIX_RATCHET_PREFLIGHT=PASS\"'"
in
let mantle_arm_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $mantle_dir; let r1 = (^nu benchmarks/nix_elimination_ratchet.nu --json | complete); if $r1.exit_code != 0 { print -e $r1.stderr; error make { msg: \"mantle nix_elimination_ratchet.nu failed\" } }; let doc = ($r1.stdout | from json); let ok = ($doc.ok? | default ($doc.passed? | default false)); let nix_inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"mantle ratchet reported failure or nonzero nix_invocations\" } }; let r2 = (^nu benchmarks/tcb_ratchet.nu | complete); if $r2.exit_code != 0 { print -e $r2.stderr; error make { msg: \"mantle tcb_ratchet.nu failed\" } }; { arm: \"mantle\", ok: true, nix_invocations: $nix_inv, nix_ratchet: $doc, tcb_ratchet_ok: true } | to json --indent 2 | save -f ($out_root | path join \"mantle-ratchet.json\"); print \"ARM_MANTLE_RATCHET=PASS\"'"
in
let kiln_arm_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $kiln_dir; let r = (^nu scripts/nix_elimination_ratchet.nu --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"kiln nix_elimination_ratchet.nu failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default false); let nix_inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"kiln ratchet reported failure or nonzero nix_invocations\" } }; { arm: \"kiln\", ok: true, nix_invocations: $nix_inv, receipt: $doc } | to json --indent 2 | save -f ($out_root | path join \"kiln-ratchet.json\"); print \"ARM_KILN_RATCHET=PASS\"'"
in
let onix_core_arm_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $onix_core_dir; let r = (^nu onixos/tools/verify-onixos-pure.nu --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"onix-core verify-onixos-pure.nu failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default ($doc.passed? | default false)); let nix_inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"onix-core pure verification reported failure or nonzero nix_invocations\" } }; { arm: \"onix-core\", ok: true, nix_invocations: $nix_inv, receipt: $doc } | to json --indent 2 | save -f ($out_root | path join \"onixos-ratchet.json\"); print \"ARM_ONIXOS_RATCHET=PASS\"'"
in
let aggregate_cmd =
  "nu -c '%{nu_paths} let files = [\"preflight.json\" \"mantle-ratchet.json\" \"kiln-ratchet.json\" \"onixos-ratchet.json\"]; mut all_ok = true; mut total_nix_invocations = 0; for f in $files { let p = ($out_root | path join $f); if not ($p | path exists) { $all_ok = false } else { let doc = (open $p); let ok = ($doc.ok? | default ($doc.passed? | default false)); let inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); $total_nix_invocations = ($total_nix_invocations + $inv); if (not $ok) or ($inv != 0) { $all_ok = false } } }; let verdict = (if $all_ok and ($total_nix_invocations == 0) { \"PASS\" } else { \"FAIL\" }); let text = $\"NIX_RATCHET_VERDICT=($verdict)\\narms=3/3\\nnix_invocations=($total_nix_invocations)\\n\"; $text | save -f ($out_root | path join \"NIX_RATCHET_VERDICT.txt\"); print -n $text'"
in
let pass_sink_cmd =
  "nu -c '%{nu_paths} let p = ($out_root | path join \"NIX_RATCHET_VERDICT.txt\"); if not ($p | path exists) { error make { msg: \"missing NIX_RATCHET_VERDICT.txt\" } }; print -n (open --raw $p)'"
in
let fail_sink_cmd =
  "nu -c '%{nu_paths} print -e \"NIX_RATCHET_VERDICT=FAIL: one or more cross-repo monotonic ratchets failed or invoked legacy Nix\"; exit 1'"
in
(
  {
    meta = {
      name = "mantle-nix-elimination-ratchet",
      description = "Reusable cross-repo 6-Ratchet Monotonic Gate DAG verifying zero-Nix toolchain preflight and parallel pure-Nushell ratchets across OnixResearch/mantle, OnixResearch/kiln, and onixcomputer/onix-core with nix_invocations == 0.",
      created = "2026-12-23T23:00:00+00:00",
      modified = "2026-12-23T23:00:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Zero-Nix Toolchain & 3-Repo Roots", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Arm Mantle: Nix Elimination & TCB Ratchets", x = 360, y = -160, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Arm Kiln: 6-Ratchet Monotonic Gate", x = 360, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Arm Onix-Core: Pure OnixOS Verification", x = 360, y = 160, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Collect 3-Repo Nix-Elimination Arm Receipts", x = 720, y = 0, input_ports = [{ id = 16, label = "mantle_ratchet", type_tag = "any" }, { id = 17, label = "kiln_ratchet", type_tag = "any" }, { id = 18, label = "onixos_ratchet", type_tag = "any" }], output_ports = [{ id = 19, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Aggregate Receipts & Emit NIX_RATCHET_VERDICT", x = 1040, y = 0, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Gate NIX_RATCHET_VERDICT (PASS vs FAIL)", x = 1360, y = 0, input_ports = [{ id = 24, label = "value", type_tag = "any" }], output_ports = [{ id = 25, label = "pass", type_tag = "any" }, { id = 26, label = "fail", type_tag = "any" }] },
      { id = 7, label = "Emit Sealed Nix-Ratchet PASS Receipt", x = 1680, y = -80, input_ports = [{ id = 27, label = "stdin", type_tag = "string" }], output_ports = [{ id = 28, label = "stdout", type_tag = "string" }, { id = 29, label = "stderr", type_tag = "string" }, { id = 30, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Abort On Nix-Ratchet Violation", x = 1680, y = 80, input_ports = [{ id = 31, label = "stdin", type_tag = "string" }], output_ports = [{ id = 32, label = "stdout", type_tag = "string" }, { id = 33, label = "stderr", type_tag = "string" }, { id = 34, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 5, target = 16 },
      { source = 9, target = 17 },
      { source = 13, target = 18 },
      { source = 19, target = 20 },
      { source = 21, target = 24 },
      { source = 25, target = 27 },
      { source = 26, target = 31 },
    ],
    configs = [
      make_shell 0 mantle_dir preflight_cmd 60,
      make_shell 1 mantle_dir mantle_arm_cmd 120,
      make_shell 2 kiln_dir kiln_arm_cmd 120,
      make_shell 3 onix_core_dir onix_core_arm_cmd 180,
      make_merge 4 ["mantle_ratchet", "kiln_ratchet", "onixos_ratchet"],
      make_shell 5 kiln_dir aggregate_cmd 60,
      make_verdict_condition 6 "NIX_RATCHET_VERDICT",
      make_shell 7 kiln_dir pass_sink_cmd 30,
      make_shell 8 kiln_dir fail_sink_cmd 30,
    ],
    triggers = [
      {
        id = "mantle-nix-ratchet-6h",
        workflow_name = "mantle-nix-elimination-ratchet",
        enabled = false,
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
