#!/usr/bin/env nu
# Positive and negative drift-gate self-tests for contracts/cockpit-gui-dto/generate.nu

def main [--repo-root: string = "."] {
  let gen = ($repo_root | path join "contracts/cockpit-gui-dto/generate.nu")

  # 1. Positive clean check on live repository.
  let clean = (do -i { nu $gen --check --repo-root $repo_root } | complete)
  if $clean.exit_code != 0 {
    print -e $"FAIL: positive clean --check failed:\n($clean.stderr)"
    exit 1
  }

  let tmp = (mktemp -d)
  try {
    mkdir ($tmp | path join "crates/kiln-fleet-core/src")
    mkdir ($tmp | path join "contracts/cockpit-gui-dto")
    cp ($repo_root | path join "crates/kiln-fleet-core/src/mantle_exec.rs") ($tmp | path join "crates/kiln-fleet-core/src/mantle_exec.rs")
    cp ($repo_root | path join "crates/kiln-fleet-core/src/rising_tide_gate.rs") ($tmp | path join "crates/kiln-fleet-core/src/rising_tide_gate.rs")
    cp ($repo_root | path join "contracts/cockpit-gui-dto/schema.json") ($tmp | path join "contracts/cockpit-gui-dto/schema.json")
    cp ($repo_root | path join "contracts/cockpit-gui-dto/index.d.ts") ($tmp | path join "contracts/cockpit-gui-dto/index.d.ts")
    cp ($repo_root | path join "contracts/cockpit-gui-dto/manifest.json") ($tmp | path join "contracts/cockpit-gui-dto/manifest.json")

    # 2. Negative test: mutating RisingTideGateDecision in Rust without updating DTO MUST fail.
    let rt_path = ($tmp | path join "crates/kiln-fleet-core/src/rising_tide_gate.rs")
    let orig_rt = (open --raw $rt_path)
    ($orig_rt | str replace "pub enum RisingTideGateDecision {\n    Allow," "pub enum RisingTideGateDecision {\n    Allow,\n    PendingManualOverride,") | save --force $rt_path
    let neg_rt = (do -i { nu $gen --check --repo-root $tmp } | complete)
    if $neg_rt.exit_code == 0 {
      error make { msg: "FAIL: adding variant to RisingTideGateDecision unexpectedly passed --check" }
    }
    if not ($neg_rt.stderr | str contains "RisingTideGateDecision") {
      error make { msg: $"FAIL: missing RisingTideGateDecision diff in stderr: ($neg_rt.stderr)" }
    }
    $orig_rt | save --force $rt_path

    # 3. Negative test: mutating MantleExecError in Rust without updating DTO MUST fail.
    let me_path = ($tmp | path join "crates/kiln-fleet-core/src/mantle_exec.rs")
    let orig_me = (open --raw $me_path)
    ($orig_me | str replace "pub enum MantleExecError {" "pub enum MantleExecError {\n    DriftedVariant,") | save --force $me_path
    let neg_me = (do -i { nu $gen --check --repo-root $tmp } | complete)
    if $neg_me.exit_code == 0 {
      error make { msg: "FAIL: adding variant to MantleExecError unexpectedly passed --check" }
    }
    if not ($neg_me.stderr | str contains "MantleExecError") {
      error make { msg: $"FAIL: missing MantleExecError diff in stderr: ($neg_me.stderr)" }
    }
    $orig_me | save --force $me_path

    # 4. Negative test: tampering with checked-in index.d.ts MUST fail with line diff.
    let dts_path = ($tmp | path join "contracts/cockpit-gui-dto/index.d.ts")
    let orig_dts = (open --raw $dts_path)
    ($orig_dts + "\nexport type RogueDrift = string;\n") | save --force $dts_path
    let neg_dts = (do -i { nu $gen --check --repo-root $tmp } | complete)
    if $neg_dts.exit_code == 0 {
      error make { msg: "FAIL: drifted index.d.ts unexpectedly passed --check" }
    }
    if not ($neg_dts.stderr | str contains "RogueDrift") {
      error make { msg: $"FAIL: missing exact DTO diff in stderr: ($neg_dts.stderr)" }
    }
  } catch {|err|
    rm -rf $tmp
    print -e $err.msg
    exit 1
  }
  rm -rf $tmp
  print "PASS: cockpit-gui-dto positive + 3 negative drift tests passed"
}
