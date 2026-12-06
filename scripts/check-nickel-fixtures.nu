#!/usr/bin/env nu
# Check every Nickel fixture without the Nix build sandbox: negatives must be
# rejected and positives must export.
# Requires `nickel` on PATH, normally supplied by `nix develop`.

def --wrapped run-nickel [...args] {
  ^nickel ...$args | complete
}

def main [] {
  const script_dir = (path self | path dirname)
  let repo_root = ($script_dir | path join ".." | path expand)
  cd $repo_root

  mut negative_count = 0
  for fixture in (glob "config/fixtures/negative-*.ncl" | sort) {
    $negative_count = $negative_count + 1
    let res = (run-nickel export $fixture)
    if $res.exit_code == 0 {
      error make { msg: $"negative Nickel fixture passed: ($fixture)" }
    }
  }

  for fixture in (glob "config/fixtures/*-negative.ncl" | sort) {
    $negative_count = $negative_count + 1
    let res = (run-nickel export $fixture)
    if $res.exit_code == 0 {
      error make { msg: $"negative Nickel fixture passed: ($fixture)" }
    }
    let rel = ($fixture | path relative-to $repo_root)
    if ($rel | str starts-with "config/fixtures/runbook-registry-") and ($rel | str ends-with "-negative.ncl") {
      if (not ($res.stderr | str contains "runbook-registry.ncl")) or ($res.stderr | str contains "contract.Equal") {
        error make { msg: $"negative Nickel fixture failed outside runbook-registry.ncl contract: ($rel)" }
      }
    }
  }

  for fixture in (glob "deployment/fixtures/negative-*.ncl" | sort) {
    $negative_count = $negative_count + 1
    let res = (run-nickel export $fixture)
    if $res.exit_code == 0 {
      error make { msg: $"negative Nickel fixture passed: ($fixture)" }
    }
  }

  mut positive_count = 0
  for fixture in (glob "config/fixtures/*positive*.ncl" | sort) {
    $positive_count = $positive_count + 1
    let res = (run-nickel export $fixture)
    if $res.exit_code != 0 {
      error make { msg: $"positive Nickel fixture failed: ($fixture)\n($res.stderr)" }
    }
  }

  # deployment/fixtures/module-positive.ncl imports a generated onix.ncl that is
  # not part of the source tree, so only the source-complete positive is checked.
  for fixture in (glob "deployment/fixtures/positive.ncl" | sort) {
    $positive_count = $positive_count + 1
    let res = (run-nickel export $fixture)
    if $res.exit_code != 0 {
      error make { msg: $"positive Nickel fixture failed: ($fixture)\n($res.stderr)" }
    }
  }

  $positive_count = $positive_count + 1
  let hosted_res = (run-nickel export "config/hosted-pipeline-example.ncl")
  if $hosted_res.exit_code != 0 {
    error make { msg: $"positive Nickel fixture failed: config/hosted-pipeline-example.ncl\n($hosted_res.stderr)" }
  }

  # Committed JSON exports verified against their Nickel sources.
  let committed_exports = [
    ["config/fixtures/source-projection-positive.ncl" "fixtures/source-projection/definition.json"]
    ["config/fixtures/source-projection-restricted-positive.ncl" "fixtures/source-projection/restricted/corpus.json"]
    ["config/fixtures/review-queue-wait-positive.ncl" "fixtures/review-queue-wait/load.json"]
    ["config/fixtures/plan-review-positive.ncl" "fixtures/plan-review/cases.json"]
    ["config/fixtures/workspace-corpus-positive.ncl" "fixtures/workspace-corpus/corpus.json"]
    ["config/fixtures/build-input-corpus-positive.ncl" "fixtures/build-inputs/corpus.json"]
    ["config/fixtures/inventory-producers-positive.ncl" "fixtures/inventory/producers/profile.json"]
    ["config/fixtures/fair-admission-serving-positive.ncl" "fixtures/fair-admission/serving-policy.json"]
    ["config/fixtures/fair-admission-lineage-positive.ncl" "fixtures/fair-admission/recursive-lineage.json"]
    ["config/fixtures/fair-admission-host-owner-positive.ncl" "fixtures/fair-admission/host-owner.json"]
  ]
  for pair in $committed_exports {
    let src = ($pair | get 0)
    let dst = ($pair | get 1)
    let res = (run-nickel export --format json $src)
    if $res.exit_code != 0 {
      error make { msg: $"failed exporting ($src): ($res.stderr)" }
    }
    let committed = (open --raw $dst)
    if $res.stdout != $committed {
      error make { msg: $"stale export: regenerate ($dst) from ($src)" }
    }
  }

  # Implementation authority config (kiln.implementation-authority-config.v1).
  for fixture in (glob "config/fixtures/implementation-authority-accept-*.ncl" | sort) {
    $positive_count = $positive_count + 1
    let res = (run-nickel export --format json $fixture)
    if $res.exit_code != 0 {
      error make { msg: $"positive Nickel fixture failed: ($fixture)\n($res.stderr)" }
    }
  }
  for fixture in (glob "config/fixtures/implementation-authority-reject-*.ncl" | sort) {
    $negative_count = $negative_count + 1
    let res = (run-nickel export $fixture)
    if $res.exit_code == 0 {
      error make { msg: $"negative Nickel fixture passed: ($fixture)" }
    }
    if not ($res.stderr | str contains "contract broken") {
      error make { msg: $"negative Nickel fixture failed without a contract violation: ($fixture)\n($res.stderr)" }
    }
  }

  let profiles = ((glob "config/*.ncl") | append (glob "deployment/*.ncl") | sort)
  for profile in $profiles {
    let rel = ($profile | path relative-to $repo_root)
    # config/mantle-canary.ncl imports Mantle's runtime-injected `lib.ncl`.
    if $rel == "config/mantle-canary.ncl" {
      continue
    }
    let res = (run-nickel typecheck $profile)
    if $res.exit_code != 0 {
      error make { msg: $"Nickel typecheck failed: ($rel)\n($res.stderr)" }
    }
  }

  let all_ncl = ((glob "config/**/*.ncl") | append (glob "deployment/**/*.ncl") | sort)
  let fmt_res = (run-nickel format --check ...$all_ncl)
  if $fmt_res.exit_code != 0 {
    error make { msg: $"Nickel formatting check failed\n($fmt_res.stderr)" }
  }

  print $"Nickel fixture gate passed \(($positive_count) positive, ($negative_count) negative\)"
}
