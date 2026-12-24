#!/usr/bin/env nu
# Pure-Nushell Master 8-Pillar Future Stack Verification Ratchet for `OnixResearch/kiln`.
#
# Verifies all 8 Future Stack Pillars with zero Nix invocations, zero Python,
# zero POSIX shell scripts, and zero POSIX coreutils:
#   P1: Linux 7.3 eBPF $ORIGIN (binfmt_misc) + BPF-LSM provenance hook + VerifiedProvenanceElf
#   P2: Kernel EROFS / composefs + fs-verity store module + live kernel erofs/overlayfs check
#   P3: storeld + closure minifier + graduate-mantle-store.nu + /mantle/store graduation count
#   P4: Zero-SSH Iroh QUIC + UCAN deploy (iroh_ucan_deploy.rs + UcanDeployPermit + live iroh-only CAS)
#   P5: Proof-carrying autonomous fleet ops (raft_liveness.rs + VerifiedFleetRolloutReceipt + live onixos-boot-bless.service)
#   P6: Single-fabric distributed DICE (dice_fabric.rs + mantle-dice-worker.ncl + live /run/mantle-dice/worker-offer.v1.json)
#   P7: WASI component sandboxing + contract-derived Landlock/seccomp (future-stack-contracts.ncl + mantle-wasi-runner.ncl)
#   P8: Hardware-rooted TPM2/Apple-Silicon attestation + ephemeral UCANs (mantle-hw-attest.ncl + live /run/mantle-hw-attest/attestation.v1.json)

const SCHEMA = "kiln.future-stack-8pillar-ratchet.v1"
const NIX_INVOCATIONS = 0

def resolve_b3sum_bin []: nothing -> string {
  let on_path = (which b3sum)
  if not ($on_path | is-empty) {
    return ($on_path | first | get path)
  }
  if ("/run/current-system/sw/bin/b3sum" | path exists) {
    return "/run/current-system/sw/bin/b3sum"
  }
  ""
}

def compute_scorecard_digest [payload: string]: nothing -> record {
  let b3 = (resolve_b3sum_bin)
  if not ($b3 | is-empty) {
    let res = ($payload | ^$b3 --no-names | complete)
    if $res.exit_code == 0 {
      return {
        algorithm: "blake3"
        digest: ($res.stdout | str trim)
      }
    }
  }
  {
    algorithm: "sha256-fallback"
    digest: ($payload | hash sha256)
  }
}

def resolve_repo_dir [override: string, candidates: list<string>]: nothing -> string {
  if not ($override | is-empty) {
    return ($override | path expand)
  }
  for candidate in $candidates {
    let expanded = ($candidate | path expand)
    if ($expanded | path exists) {
      return $expanded
    }
  }
  ($candidates | first | path expand)
}

def check_file_markers [
  label: string
  file_path: string
  required_markers: list<string>
  forbidden_markers: list<string> = []
]: nothing -> record {
  if not ($file_path | path exists) {
    return {
      check: $label
      path: $file_path
      passed: false
      detail: $"missing file: ($file_path)"
    }
  }

  let content = (open --raw $file_path)
  mut missing = []
  for marker in $required_markers {
    if not ($content | str contains $marker) {
      $missing = ($missing | append $marker)
    }
  }

  mut forbidden_hits = []
  for marker in $forbidden_markers {
    if ($content | str contains $marker) {
      $forbidden_hits = ($forbidden_hits | append $marker)
    }
  }

  let ok = (($missing | is-empty) and ($forbidden_hits | is-empty))
  let detail = if $ok {
    "all required markers present"
  } else {
    mut parts = []
    if not ($missing | is-empty) {
      $parts = ($parts | append $"missing=[($missing | str join ', ')]")
    }
    if not ($forbidden_hits | is-empty) {
      $parts = ($parts | append $"forbidden=[($forbidden_hits | str join ', ')]")
    }
    ($parts | str join "; ")
  }

  {
    check: $label
    path: $file_path
    passed: $ok
    detail: $detail
  }
}

def check_json_file_live [label: string, file_path: string]: nothing -> record {
  if not ($file_path | path exists) {
    return {
      check: $label
      path: $file_path
      passed: false
      detail: $"missing runtime artifact: ($file_path)"
    }
  }
  let parsed = (try {
    let data = (open --raw $file_path | from json)
    { ok: true, keys: ($data | columns | sort) }
  } catch { |err|
    { ok: false, error: $err.msg }
  })
  if $parsed.ok {
    {
      check: $label
      path: $file_path
      passed: true
      detail: $"valid JSON keys=[($parsed.keys | str join ', ')]"
    }
  } else {
    {
      check: $label
      path: $file_path
      passed: false
      detail: $"invalid JSON: ($parsed.error)"
    }
  }
}

def probe_systemd_unit [unit_name: string]: nothing -> record {
  let sc = (which systemctl)
  if ($sc | is-empty) {
    return {
      available: false
      load_state: "unavailable"
      active_state: "unavailable"
      sub_state: "unavailable"
    }
  }
  let bin = ($sc | first | get path)
  let res = (^$bin show $unit_name --property=LoadState,ActiveState,SubState --no-pager | complete)
  if $res.exit_code != 0 {
    return {
      available: false
      load_state: "error"
      active_state: "error"
      sub_state: ($res.stderr | str trim)
    }
  }
  mut load_state = "unknown"
  mut active_state = "unknown"
  mut sub_state = "unknown"
  for line in ($res.stdout | lines) {
    if ($line | str starts-with "LoadState=") {
      $load_state = ($line | str replace "LoadState=" "")
    } else if ($line | str starts-with "ActiveState=") {
      $active_state = ($line | str replace "ActiveState=" "")
    } else if ($line | str starts-with "SubState=") {
      $sub_state = ($line | str replace "SubState=" "")
    }
  }
  {
    available: true
    load_state: $load_state
    active_state: $active_state
    sub_state: $sub_state
  }
}

def eval_p1 [onix_core: string, mantle_repo: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p1_binfmt_origin_bpf"
      ($onix_core | path join "onixos/tools/binfmt-origin-bpf/mantle_origin.bpf.c")
      ["binfmt"])
    (check_file_markers
      "p1_binfmt_origin_service"
      ($onix_core | path join "onixos/services/binfmt-origin-bpf.ncl")
      ["binfmt"])
    (check_file_markers
      "p1_provenance_lsm_bpf"
      ($onix_core | path join "onixos/tools/binfmt-origin-bpf/mantle_provenance_lsm.bpf.c")
      ["lsm.s/bprm_check_security", "MANTLEPROV01"])
    (check_file_markers
      "p1_mantle_elf_provenance"
      ($mantle_repo | path join "src/elf_provenance.rs")
      ["VerifiedProvenanceElf", "stamp_elf_provenance", "MANTLEPROV01"]
      ["#[allow("])
  ]

  if $live {
    let binfmt_dir = "/proc/sys/fs/binfmt_misc"
    let binfmt_ok = ($binfmt_dir | path exists)
    $checks = ($checks | append {
      check: "p1_live_binfmt_misc"
      path: $binfmt_dir
      passed: $binfmt_ok
      detail: (if $binfmt_ok { "binfmt_misc mounted" } else { "binfmt_misc not mounted" })
    })

    let lsm_path = "/sys/kernel/security/lsm"
    let lsm_check = if ($lsm_path | path exists) {
      let lsm_list = (open --raw $lsm_path | str trim)
      let has_bpf = ($lsm_list | split row "," | any { |x| $x == "bpf" })
      {
        check: "p1_live_bpf_lsm_enabled"
        path: $lsm_path
        passed: $has_bpf
        detail: $"lsm=($lsm_list)"
      }
    } else {
      {
        check: "p1_live_bpf_lsm_enabled"
        path: $lsm_path
        passed: false
        detail: "missing /sys/kernel/security/lsm"
      }
    }
    $checks = ($checks | append $lsm_check)
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P1"
    name: "ebpf_origin_and_provenance_lsm"
    passed: $passed
    checks: $checks
  }
}

def eval_p2 [onix_core: string, mantle_repo: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p2_mantle_composefs_store"
      ($mantle_repo | path join "src/composefs_store.rs")
      ["VerifiedComposefsImage", "compute_fsverity_sha256_merkle_root", "mantle.composefs-image.v1"]
      ["#[allow("])
    (check_file_markers
      "p2_onixos_composefs_service"
      ($onix_core | path join "onixos/services/mantle-composefs-store.ncl")
      ["MountFlags", "erofs"])
    (check_file_markers
      "p2_build_composefs_tool"
      ($onix_core | path join "onixos/tools/build-composefs-erofs.nu")
      ["erofs"])
  ]

  if $live {
    let fs_path = "/proc/filesystems"
    let fs_check = if ($fs_path | path exists) {
      let raw = (open --raw $fs_path)
      let has_erofs = ($raw | str contains "erofs")
      let has_overlay = ($raw | str contains "overlay")
      {
        check: "p2_live_kernel_erofs_overlayfs"
        path: $fs_path
        passed: ($has_erofs and $has_overlay)
        detail: $"erofs=($has_erofs) overlay=($has_overlay)"
      }
    } else {
      {
        check: "p2_live_kernel_erofs_overlayfs"
        path: $fs_path
        passed: false
        detail: "missing /proc/filesystems"
      }
    }
    $checks = ($checks | append $fs_check)

    let mounts_path = "/proc/mounts"
    let mount_check = if ($mounts_path | path exists) {
      let mounts = (open --raw $mounts_path)
      let has_erofs_mount = (
        ($mounts | str contains "/mantle/erofs-store")
        or ($mounts | str contains " erofs ")
        or ($mounts | str contains " overlay ")
      )
      {
        check: "p2_live_erofs_or_overlay_mount"
        path: $mounts_path
        passed: $has_erofs_mount
        detail: (if $has_erofs_mount { "erofs/overlay mount active" } else { "no erofs/overlay mount active" })
      }
    } else {
      {
        check: "p2_live_erofs_or_overlay_mount"
        path: $mounts_path
        passed: false
        detail: "missing /proc/mounts"
      }
    }
    $checks = ($checks | append $mount_check)
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P2"
    name: "composefs_erofs_fsverity"
    passed: $passed
    checks: $checks
  }
}

def eval_p3 [onix_core: string, mantle_repo: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p3_mantle_storeld_codegen"
      ($mantle_repo | path join "src/storeld_codegen.rs")
      ["__storeld_base_", "dl_iterate_phdr"]
      ["#[allow("])
    (check_file_markers
      "p3_mantle_closure_minify"
      ($mantle_repo | path join "src/closure_minify.rs")
      ["VerifiedMinifiedClosure", "StoreldLinkPlan", "minify_and_origin_seal"]
      ["#[allow("])
    (check_file_markers
      "p3_graduate_mantle_store_tool"
      ($onix_core | path join "onixos/tools/graduate-mantle-store.nu")
      ["/mantle/store", "make-relocatable"])
  ]

  if $live {
    let store_dir = "/mantle/store"
    let live_store = if ($store_dir | path exists) {
      let count = (try { ls $store_dir | length } catch { 0 })
      {
        check: "p3_live_mantle_store_graduation"
        path: $store_dir
        passed: ($count > 0)
        detail: $"graduated_entries=($count)"
      }
    } else {
      {
        check: "p3_live_mantle_store_graduation"
        path: $store_dir
        passed: false
        detail: "missing /mantle/store"
      }
    }
    $checks = ($checks | append $live_store)
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P3"
    name: "storeld_and_closure_minifier"
    passed: $passed
    checks: $checks
  }
}

def eval_p4 [onixos_repo: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p4_iroh_ucan_deploy"
      ($onixos_repo | path join "cli/src/pure_domains/iroh_ucan_deploy.rs")
      ["UcanDeployPermit", "admit_ucan_deploy_token", "IrohQuic", "plan_fastcdc_delta_deploy"]
      ["#[allow("])
  ]

  if $live {
    let ucan_pub = "/var/lib/kiln-mantle/ucan/ucan-verifying.pub"
    let cas_unit = (probe_systemd_unit "mantle-cas-http.service")
    let env_file = "/etc/systemd/environment.d/50-mantle-ca-plane.conf"
    let has_ucan_key = ($ucan_pub | path exists)
    let has_env_iroh = (
      ($env_file | path exists)
      and ((open --raw $env_file) | str contains "MANTLE_CAS")
    )
    let cas_active = ($cas_unit.active_state == "active")
    let live_ok = ($has_ucan_key and ($cas_active or $has_env_iroh))
    $checks = ($checks | append {
      check: "p4_live_iroh_only_cas_ucan"
      path: $ucan_pub
      passed: $live_ok
      detail: $"ucan_key=($has_ucan_key) cas_active=($cas_active) env_wired=($has_env_iroh)"
    })
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P4"
    name: "zero_ssh_iroh_ucan_deploy"
    passed: $passed
    checks: $checks
  }
}

def eval_p5 [kiln_repo: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p5_kiln_raft_liveness"
      ($kiln_repo | path join "crates/kiln-fleet-core/src/raft_liveness.rs")
      [
        "RaftClusterSim",
        "MAX_RECOVERY_TICKS",
        "VerifiedFleetRolloutReceipt",
        "verify_proof_carrying_rollout_receipt",
        "run_chaos_dst_suite"
      ]
      ["#[allow("])
    (check_file_markers
      "p5_kiln_fleet_core_wiring"
      ($kiln_repo | path join "crates/kiln-fleet-core/src/lib.rs")
      ["pub mod raft_liveness;"])
    (check_file_markers
      "p5_master_8pillar_ratchet"
      ($kiln_repo | path join "scripts/future_stack_8pillar_ratchet.nu")
      ["FUTURE_STACK_VERDICT=", "kiln.future-stack-8pillar-ratchet.v1"])
  ]

  if $live {
    let bless = (probe_systemd_unit "onixos-boot-bless.service")
    let bless_ok = (
      $bless.available
      and ($bless.load_state == "loaded")
      and (($bless.active_state == "active") or ($bless.sub_state == "exited"))
    )
    $checks = ($checks | append {
      check: "p5_live_onixos_boot_bless_service"
      path: "systemd:onixos-boot-bless.service"
      passed: $bless_ok
      detail: $"load=($bless.load_state) active=($bless.active_state) sub=($bless.sub_state)"
    })
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P5"
    name: "proof_carrying_autonomous_fleet_ops"
    passed: $passed
    checks: $checks
  }
}

def eval_p6 [onix_core: string, onixos_repo: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p6_onixos_dice_fabric"
      ($onixos_repo | path join "cli/src/pure_domains/dice_fabric.rs")
      ["VerifiedDiceActionPlan", "PreflightVerdict", "vein_passed", "octet_passed", "mneme_guards_passed"]
      ["#[allow("])
    (check_file_markers
      "p6_onixos_dice_worker_service"
      ($onix_core | path join "onixos/services/mantle-dice-worker.ncl")
      ["worker-offer.v1.json", "iroh_only"])
  ]

  if $live {
    $checks = ($checks | append (check_json_file_live
      "p6_live_dice_worker_offer"
      "/run/mantle-dice/worker-offer.v1.json"))
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P6"
    name: "single_fabric_distributed_dice"
    passed: $passed
    checks: $checks
  }
}

def eval_p7 [onix_core: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p7_future_stack_contracts"
      ($onix_core | path join "onixos/lib/future-stack-contracts.ncl")
      ["ContractDerivedSandbox", "WasiComponentPolicy", "ProtectSystem"])
    (check_file_markers
      "p7_mantle_wasi_runner_service"
      ($onix_core | path join "onixos/services/mantle-wasi-runner.ncl")
      ["mantle-wasi-runner.service", "runner-status.v1.json"])
  ]

  if $live {
    let status_file = "/run/mantle-wasi/runner-status.v1.json"
    if ($status_file | path exists) {
      $checks = ($checks | append (check_json_file_live "p7_live_wasi_runner_status" $status_file))
    } else {
      let unit = (probe_systemd_unit "mantle-wasi-runner.service")
      let unit_ok = ($unit.available and $unit.load_state == "loaded" and $unit.active_state == "active")
      $checks = ($checks | append {
        check: "p7_live_wasi_runner_status"
        path: $status_file
        passed: $unit_ok
        detail: $"missing ($status_file); unit load=($unit.load_state) active=($unit.active_state)"
      })
    }
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P7"
    name: "wasi_sandbox_and_contract_isolation"
    passed: $passed
    checks: $checks
  }
}

def eval_p8 [onix_core: string, live: bool]: nothing -> record {
  mut checks = [
    (check_file_markers
      "p8_hw_attest_contract"
      ($onix_core | path join "onixos/lib/future-stack-contracts.ncl")
      ["HardwareAttestedCredential", "max_ucan_ttl_secs", "require_ephemeral_ramfs"])
    (check_file_markers
      "p8_mantle_hw_attest_service"
      ($onix_core | path join "onixos/services/mantle-hw-attest.ncl")
      ["mantle-hw-attest.service", "attestation.v1.json"])
  ]

  if $live {
    let attest_path = "/run/mantle-hw-attest/attestation.v1.json"
    $checks = ($checks | append (check_json_file_live "p8_live_hw_attestation_json" $attest_path))

    let has_tpm = ("/dev/tpmrm0" | path exists)
    let has_apple_dt = ("/proc/device-tree/compatible" | path exists)
    $checks = ($checks | append {
      check: "p8_live_hw_root_device"
      path: (if $has_tpm { "/dev/tpmrm0" } else { "/proc/device-tree/compatible" })
      passed: ($has_tpm or $has_apple_dt)
      detail: $"tpmrm0=($has_tpm) device_tree=($has_apple_dt)"
    })
  }

  let passed = ($checks | all { |c| $c.passed })
  {
    id: "P8"
    name: "hw_rooted_attestation_ephemeral_ucan"
    passed: $passed
    checks: $checks
  }
}

def main [
  --live                      # Enable live host probes in addition to static repo verification
  --host: string = ""         # Target host name for scorecard reporting (defaults to local hostname)
  --onix-core: string = ""    # Path override for onixcomputer/onix-core repository
  --mantle-repo: string = ""  # Path override for OnixResearch/mantle repository
  --onixos-repo: string = ""  # Path override for OnixResearch/onixos repository
  --kiln-repo: string = ""    # Path override for OnixResearch/kiln repository
  --json                      # Emit deterministic JSON scorecard
] {
  let default_kiln = ($env.CURRENT_FILE | path expand | path dirname | path dirname)
  let kiln_dir = (resolve_repo_dir $kiln_repo [$default_kiln, "~/git/OnixResearch/kiln"])
  let onix_core_dir = (resolve_repo_dir $onix_core ["~/git/onix-core", "~/git/onixcomputer/onix-core"])
  let mantle_dir = (resolve_repo_dir $mantle_repo ["~/git/OnixResearch/mantle"])
  let onixos_dir = (resolve_repo_dir $onixos_repo ["~/git/OnixResearch/onixos"])

  let target_host = if ($host | is-empty) {
    try { sys host | get hostname } catch { "unknown-host" }
  } else {
    $host
  }

  let pillars = [
    (eval_p1 $onix_core_dir $mantle_dir $live)
    (eval_p2 $onix_core_dir $mantle_dir $live)
    (eval_p3 $onix_core_dir $mantle_dir $live)
    (eval_p4 $onixos_dir $live)
    (eval_p5 $kiln_dir $live)
    (eval_p6 $onix_core_dir $onixos_dir $live)
    (eval_p7 $onix_core_dir $live)
    (eval_p8 $onix_core_dir $live)
  ]

  let passed_count = ($pillars | where passed == true | length)
  let total_count = ($pillars | length)
  let all_passed = ($passed_count == $total_count)
  let verdict = if $all_passed { "PASS" } else { "FAIL" }
  let verdict_line = $"FUTURE_STACK_VERDICT=($verdict) \(($passed_count)/($total_count)\)"

  let canonical_body = {
    schema: $SCHEMA
    nix_invocations: $NIX_INVOCATIONS
    mode: (if $live { "live" } else { "static" })
    host: $target_host
    verdict: $verdict
    passed_pillars: $passed_count
    total_pillars: $total_count
    pillars: ($pillars | each { |p|
      {
        id: $p.id
        name: $p.name
        passed: $p.passed
        checks: ($p.checks | each { |c| { check: $c.check, passed: $c.passed, detail: $c.detail } })
      }
    })
  }
  let digest_info = (compute_scorecard_digest ($canonical_body | to json --raw))

  let scorecard = {
    schema: $SCHEMA
    nix_invocations: $NIX_INVOCATIONS
    mode: (if $live { "live" } else { "static" })
    host: $target_host
    repos: {
      onix_core: $onix_core_dir
      mantle: $mantle_dir
      onixos: $onixos_dir
      kiln: $kiln_dir
    }
    scorecard_digest_algorithm: $digest_info.algorithm
    scorecard_blake3: $digest_info.digest
    passed_pillars: $passed_count
    total_pillars: $total_count
    verdict: $verdict
    verdict_line: $verdict_line
    pillars: $pillars
  }

  if $json {
    print ($scorecard | to json)
  } else {
    print $"Future Stack 8-Pillar Ratchet \(mode=($scorecard.mode), host=($target_host), nix_invocations=($NIX_INVOCATIONS)\)"
    print $"Scorecard ($digest_info.algorithm): ($digest_info.digest)"
    for pillar in $pillars {
      let badge = if $pillar.passed { "PASS" } else { "FAIL" }
      print $"  [($badge)] ($pillar.id) ($pillar.name)"
      for chk in $pillar.checks {
        let cbadge = if $chk.passed { "ok" } else { "FAIL" }
        print $"      - [($cbadge)] ($chk.check): ($chk.detail)"
      }
    }
    print $verdict_line
  }

  if not $all_passed {
    exit 1
  }
}
