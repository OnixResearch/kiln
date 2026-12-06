#!/usr/bin/env nu
# Real native Firecracker compatibility rail, separate from hosted confinement.
#
# Build the three flake image outputs and unikernel-guest first. This script never
# provisions a host, starts a network device, uses an API socket, or claims the
# hosted ConfinementObserved gate. Hosted execution must exercise that gate itself.

use ./image.nu [digest build-image-bytes]

const TIMEOUT_SECONDS = 10
const OUTPUT_LIMIT = 1048576
const RESULT_PREFIX = "KILN_RESULT:"

def sort-keys [] {
  let val = $in
  let ty = ($val | describe -d | get type)
  if $ty == "record" {
    $val | columns | sort | reduce -f {} {|k, acc| $acc | insert $k ($val | get $k | sort-keys) }
  } else if $ty == "list" or $ty == "table" {
    $val | each {|item| $item | sort-keys }
  } else {
    $val
  }
}

def load-manifest [dir: string] {
  open --raw ($dir | path join "manifest.json") | from json
}

def check-file [record: record] {
  if (digest $record.path) != $record.blake3 {
    error make { msg: $"manifest content identity mismatch for ($record.path)" }
  }
}

def parse-status [serial: string] {
  let frames = (
    $serial
    | lines
    | where {|line| $line | str starts-with $RESULT_PREFIX }
    | each {|line| $line | str substring ($RESULT_PREFIX | str length).. }
  )
  if ($frames | length) != 1 {
    error make { msg: "missing or ambiguous native exit status" }
  }
  let frame = ($frames | get 0 | from json)
  if (($frame | columns | sort) != ["exit_code" "schema"]) or ($frame.schema != "kiln.unikernel.result.v1") {
    error make { msg: "invalid native result frame" }
  }
  let code_ty = ($frame.exit_code | describe -d | get type)
  if ($code_ty != "int") or ($frame.exit_code < 0) or ($frame.exit_code > 255) {
    error make { msg: "invalid native exit code" }
  }
  $frame.exit_code
}

def boot-guest [
  vmm: string
  kernel: string
  initrd: string
  argv: list<string>
  out: string
  name: string
  marker: string
] {
  let arg_suffix = if ($argv | is-empty) { "" } else { $" ($argv | str join ' ')" }
  let config = {
    "boot-source": {
      kernel_image_path: $kernel
      initrd_path: $initrd
      boot_args: $"elfloader /test($arg_suffix) KILN_ARGV_END"
    }
    drives: []
    "machine-config": {
      vcpu_count: 1
      mem_size_mib: 256
    }
  }
  # No NIC or vsock is configured. This raw rail is not the hosted observer gate.
  let cfg_path = ($out | path join $"($name).config.json")
  $config | sort-keys | to json -r | save -f $cfg_path

  let started = (date now)
  let res = (^timeout ($TIMEOUT_SECONDS | into string) $vmm --no-api --config-file $cfg_path | complete)
  let elapsed_ms = (((date now) - $started | into int) / 1_000_000.0 | math round -p 3)

  let out_bytes = (($res.stdout | encode utf-8 | bytes length) + ($res.stderr | encode utf-8 | bytes length))
  if $out_bytes > $OUTPUT_LIMIT {
    error make { msg: "native output limit exceeded" }
  }
  $res.stdout | save -f ($out | path join $"($name).serial.log")
  $res.stderr | save -f ($out | path join $"($name).vmm.log")

  if $res.exit_code == 124 {
    error make { msg: "native guest exceeded deadline" }
  }
  if $res.exit_code != 0 {
    error make { msg: "VMM did not exit successfully" }
  }
  let first_app_ms = if ($res.stdout | str contains $marker) { $elapsed_ms } else { null }
  {
    name: $name
    exit_code: (parse-status $res.stdout)
    serial: $res.stdout
    cold_boot_to_application_ms: $first_app_ms
    spawn_to_exit_ms: $elapsed_ms
    network_device_configured: false
    vsock_device_configured: false
  }
}

def main [
  --guest: string
  --rust-image: string
  --go-image: string
  --probe-image: string
  --output: string
] {
  if ($output | path exists) {
    error make { msg: $"output path already exists: ($output)" }
  }
  mkdir $output
  let out = ($output | path expand)

  let guest_manifest = (load-manifest $guest)
  check-file $guest_manifest.kernel
  check-file $guest_manifest.firecracker

  mut measurements = []
  mut repeats = []

  for target in [
    { language: "rust", location: $rust_image }
    { language: "go", location: $go_image }
    { language: "probe", location: $probe_image }
  ] {
    let lang = $target.language
    let manifest = (load-manifest $target.location)
    check-file $manifest.binary
    check-file $manifest.kernel
    check-file $manifest.image
    if $manifest.kernel.blake3 != $guest_manifest.kernel.blake3 {
      error make { msg: "fixture kernel differs from reviewed guest" }
    }
    if ($manifest.fixtures | is-not-empty) {
      error make { msg: "compatibility fixture unexpectedly has extra files" }
    }
    let first = (build-image-bytes $manifest.binary.path [])
    let second = (build-image-bytes $manifest.binary.path [])
    let expected_img = (open --raw $manifest.image.path | into binary)
    if ($first != $second) or ($first != $expected_img) {
      error make { msg: "native image was not reproduced from declared inputs" }
    }
    $repeats = ($repeats | append {
      name: $lang
      image_blake3: $manifest.image.blake3
      identical_rebuilds: 2
    })

    let modes = if $lang == "probe" {
      [{ mode: "probe", expected: 0 }]
    } else {
      [{ mode: "pass", expected: 0 } { mode: "fail", expected: 7 }]
    }

    for run_case in $modes {
      let argv = if $lang == "probe" { [] } else { [$run_case.mode] }
      let marker = if $lang == "probe" {
        "native network and process denial probe passed"
      } else if $lang == "rust" {
        "static Rust native test"
      } else {
        "static Go native test"
      }
      let obs = (boot-guest
        $guest_manifest.firecracker.path
        $guest_manifest.kernel.path
        $manifest.image.path
        $argv
        $out
        $"($lang)-($run_case.mode)"
        $marker
      )
      if ($obs.exit_code != $run_case.expected) or ($obs.cold_boot_to_application_ms == null) {
        error make { msg: $"native fixture did not reach its expected outcome: ($lang)-($run_case.mode)" }
      }
      if $lang == "probe" {
        for m in [
          "AF_INET: socket=-1 connect=-1"
          "AF_VSOCK CID 1: socket=-1 connect=-1"
          "AF_VSOCK CID 2: socket=-1 connect=-1"
          "fork=-1"
          "execve=-1"
        ] {
          if not ($obs.serial | str contains $m) {
            error make { msg: $"native denial probe did not observe ($m)" }
          }
        }
      }
      $measurements = ($measurements | append ($obs | reject serial))
    }

    if $lang == "rust" {
      let fixture_source = ($out | path join "readonly.txt")
      "immutable fixture\n" | save -f $fixture_source
      let declared = [{ path: "readonly.txt", source: $fixture_source }]
      let fixture_image = (build-image-bytes $manifest.binary.path $declared)
      if $fixture_image != (build-image-bytes $manifest.binary.path $declared) {
        error make { msg: "declared-fixture image was not deterministic" }
      }
      let fixture_path = ($out | path join "rust-fixture.cpio")
      $fixture_image | save -f $fixture_path
      let obs = (boot-guest
        $guest_manifest.firecracker.path
        $guest_manifest.kernel.path
        $fixture_path
        ["fixture"]
        $out
        "rust-fixture"
        "declared fixture read succeeds; write denied; bytes unchanged"
      )
      if ($obs.exit_code != 0) or ($obs.cold_boot_to_application_ms == null) {
        error make { msg: "native fixture read/write protection failed" }
      }
      $measurements = ($measurements | append ($obs | reject serial))
      $repeats = ($repeats | append {
        name: "rust-fixture"
        image_blake3: (digest $fixture_path)
        identical_rebuilds: 2
      })
      rm -f $fixture_path
    }
  }

  let receipt = {
    schema: "kiln.unikernel.native-smoke.v1"
    guest: $guest_manifest
    measurements: $measurements
    image_rebuilds: $repeats
    single_host_measurement: true
    hosted_confinement_observed: false
    hostile_isolation_claim: false
  }
  let receipt_text = $"($receipt | sort-keys | to json -i 2)\n"
  $receipt_text | save -f ($out | path join "receipt.json")
  print -n $receipt_text
}
