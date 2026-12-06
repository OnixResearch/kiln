#!/usr/bin/env nu
# Measure the guest kernel driver surface against a reviewed deny list.
#
# This is a measurement over pinned build inputs, not an isolation claim. It
# marks a class `builtin` when the kernel configuration compiles any matching
# symbol in, `loadable_module_present` when the guest module closure ships a
# matching module, and `absent` otherwise. A class with `enforce = true` fails
# the check in either non-absent state; measured-only classes are recorded.

const NON_CLAIMS = [
  "an absent class means the guest image neither compiles it in nor ships a loadable module"
  "the measurement does not prove isolation, confinement, or release readiness"
  "runtime module loading remains denied by modules_disabled=1; this inventory is about the image"
  "builtin measured-only classes are recorded misses, not accepted decisions"
]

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

def parse-kernel-config [path: string] {
  open --raw $path
  | lines
  | where {|line| ($line | str starts-with "CONFIG_") and ($line | str contains "=") }
  | reduce -f {} {|line, acc|
      let parts = ($line | split row -n 2 "=")
      let name = ($parts | get 0)
      let val = ($parts | get 1 | str trim | str trim -c '"')
      $acc | upsert $name $val
    }
}

def closure-modules [root: string] {
  if not (($root | path exists) and (($root | path type) == "dir")) {
    return []
  }
  glob ($root | path join "**" "*.ko*")
  | each {|p|
      mut name = ($p | path basename)
      for suffix in [".xz" ".gz" ".zst"] {
        if ($name | str ends-with $suffix) {
          $name = ($name | str substring 0..<((($name | str length) - ($suffix | str length))))
          break
        }
      }
      if ($name | str ends-with ".ko") {
        $name = ($name | str substring 0..<((($name | str length) - 3)))
      }
      $name
    }
  | uniq
  | sort
}

def classify-entry [entry: record, config: record, modules: list<string>] {
  let builtin = (
    $entry.symbols
    | where {|sym| ($config | get -o $sym) == "y" }
    | sort
  )
  let kernel_modules = (
    $entry.symbols
    | where {|sym| ($config | get -o $sym) == "m" }
    | sort
  )
  let fragments = ($entry.module_fragments | each {|f| $f | str lowercase })
  let shipped = (
    $modules
    | where {|m|
        let ml = ($m | str lowercase)
        $fragments | any {|f| $ml | str contains $f }
      }
  )
  let verdict = if ($builtin | is-not-empty) {
    "builtin"
  } else if ($shipped | is-not-empty) {
    "loadable_module_present"
  } else {
    "absent"
  }
  {
    name: $entry.name
    enforce: $entry.enforce
    verdict: $verdict
    builtin_symbols: $builtin
    kernel_module_symbols: $kernel_modules
    closure_modules: $shipped
  }
}

def main [
  --denylist: string
  --config: string
  --modules: string
  --kernel-version: string
  --config-blake3: string
  --nixpkgs-revision: string
  --vmm: string
  --out: string
] {
  if ($vmm != "firecracker") and ($vmm != "cloud-hypervisor") {
    print -e $"unsupported vmm: ($vmm)"
    exit 2
  }
  let deny = (open --raw $denylist | from json)
  if ($deny | get -o schema) != "kiln.microvm.guest-surface.v1" {
    print -e "deny list schema is unsupported"
    exit 2
  }
  let cfg = (parse-kernel-config $config)
  let mods = (closure-modules $modules)
  let classes = ($deny.classes | each {|entry| classify-entry $entry $cfg $mods })
  let violations = (
    $classes
    | where {|row| $row.enforce and ($row.verdict != "absent") }
    | each {|row| $row.name }
  )
  let inventory = {
    schema: "kiln.microvm.guest-surface.v1"
    vmm: $vmm
    nixpkgs_revision: $nixpkgs_revision
    kernel_version: $kernel_version
    kernel_config_blake3: $config_blake3
    closure_module_count: ($mods | length)
    classes: $classes
    deny_list_verdict: (if ($violations | is-not-empty) { "fail" } else { "pass" })
    violations: $violations
    non_claims: $NON_CLAIMS
  }
  mkdir ($out | path dirname)
  $"($inventory | sort-keys | to json -i 2)\n" | save -f $out
  if ($violations | is-not-empty) {
    print -e $"deny-listed driver classes are present in the guest image: ($violations | str join ', ')"
    exit 1
  }
}
