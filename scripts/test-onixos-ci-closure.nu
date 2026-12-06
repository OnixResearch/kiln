#!/usr/bin/env nu
# Verification suite for the real OnixOS pilot's preparation and construction boundaries.

use ./onixos-ci-closure.nu [preparation-plan admit-preparation-closure consumer-output-status]

def consumer-jobs [] {
  [
    {
      attr: "home-activation"
      drvPath: "launcher.drv"
      outputs: { out: "launcher" }
      inputDrvs: { "activation.drv": ["out"], "shell.drv": ["out"] }
    }
    {
      attr: "activation"
      drvPath: "activation.drv"
      outputs: { out: "activation" }
      inputDrvs: { "files.drv": ["out"], "shell.drv": ["out"] }
    }
    {
      attr: "home-files"
      drvPath: "files.drv"
      outputs: { out: "files" }
      inputDrvs: { "toolchain.drv": ["out"], "shell.drv": ["out"] }
    }
  ]
}

def assert-eq [label: string, actual, expected] {
  if $actual != $expected {
    error make { msg: $"FAIL ($label):\n  expected: ($expected | to json -r)\n  actual:   ($actual | to json -r)" }
  }
}

def assert-fails [label: string, needle: string, block: closure] {
  let err_msg = try {
    do $block
    null
  } catch {|err|
    $err.msg
  }
  if $err_msg == null {
    error make { msg: $"FAIL ($label): expected failure matching '($needle)' but succeeded" }
  }
  if not ($err_msg | str contains $needle) {
    error make { msg: $"FAIL ($label): expected error matching '($needle)', got: ($err_msg)" }
  }
}

def main [] {
  # r[verify kiln.onixos_pilot.closure.preparation]
  # 1. Shared external inputs are prepared without consumer builds (even in reversed order).
  let plan_rev = (preparation-plan (consumer-jobs | reverse))
  assert-eq "shared_external_inputs_deps" $plan_rev.dependency_derivations ["shell.drv" "toolchain.drv"]
  let admitted = (admit-preparation-closure $plan_rev ["shell.drv" "source" "toolchain.drv" "source"])
  assert-eq "shared_external_inputs_admitted" $admitted ["shell.drv" "source" "toolchain.drv"]

  # 2. Indirect consumer derivation or output cannot be prepared.
  let plan = (preparation-plan (consumer-jobs))
  for member in ["launcher.drv" "activation.drv" "files.drv" "launcher" "activation" "files"] {
    assert-fails $"indirect_consumer_($member)" "reaches consumer" {
      admit-preparation-closure $plan ["toolchain.drv" $member]
    }
  }

  # 3. Missing, duplicate, or errored artifacts fail closed.
  let jobs = (consumer-jobs)
  let errored = ($jobs | update 1 {|row| $row | insert error "evaluation failed" })
  for invalid in [
    ($jobs | slice 0..<2)
    ($jobs | append ($jobs | get 0))
    [($jobs | get 0) ($jobs | get 1) ($jobs | get 1)]
    $errored
  ] {
    assert-fails "invalid_artifacts" "three real consumer artifacts" {
      preparation-plan $invalid
    }
  }

  # 4. Disconnected generated output is not a launcher closure.
  let no_activation = ($jobs | update 0 {|row| $row | update inputDrvs ($row.inputDrvs | reject "activation.drv") })
  let no_files = ($jobs | update 1 {|row| $row | update inputDrvs ($row.inputDrvs | reject "files.drv") })
  assert-fails "disconnected_activation" "real launcher closure" { preparation-plan $no_activation }
  assert-fails "disconnected_files" "real launcher closure" { preparation-plan $no_files }

  # 5. Aliased or multi-output artifacts are rejected.
  let aliased_drv = ($jobs | update 2 {|row| $row | update drvPath ($jobs | get 1 | get drvPath) })
  let aliased_out = ($jobs | update 2 {|row| $row | update outputs { out: ($jobs | get 1 | get outputs.out) } })
  let extra_out = ($jobs | update 2 {|row| $row | update outputs ($row.outputs | insert debug "debug") })
  assert-fails "aliased_drv" "distinct identities" { preparation-plan $aliased_drv }
  assert-fails "aliased_out" "distinct identities" { preparation-plan $aliased_out }
  assert-fails "extra_out" "exact out outputs" { preparation-plan $extra_out }

  # r[verify kiln.onixos_pilot.closure.construction]
  # 6. Native null is absent even when the command succeeds.
  assert-eq "native_null_absent" (consumer-output-status "files" { files: null } false) {
    registered: false
    filesystem_present: false
    present: false
  }

  # 7. Registered output blocks fresh construction.
  let status_reg = (consumer-output-status "files" { files: { narHash: "native" } } true)
  assert-eq "registered_output_reg" $status_reg.registered true
  assert-eq "registered_output_present" $status_reg.present true

  # 8. Failed unregistered partial directory is not a realised output.
  assert-eq "unregistered_partial" (consumer-output-status "files" { files: null } true) {
    registered: false
    filesystem_present: true
    present: true
  }

  # 9. Missing or substituted native identity is rejected.
  for bad_info in [{} { other: null } { files: null, other: null }] {
    assert-fails "bad_path_info" "exact path" {
      consumer-output-status "files" $bad_info false
    }
  }

  print "PASS: onixos-ci-closure tests (9/9)"
}
