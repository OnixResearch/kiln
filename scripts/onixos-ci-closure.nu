#!/usr/bin/env nu
# Pure admission for the real OnixOS pilot's preparation boundary.

const CONSUMER_ARTIFACTS = ["activation" "home-activation" "home-files"]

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

# r[impl kiln.onixos_pilot.closure.preparation]
export def preparation-plan [jobs: list<record>] {
  let attrs = ($jobs | each {|j| $j | get -o attr } | sort)
  if (($jobs | length) != 3) or ($attrs != $CONSUMER_ARTIFACTS) or ($jobs | any {|j| "error" in ($j | columns) }) {
    error make { msg: "preparation requires exactly the three real consumer artifacts" }
  }
  if ($jobs | any {|j| ($j.outputs | columns | sort) != ["out"] }) {
    error make { msg: "consumer artifacts require exact out outputs" }
  }
  let artifacts = ($jobs | reduce -f {} {|j, acc| $acc | insert $j.attr $j })
  let derivations = ($jobs | reduce -f {} {|j, acc| $acc | insert $j.attr $j.drvPath })
  let outputs = ($jobs | reduce -f {} {|j, acc| $acc | insert $j.attr $j.outputs.out })
  let drv_vals = ($derivations | values | uniq)
  let out_vals = ($outputs | values | uniq)
  if (($drv_vals | length) != 3) or (($out_vals | length) != 3) {
    error make { msg: "consumer artifacts must have distinct identities" }
  }
  if (not ($derivations.activation in ($artifacts."home-activation".inputDrvs | columns))) or (not ($derivations."home-files" in ($artifacts.activation.inputDrvs | columns))) {
    error make { msg: "consumer artifacts do not form the real launcher closure" }
  }
  let all_deps = ($jobs | each {|j| $j.inputDrvs | columns } | flatten | uniq)
  let ext_deps = ($all_deps | where {|d| not ($d in $drv_vals) } | sort)
  {
    consumer_derivations: $derivations
    consumer_outputs: $outputs
    dependency_derivations: $ext_deps
  }
}

# r[impl kiln.onixos_pilot.closure.preparation]
export def admit-preparation-closure [plan: record, members: list<string>] {
  let consumer = (($plan.consumer_derivations | values) | append ($plan.consumer_outputs | values) | uniq)
  let overlap = ($members | where {|m| $m in $consumer } | uniq | sort)
  if ($overlap | is-not-empty) {
    error make { msg: $"preparation reaches consumer construction: ($overlap | str join ', ')" }
  }
  $members | uniq | sort
}

# r[impl kiln.onixos_pilot.closure.construction]
export def consumer-output-status [path: string, path_info: record, filesystem_present: bool] {
  if ($path_info | columns) != [$path] {
    error make { msg: "consumer output observation does not identify the exact path" }
  }
  let registered = (($path_info | get $path) != null)
  {
    registered: $registered
    filesystem_present: $filesystem_present
    present: ($filesystem_present or $registered)
  }
}

def "main preparation-plan" [input_file?: string] {
  let jobs = if ($input_file != null) {
    open --raw $input_file | from json
  } else {
    $in | from json
  }
  preparation-plan $jobs | sort-keys | to json -i 2
}

def "main admit-preparation-closure" [plan_json: string, members_json: string] {
  admit-preparation-closure ($plan_json | from json) ($members_json | from json) | to json -i 2
}

def "main consumer-output-status" [path: string, path_info_json: string, filesystem_present: bool] {
  consumer-output-status $path ($path_info_json | from json) $filesystem_present | sort-keys | to json -i 2
}

def main [] {
  error make { msg: "usage: onixos-ci-closure.nu <preparation-plan|admit-preparation-closure|consumer-output-status> ..." }
}
