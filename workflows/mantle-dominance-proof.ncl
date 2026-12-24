# Reusable 5-Axis Mantle Dominance Proof & Monotonic Baseline Ratchet DAG.
#
# Executes pure-Nushell zero-Nix preflight followed by 4 parallel dominance-proof
# arms (formal proofs + TCB, adversarial repro + Landlock, live 2-host Ed25519
# quorum + FastCDC/Merkle delta, and zero-Nix self-hosting store + macro bench),
# joining via Merge(collect) to seal `DOMINANCE_VERDICT=PASS`.
#
# Validate with:
#   nickel typecheck workflows/mantle-dominance-proof.ncl
#   nickel export workflows/mantle-dominance-proof.ncl >/dev/null
#   lattice lint --strict workflows/mantle-dominance-proof.ncl
#   lattice sim --all-branches workflows/mantle-dominance-proof.ncl
#   lattice import workflows/mantle-dominance-proof.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let mantle_dir = "/home/brittonr/git/OnixResearch/mantle" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_verdict_condition = S.make_verdict_condition in
let nu_paths =
  "let git_root = ($env.ONIX_GIT_ROOT? | default \"/home/brittonr/git\"); let mantle_dir = ($env.MANTLE_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"mantle\")); let out_root = (($env.MANTLE_RATCHET_OUT_ROOT? | default \"/tmp/mantle-ratchet\") | path join \"dominance\"); let peers_file = ($env.MANTLE_CAS_PEERS_FILE? | default \"/etc/kiln/mantle-cas-peers.json\"); let quorum_host = ($env.MANTLE_QUORUM_HOST? | default \"britton-desktop\");"
in
let preflight_cmd =
  "nu -c '%{nu_paths} if not ($mantle_dir | path exists) { error make { msg: $\"missing mantle repo root: ($mantle_dir)\" } }; mkdir $out_root; cd $mantle_dir; let res = (^nu benchmarks/mantle_shell.nu --check --json | complete); if $res.exit_code != 0 { print -e $res.stderr; error make { msg: \"mantle_shell.nu --check failed\" } }; let doc = ($res.stdout | from json); if (not ($doc.ok? | default false)) or (($doc.nix_invocations? | default (-1)) != 0) { error make { msg: \"dominance preflight zero-Nix invariant failed\" } }; $res.stdout | save -f ($out_root | path join \"preflight.json\"); print \"DOMINANCE_PREFLIGHT=PASS\"'"
in
let arm_proofs_tcb_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $mantle_dir; let r = (^nu benchmarks/dominance_proof.nu --mode proofs-tcb --ratchet --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"dominance_proof.nu proofs-tcb failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default ($doc.passed? | default false)); let nix_inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"proofs-tcb dominance arm failed or invoked legacy Nix\" } }; { arm: \"proofs_tcb\", ok: true, nix_invocations: $nix_inv, receipt: $doc } | to json --indent 2 | save -f ($out_root | path join \"proofs-tcb.json\"); print \"ARM_PROOFS_TCB=PASS\"'"
in
let arm_adversarial_repro_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $mantle_dir; let r = (^nu benchmarks/dominance_proof.nu --mode adversarial-repro --ratchet --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"dominance_proof.nu adversarial-repro failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default ($doc.passed? | default false)); let nix_inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"adversarial-repro dominance arm failed or invoked legacy Nix\" } }; { arm: \"adversarial_repro\", ok: true, nix_invocations: $nix_inv, receipt: $doc } | to json --indent 2 | save -f ($out_root | path join \"adversarial-repro.json\"); print \"ARM_ADVERSARIAL_REPRO=PASS\"'"
in
let arm_fleet_quorum_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $mantle_dir; let r = (^nu benchmarks/dominance_proof.nu --mode fleet-quorum-delta --peers $peers_file --host $quorum_host --ratchet --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"dominance_proof.nu fleet-quorum-delta failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default ($doc.passed? | default false)); let nix_inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"fleet-quorum-delta dominance arm failed or invoked legacy Nix\" } }; { arm: \"fleet_quorum_delta\", ok: true, nix_invocations: $nix_inv, receipt: $doc } | to json --indent 2 | save -f ($out_root | path join \"fleet-quorum-delta.json\"); print \"ARM_FLEET_QUORUM_DELTA=PASS\"'"
in
let arm_zero_nix_store_cmd =
  "nu -c '%{nu_paths} mkdir $out_root; cd $mantle_dir; let r = (^nu benchmarks/dominance_proof.nu --mode zero-nix-store --ratchet --json | complete); if $r.exit_code != 0 { print -e $r.stderr; error make { msg: \"dominance_proof.nu zero-nix-store failed\" } }; let doc = ($r.stdout | from json); let ok = ($doc.ok? | default ($doc.passed? | default false)); let nix_inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); if (not $ok) or ($nix_inv != 0) { error make { msg: \"zero-nix-store dominance arm failed or invoked legacy Nix\" } }; { arm: \"zero_nix_store\", ok: true, nix_invocations: $nix_inv, receipt: $doc } | to json --indent 2 | save -f ($out_root | path join \"zero-nix-store.json\"); print \"ARM_ZERO_NIX_STORE=PASS\"'"
in
let seal_cmd =
  "nu -c '%{nu_paths} let files = [\"preflight.json\" \"proofs-tcb.json\" \"adversarial-repro.json\" \"fleet-quorum-delta.json\" \"zero-nix-store.json\"]; mut all_ok = true; mut total_nix_invocations = 0; for f in $files { let p = ($out_root | path join $f); if not ($p | path exists) { $all_ok = false } else { let doc = (open $p); let ok = ($doc.ok? | default ($doc.passed? | default false)); let inv = ($doc.nix_invocations? | default ($doc.total_nix_invocations? | default 0)); $total_nix_invocations = ($total_nix_invocations + $inv); if (not $ok) or ($inv != 0) { $all_ok = false } } }; let verdict = (if $all_ok and ($total_nix_invocations == 0) { \"PASS\" } else { \"FAIL\" }); let text = $\"DOMINANCE_VERDICT=($verdict)\\narms=4/4\\nnix_invocations=($total_nix_invocations)\\n\"; $text | save -f ($out_root | path join \"DOMINANCE_VERDICT.txt\"); print -n $text'"
in
let pass_sink_cmd =
  "nu -c '%{nu_paths} let p = ($out_root | path join \"DOMINANCE_VERDICT.txt\"); if not ($p | path exists) { error make { msg: \"missing DOMINANCE_VERDICT.txt\" } }; print -n (open --raw $p)'"
in
let fail_sink_cmd =
  "nu -c '%{nu_paths} print -e \"DOMINANCE_VERDICT=FAIL: one or more 5-axis dominance proof ratchets failed\"; exit 1'"
in
(
  {
    meta = {
      name = "mantle-dominance-proof",
      description = "Reusable 5-Axis Mantle Dominance Proof & Monotonic Baseline Ratchet DAG: runs zero-Nix preflight and 4 parallel proof arms (proofs-tcb, adversarial-repro, fleet-quorum-delta, zero-nix-store), collects receipts, and seals DOMINANCE_VERDICT=PASS.",
      created = "2026-12-23T23:00:00+00:00",
      modified = "2026-12-23T23:00:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Zero-Nix Mantle Shell", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Arm 1: Formal Proofs & TCB Ratchets", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Arm 2: Adversarial Repro & Landlock", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Arm 3: Live 2-Host Ed25519 Quorum & FastCDC/Merkle Delta", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Arm 4: Zero-Nix Self-Hosting Store & Macro Bench", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Collect 5-Axis Dominance Proof Arm Receipts", x = 760, y = 0, input_ports = [{ id = 20, label = "proofs_tcb", type_tag = "any" }, { id = 21, label = "adversarial_repro", type_tag = "any" }, { id = 22, label = "fleet_quorum_delta", type_tag = "any" }, { id = 23, label = "zero_nix_store", type_tag = "any" }], output_ports = [{ id = 24, label = "merged", type_tag = "any" }] },
      { id = 6, label = "Seal Dominance Proof Receipt & Emit DOMINANCE_VERDICT", x = 1120, y = 0, input_ports = [{ id = 25, label = "stdin", type_tag = "string" }], output_ports = [{ id = 26, label = "stdout", type_tag = "string" }, { id = 27, label = "stderr", type_tag = "string" }, { id = 28, label = "exit", type_tag = "exitcode" }] },
      { id = 7, label = "Gate DOMINANCE_VERDICT (PASS vs FAIL)", x = 1440, y = 0, input_ports = [{ id = 29, label = "value", type_tag = "any" }], output_ports = [{ id = 30, label = "pass", type_tag = "any" }, { id = 31, label = "fail", type_tag = "any" }] },
      { id = 8, label = "Emit Sealed Dominance PASS Receipt", x = 1760, y = -80, input_ports = [{ id = 32, label = "stdin", type_tag = "string" }], output_ports = [{ id = 33, label = "stdout", type_tag = "string" }, { id = 34, label = "stderr", type_tag = "string" }, { id = 35, label = "exit", type_tag = "exitcode" }] },
      { id = 9, label = "Abort On Dominance Proof Failure", x = 1760, y = 80, input_ports = [{ id = 36, label = "stdin", type_tag = "string" }], output_ports = [{ id = 37, label = "stdout", type_tag = "string" }, { id = 38, label = "stderr", type_tag = "string" }, { id = 39, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 20 },
      { source = 9, target = 21 },
      { source = 13, target = 22 },
      { source = 17, target = 23 },
      { source = 24, target = 25 },
      { source = 26, target = 29 },
      { source = 30, target = 32 },
      { source = 31, target = 36 },
    ],
    configs = [
      make_shell 0 mantle_dir preflight_cmd 60,
      make_shell 1 mantle_dir arm_proofs_tcb_cmd 300,
      make_shell 2 mantle_dir arm_adversarial_repro_cmd 300,
      make_shell 3 mantle_dir arm_fleet_quorum_cmd 180,
      make_shell 4 mantle_dir arm_zero_nix_store_cmd 180,
      make_merge 5 ["proofs_tcb", "adversarial_repro", "fleet_quorum_delta", "zero_nix_store"],
      make_shell 6 mantle_dir seal_cmd 60,
      make_verdict_condition 7 "DOMINANCE_VERDICT",
      make_shell 8 mantle_dir pass_sink_cmd 30,
      make_shell 9 mantle_dir fail_sink_cmd 30,
    ],
    triggers = [],
  }
) | Workflow
