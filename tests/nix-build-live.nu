#!/usr/bin/env nu

def main [] {
  const script_dir = (path self | path dirname)
  let root = ($script_dir | path join ".." | path expand)
  cd $root

  # Make the real discovery producer available without relying on a prior check.
  let cohort_drv = (^nix eval --raw $"path:($root)#checks.x86_64-linux.nix-eval-jobs-cohort.drvPath" | str trim)
  let refs = (
    ^nix-store -q --references $cohort_drv
    | lines
    | where {|r| ($r =~ '(nix-eval-jobs|cohort)') and ($r | str ends-with ".drv") }
  )
  for reference in $refs {
    ^nix-store --realise $reference | ignore
  }

  # Materialize the fixture flake as an immutable store source.
  let job_source = (
    ^nix store add-path
      ($root | path join "fixtures" "nix-eval-jobs" "cohort" "a0cd02231c58974a6b5aaa3712069b071047162e" "jobset")
      --extra-experimental-features nix-command
    | str trim
  )

  with-env { KILN_NIX_JOB_SOURCE: $job_source } {
    ^cargo test -p kiln-adapter-nix --features nix-live --offline
    ^cargo test -p kiln-nix-build --features nix-live --offline
  }
}
