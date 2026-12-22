#!/usr/bin/env nu
# Kiln Mantlepkgs catalog lifecycle driver (pure Nushell, zero POSIX sh/Python).
# Keeps Nix strictly at the explicit `generate` producer boundary; validate,
# check-lock, verify, and plan never invoke Nix.

const script_dir = (path self | path dirname)

def repo-root [] {
  ($script_dir | path join ".." | path expand)
}

def b3sum-file [path: string] {
  let out = (^b3sum --no-names $path | complete)
  if $out.exit_code != 0 {
    error make { msg: $"b3sum failed on ($path): ($out.stderr)" }
  }
  $out.stdout | str trim
}

# Validate all Kiln Mantlepkgs manifests and verify lock alignment with flake.lock (Nix-free).
def "main check" [
  --mantle: string = "mantle"
] {
  let root = (repo-root)
  cd $root

  let lock = (open "mantlepkgs/kiln-catalog.lock.json")
  let flake_lock = (open --raw "flake.lock" | from json)
  let root_nixpkgs_node = ($flake_lock.nodes.root.inputs.nixpkgs)
  let nixpkgs_rev = ($flake_lock.nodes | get $root_nixpkgs_node | get locked.rev)

  if $lock.schema != "kiln.mantlepkgs-catalog-lock.v1" {
    error make { msg: $"unexpected catalog lock schema: ($lock.schema)" }
  }
  if $lock.nixpkgs_revision != $nixpkgs_rev {
    error make { msg: $"mantlepkgs lock nixpkgs_revision ($lock.nixpkgs_revision) drifts from flake.lock ($nixpkgs_rev)" }
  }
  if $lock.target_store_prefix != "/mantle/store" {
    error make { msg: $"target_store_prefix must be /mantle/store, got ($lock.target_store_prefix)" }
  }

  let actual_trans = (b3sum-file $lock.translation_policy_path)
  if $actual_trans != $lock.translation_policy_blake3 {
    error make { msg: $"translation policy digest mismatch: expected ($lock.translation_policy_blake3), got ($actual_trans)" }
  }
  let actual_exec = (b3sum-file $lock.execution_profile_path)
  if $actual_exec != $lock.execution_profile_blake3 {
    error make { msg: $"execution profile digest mismatch: expected ($lock.execution_profile_blake3), got ($actual_exec)" }
  }

  for cohort in $lock.cohorts {
    let res = (^$mantle mantlepkgs validate --manifest $cohort.manifest_path | complete)
    if $res.exit_code != 0 {
      error make { msg: $"mantle mantlepkgs validate failed for ($cohort.manifest_path):\n($res.stderr)" }
    }
    let expected_tag = $"manifest_blake3=($cohort.manifest_digest_blake3)"
    if not ($res.stdout | str contains $expected_tag) {
      error make { msg: $"manifest digest drift for ($cohort.cohort): expected ($expected_tag), got:\n($res.stdout)" }
    }
    print $"ok: ($cohort.cohort) \(($cohort.manifest_path)\) ($expected_tag)"
  }

  let cohort_count = ($lock.cohorts | length)
  print $"mantlepkgs lock check passed \(nixpkgs=($nixpkgs_rev), cohorts=($cohort_count)\)"
}

# Run the explicit Nix producer for one Kiln cohort and verify the generated catalog.
def "main generate" [
  cohort: string = "kiln-core"
  --output-root: string = "/tmp/kiln-mantlepkgs-out"
  --nix-program: string = "/run/current-system/sw/bin/nix"
  --mantle: string = "mantle"
] {
  let root = (repo-root)
  cd $root

  let manifest = $"mantlepkgs/($cohort).manifest.ncl"
  if not ($manifest | path exists) {
    error make { msg: $"unknown cohort manifest: ($manifest)" }
  }

  let res = (
    ^$mantle mantlepkgs generate
      --manifest $manifest
      --nix-program $nix_program
      --output-root $output_root
      --json
    | complete
  )
  if $res.exit_code != 0 {
    error make { msg: $"mantle mantlepkgs generate failed for ($cohort):\n($res.stdout)\n($res.stderr)" }
  }

  let catalog = ($res.stdout | from json)
  let gen_dir = ($output_root | path join $"mantlepkgs/generations/($cohort)" $catalog.catalog_identity_blake3)
  let verify = (^$mantle mantlepkgs verify --generation $gen_dir | complete)
  if $verify.exit_code != 0 {
    error make { msg: $"mantle mantlepkgs verify failed on ($gen_dir):\n($verify.stderr)" }
  }
  print ($verify.stdout | str trim)
  print $"generation=($gen_dir)"
}

# Verify a published Mantlepkgs catalog generation without running Nix.
def "main verify" [
  generation: string
  --mantle: string = "mantle"
] {
  let res = (^$mantle mantlepkgs verify --generation $generation | complete)
  if $res.exit_code != 0 {
    error make { msg: $"mantle mantlepkgs verify failed:\n($res.stderr)" }
  }
  print ($res.stdout | str trim)
}

def main [] {
  print "usage: nu scripts/mantlepkgs-sync.nu <check|generate|verify>"
}
