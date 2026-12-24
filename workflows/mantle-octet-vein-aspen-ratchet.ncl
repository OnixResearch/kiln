# Reusable Kiln x Octet x Vein x Aspen Zero-Nix Ratchet Gate DAG.
#
# Executes pure-Nushell zero-Nix preflight followed by 3 parallel control-plane
# pillar gates (Octet pure-core & TCB seam hygiene, Vein Rust<->Nickel contract
# & workflow parity, and Aspen direct-LAN RFC1918 topology & live healthy-peer
# projection), joins via Merge(collect), enforces Kiln 6/6 zero-Nix ratchet
# hygiene, seals `KOVA_VERDICT=PASS`, and gates via `Condition` with wired
# `pass` and `fail` terminal sinks.
#
# Includes an enabled 2-hour recurring schedule trigger (`mantle-kova-ratchet-2h`)
# with non-overlapping execution for continuous KOVA ratcheting.
#
# Validate with:
#   nickel typecheck workflows/mantle-octet-vein-aspen-ratchet.ncl
#   nickel export workflows/mantle-octet-vein-aspen-ratchet.ncl >/dev/null
#   lattice lint --strict workflows/mantle-octet-vein-aspen-ratchet.ncl
#   lattice sim --all-branches workflows/mantle-octet-vein-aspen-ratchet.ncl
#   lattice import workflows/mantle-octet-vein-aspen-ratchet.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let work_dir = "/tmp" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_verdict_condition = S.make_verdict_condition in
let nu_paths =
  "let git_root = ($env.ONIX_GIT_ROOT? | default \"/home/brittonr/git\"); let mantle_dir = ($env.MANTLE_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"mantle\")); let kiln_dir = ($env.KILN_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"kiln\")); let onix_core_dir = ($env.ONIX_CORE_REPO_DIR? | default ($git_root | path join \"onix-core\")); let out_root = (($env.MANTLE_RATCHET_OUT_ROOT? | default \"/tmp/mantle-ratchet\") | path join \"kova\"); let peers_file = ($env.MANTLE_CAS_PEERS_FILE? | default ($env.MANTLE_CAS_PEERS? | default \"/etc/kiln/mantle-cas-peers.json\"));"
in
let preflight_cmd =
  "nu -c '%{nu_paths} if not ($kiln_dir | path exists) { error make { msg: $\"missing kiln repo root: ($kiln_dir)\" } }; mkdir $out_root; cd $kiln_dir; let res = (^nu scripts/octet_vein_aspen_ratchet.nu --check-only --peers $peers_file --kiln-repo $kiln_dir --mantle-repo $mantle_dir --onix-core-repo $onix_core_dir --json | complete); if $res.exit_code != 0 { print -e $res.stderr; error make { msg: \"octet_vein_aspen_ratchet.nu --check-only failed\" } }; let doc = ($res.stdout | from json); if (not ($doc.ok? | default false)) or (($doc.nix_invocations? | default (-1)) != 0) { error make { msg: \"kova preflight zero-Nix invariant failed\" } }; $res.stdout | save -f ($out_root | path join \"preflight.json\"); print \"KOVA_PREFLIGHT=PASS\"'"
in
let octet_gate_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $kiln_dir; let r = (^nu scripts/octet_vein_aspen_ratchet.nu --pillar octet --kiln-repo $kiln_dir --mantle-repo $mantle_dir --onix-core-repo $onix_core_dir --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"octet pure-core seam gate failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default false); let nix_inv = ($doc.nix_invocations? | default (-1)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"octet gate reported failure or nonzero nix_invocations\" } }; $r.stdout | save -f ($out_root | path join \"octet-gate.json\"); print \"ARM_OCTET_GATE=PASS\"'"
in
let vein_gate_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $kiln_dir; let r = (^nu scripts/octet_vein_aspen_ratchet.nu --pillar vein --kiln-repo $kiln_dir --mantle-repo $mantle_dir --onix-core-repo $onix_core_dir --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"vein rust-nickel parity gate failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default false); let nix_inv = ($doc.nix_invocations? | default (-1)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"vein gate reported failure or nonzero nix_invocations\" } }; $r.stdout | save -f ($out_root | path join \"vein-gate.json\"); print \"ARM_VEIN_GATE=PASS\"'"
in
let aspen_gate_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $kiln_dir; let peers_out = ($out_root | path join \"healthy-peers.json\"); let r = (^nu scripts/octet_vein_aspen_ratchet.nu --pillar aspen --peers $peers_file --peers-out $peers_out --kiln-repo $kiln_dir --mantle-repo $mantle_dir --onix-core-repo $onix_core_dir --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"aspen direct-LAN topology and peer health gate failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default false); let nix_inv = ($doc.nix_invocations? | default (-1)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"aspen gate reported failure or nonzero nix_invocations\" } }; $r.stdout | save -f ($out_root | path join \"aspen-gate.json\"); print \"ARM_ASPEN_GATE=PASS\"'"
in
let seal_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $kiln_dir; let rk = (^nu scripts/octet_vein_aspen_ratchet.nu --pillar kiln --kiln-repo $kiln_dir --mantle-repo $mantle_dir --onix-core-repo $onix_core_dir --json | complete); let kiln_ok = ($rk.exit_code == 0); if $kiln_ok { $rk.stdout | save -f ($out_root | path join \"kiln-gate.json\") }; let files = [\"preflight.json\" \"octet-gate.json\" \"vein-gate.json\" \"aspen-gate.json\" \"kiln-gate.json\"]; mut all_ok = $kiln_ok; mut total_nix_invocations = 0; for f in $files { let p = ($out_root | path join $f); if not ($p | path exists) { $all_ok = false } else { let doc = (open $p); let ok = ($doc.ok? | default false); let inv = ($doc.nix_invocations? | default (-1)); $total_nix_invocations = ($total_nix_invocations + $inv); if (not $ok) or ($inv != 0) { $all_ok = false } } }; let verdict = (if $all_ok and ($total_nix_invocations == 0) { \"PASS\" } else { \"FAIL\" }); let text = $\"KOVA_VERDICT=($verdict)\\narms=3/3\\npillars=4/4\\nnix_invocations=($total_nix_invocations)\\n\"; $text | save -f ($out_root | path join \"KOVA_VERDICT.txt\"); print -n $text'"
in
let pass_sink_cmd =
  "nu -c '%{nu_paths} let p = ($out_root | path join \"KOVA_VERDICT.txt\"); if not ($p | path exists) { error make { msg: \"missing KOVA_VERDICT.txt\" } }; print -n (open --raw $p)'"
in
let fail_sink_cmd =
  "nu -c '%{nu_paths} print -e \"KOVA_VERDICT=FAIL: one or more Kiln x Octet x Vein x Aspen ratchet gates failed\"; exit 1'"
in
(
  {
    meta = {
      name = "mantle-octet-vein-aspen-ratchet",
      description = "Reusable Kiln x Octet x Vein x Aspen zero-Nix ratchet DAG: runs preflight and 3 parallel pillar gates (Octet pure-core seam hygiene, Vein Rust<->Nickel parity, Aspen RFC1918 direct-LAN topology & live healthy-peer projection), joins via Merge(collect), verifies Kiln 6/6 ratchet hygiene, and seals KOVA_VERDICT=PASS.",
      created = "2026-12-23T23:45:00+00:00",
      modified = "2026-12-24T05:10:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight KOVA Zero-Nix Context & Toolchain", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Octet Pure-Core & TCB Seam Gate", x = 360, y = -160, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Vein Rust-Nickel Contract & Workflow Parity Gate", x = 360, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Aspen Direct-LAN Topology & Live Peer Health Projection Gate", x = 360, y = 160, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Collect Octet, Vein & Aspen Pillar Gate Receipts", x = 760, y = 0, input_ports = [{ id = 16, label = "octet_gate", type_tag = "any" }, { id = 17, label = "vein_gate", type_tag = "any" }, { id = 18, label = "aspen_gate", type_tag = "any" }], output_ports = [{ id = 19, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Seal KOVA_VERDICT=PASS & Kiln Deploy Hygiene", x = 1100, y = 0, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Gate KOVA_VERDICT (PASS vs FAIL)", x = 1420, y = 0, input_ports = [{ id = 24, label = "value", type_tag = "any" }], output_ports = [{ id = 25, label = "pass", type_tag = "any" }, { id = 26, label = "fail", type_tag = "any" }] },
      { id = 7, label = "Emit Sealed KOVA Ratchet PASS Receipt", x = 1740, y = -80, input_ports = [{ id = 27, label = "stdin", type_tag = "string" }], output_ports = [{ id = 28, label = "stdout", type_tag = "string" }, { id = 29, label = "stderr", type_tag = "string" }, { id = 30, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Abort On KOVA Ratchet Violation", x = 1740, y = 80, input_ports = [{ id = 31, label = "stdin", type_tag = "string" }], output_ports = [{ id = 32, label = "stdout", type_tag = "string" }, { id = 33, label = "stderr", type_tag = "string" }, { id = 34, label = "exit", type_tag = "exitcode" }] },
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
      make_shell 0 work_dir preflight_cmd 60,
      make_shell 1 work_dir octet_gate_cmd 120,
      make_shell 2 work_dir vein_gate_cmd 120,
      make_shell 3 work_dir aspen_gate_cmd 120,
      make_merge 4 ["octet_gate", "vein_gate", "aspen_gate"],
      make_shell 5 work_dir seal_cmd 60,
      make_verdict_condition 6 "KOVA_VERDICT",
      make_shell 7 work_dir pass_sink_cmd 30,
      make_shell 8 work_dir fail_sink_cmd 30,
    ],
    triggers = [
      {
        id = "mantle-kova-ratchet-2h",
        workflow_name = "mantle-octet-vein-aspen-ratchet",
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
        schedule_interval_secs = 7200,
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
