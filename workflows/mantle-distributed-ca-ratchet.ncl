# Reusable 12-Layer Distributed CA Store Plane Zero-Nix Ratchet DAG.
#
# Executes pure-Nushell `scripts/distributed_ca_plane_ratchet.nu` across all 12
# Distributed CA Store Plane layers (L1 store overlay + /mantle/store + ca-store-contracts,
# L2 tree snapshots, L3 hyperstore quorum, L4 Merkle receipts, L5 monotonic CA roots +
# 7 canonical roots, L6 Ed25519 UCAN + optional 401 gate + Aspen Vault / zero Clan vars,
# L7 app silo budget / LegacySiloBudget, L8 5-host fleet convergence, L9 unified CAS blobs +
# zero split Mantle state dirs + BoundedPeerTimeoutMs + Snix blobs/b3 & chunks/b3 +
# zero_double_storage, L10 chunked model assets + `scripts/vein_cas_sync.nu` validity +
# 5 MiB multi-chunk round-trip, L11 seeded lazy store roots + `/mantle/store` execution,
# and L12 host-visible FUSE3 mount + `/etc/mantle-ca/exec-mantle.nu` daemon wiring +
# live `/proc/mounts` & `/proc/[0-9]*/cmdline` verification), enforces
# `nix_invocations == 0`, seals `CA_PLANE_VERDICT=PASS`, and gates via `Condition` with
# wired `pass` and `fail` terminal sinks.
#
# Includes an enabled 1-hour recurring schedule trigger (`mantle-ca-plane-ratchet-1h`)
# with non-overlapping execution for continuous CA-plane ratcheting.
#
# Validate with:
#   nickel typecheck workflows/mantle-distributed-ca-ratchet.ncl
#   nickel export workflows/mantle-distributed-ca-ratchet.ncl >/dev/null
#   lattice lint --strict workflows/mantle-distributed-ca-ratchet.ncl
#   lattice sim --all-branches workflows/mantle-distributed-ca-ratchet.ncl
#   lattice import workflows/mantle-distributed-ca-ratchet.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let work_dir = "/tmp" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_verdict_condition = S.make_verdict_condition in
let nu_paths =
  "let git_root = ($env.ONIX_GIT_ROOT? | default \"/home/brittonr/git\"); let kiln_dir = ($env.KILN_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"kiln\")); let onix_core_dir = ($env.ONIX_CORE_REPO_DIR? | default ($git_root | path join \"onix-core\")); let mantle_repo_dir = ($env.MANTLE_REPO_DIR? | default ($git_root | path join \"OnixResearch\" \"mantle\")); let cas_url = ($env.MANTLE_CAS_URL? | default \"http://127.0.0.1:7780\"); let peers_file = ($env.MANTLE_CAS_PEERS_FILE? | default ($env.MANTLE_CAS_PEERS? | default \"/etc/kiln/mantle-cas-peers.json\")); let ucan_token_file = ($env.MANTLE_CAS_UCAN_TOKEN_FILE? | default \"\"); let out_root = (($env.MANTLE_RATCHET_OUT_ROOT? | default \"/tmp/mantle-ratchet\") | path join \"distributed-ca\"); let live_mode = (($env.MANTLE_CA_RATCHET_LIVE? | default \"0\") == \"1\"); let require_ucan = (($env.MANTLE_CA_RATCHET_REQUIRE_UCAN? | default \"0\") == \"1\");"
in
let run_ca_plane_ratchet_cmd =
  "nu -c '%{nu_paths} if not ($kiln_dir | path exists) { error make { msg: $\"missing kiln repo root: ($kiln_dir)\" } }; mkdir $out_root; cd $kiln_dir; mut args = [\"scripts/distributed_ca_plane_ratchet.nu\" \"--cas-url\" $cas_url \"--peers-file\" $peers_file \"--onix-core\" $onix_core_dir \"--mantle-repo\" $mantle_repo_dir \"--json\"]; if not ($ucan_token_file | is-empty) { $args = ($args | append [\"--ucan-token-file\" $ucan_token_file]) }; if $live_mode { $args = ($args | append \"--live\") }; if $require_ucan { $args = ($args | append \"--require-ucan\") }; let res = (^nu ...$args | complete); let doc = (try { $res.stdout | from json } catch { null }); if $doc != null { $res.stdout | save -f ($out_root | path join \"ca-plane-ratchet.json\") }; let schema_ok = (($doc.schema? | default \"\") == \"kiln.distributed-ca-plane-ratchet.v1\"); let verdict_ok = (($doc.verdict? | default \"FAIL\") == \"PASS\"); let nix_inv = ($doc.nix_invocations? | default (-1)); let passed_layers = ($doc.layers_passed? | default 0); let total_layers = ($doc.layers_total? | default 12); let all_ok = (($res.exit_code == 0) and $schema_ok and $verdict_ok and ($nix_inv == 0) and ($passed_layers == 12) and ($total_layers == 12)); let verdict = (if $all_ok { \"PASS\" } else { \"FAIL\" }); let text = $\"CA_PLANE_VERDICT=($verdict)\\nlayers=($passed_layers)/($total_layers)\\nnix_invocations=($nix_inv)\\n\"; $text | save -f ($out_root | path join \"CA_PLANE_VERDICT.txt\"); print -n $text'"
in
let emit_ca_pass_cmd =
  "nu -c '%{nu_paths} let p = ($out_root | path join \"CA_PLANE_VERDICT.txt\"); if not ($p | path exists) { error make { msg: \"missing CA_PLANE_VERDICT.txt\" } }; print -n (open --raw $p)'"
in
let fail_ca_ratchet_cmd =
  "nu -c '%{nu_paths} print -e \"CA_PLANE_VERDICT=FAIL: one or more 12-Layer Distributed CA Store Plane ratchet checks failed\"; exit 1'"
in
(
  {
    meta = {
      name = "mantle-distributed-ca-ratchet",
      description = "Reusable 12-Layer Distributed CA Store Plane zero-Nix ratchet DAG: executes pure-Nushell distributed_ca_plane_ratchet.nu across L1 store overlay, L2 tree snapshots, L3 hyperstore quorum, L4 Merkle receipts, L5 CA roots (7 canonical), L6 Ed25519 UCAN + 401 gate + Aspen Vault / zero Clan vars, L7 app silo budget (LegacySiloBudget), L8 5-host fleet convergence, L9 unified CAS blobs + NoSplitMantleStateDirs + BoundedPeerTimeoutMs + Snix blobs/b3 & chunks/b3 + zero_double_storage, L10 chunked model assets + scripts/vein_cas_sync.nu validity + 5 MiB multi-chunk round-trip, L11 SeededLazyStoreRoots + /mantle/store execution, and L12 host-visible FUSE3 mount + /etc/mantle-ca/exec-mantle.nu daemon wiring + live /proc/mounts & /proc/[0-9]*/cmdline checks, verifies nix_invocations == 0, and gates CA_PLANE_VERDICT (PASS vs FAIL).",
      created = "2026-12-24T05:25:00+00:00",
      modified = "2026-12-24T17:30:00+00:00",
    },
    nodes = [
      { id = 0, label = "run_ca_plane_ratchet", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "evaluate_ca_verdict", x = 360, y = 0, input_ports = [{ id = 4, label = "value", type_tag = "any" }], output_ports = [{ id = 5, label = "pass", type_tag = "any" }, { id = 6, label = "fail", type_tag = "any" }] },
      { id = 2, label = "emit_ca_pass", x = 720, y = -80, input_ports = [{ id = 7, label = "stdin", type_tag = "string" }], output_ports = [{ id = 8, label = "stdout", type_tag = "string" }, { id = 9, label = "stderr", type_tag = "string" }, { id = 10, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "fail_ca_ratchet", x = 720, y = 80, input_ports = [{ id = 11, label = "stdin", type_tag = "string" }], output_ports = [{ id = 12, label = "stdout", type_tag = "string" }, { id = 13, label = "stderr", type_tag = "string" }, { id = 14, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 7 },
      { source = 6, target = 11 },
    ],
    configs = [
      make_shell 0 work_dir run_ca_plane_ratchet_cmd 120,
      make_verdict_condition 1 "CA_PLANE_VERDICT",
      make_shell 2 work_dir emit_ca_pass_cmd 30,
      make_shell 3 work_dir fail_ca_ratchet_cmd 30,
    ],
    triggers = [
      {
        id = "mantle-ca-plane-ratchet-1h",
        workflow_name = "mantle-distributed-ca-ratchet",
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
        schedule_interval_secs = 3600,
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
