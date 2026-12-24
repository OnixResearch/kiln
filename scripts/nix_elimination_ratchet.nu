#!/usr/bin/env nu
# Pure-Nushell Nix Elimination Monotonic Ratchet for `OnixResearch/kiln`.
#
# Measures and enforces exact zero-headroom monotonic ceilings for:
#   1. `.nix` files in the repository (both total and active non-archive/non-vendor/non-fixture).
#   2. `nix build` / `nix develop` / `nix-store` invocations & references in `scripts/`.
#   3. `nix build` / `nix develop` / `nix-store` Rust argv builders & text references in
#      `crates/kiln-cli/src/ops_tools/`.
#
# Zero `nix`, `nix-store`, `python`, `sh`, `bash`, or POSIX coreutils invoked.

const SCHEMA_VERSION = 1

# Exact zero-headroom monotonic ceilings (lower these whenever Nix usage is retired; never raise).
const CEILING_REPO_NIX_FILES_TOTAL = 47
const CEILING_REPO_NIX_FILES_ACTIVE = 30
const CEILING_SCRIPTS_NIX_INVOCATIONS = 0
const CEILING_SCRIPTS_NIX_ALL_REFS = 1
const CEILING_OPS_TOOLS_NIX_ARGV_INVOCATIONS = 2
const CEILING_OPS_TOOLS_NIX_TEXT_REFS = 14

const SELF_REL_PATH = "scripts/nix_elimination_ratchet.nu"
const NIX_CMD_LINE_RE = '\bnix\s+(build|develop)\b|\bnix-store\b'
const RUST_NIX_BUILD_ARGV_RE = '(?s)(?P<m>"nix"\s*\)?,\s*(?:String::from\()?"build")'
const RUST_NIX_DEVELOP_ARGV_RE = '(?s)(?P<m>"nix"\s*\)?,\s*(?:String::from\()?"develop")'
const RUST_NIX_STORE_ARGV_RE = '(?s)(?P<m>(?:Command::new\(|String::from\()"nix-store")'

def is_comment_line [rel_path: string, line: string] {
  let trimmed = ($line | str trim)
  if ($rel_path | str ends-with ".rs") {
    ($trimmed | str starts-with "//")
  } else {
    ($trimmed | str starts-with "#")
  }
}

def make_check [id: string, observed: int, ceiling: int, matches: list<any>] {
  {
    id: $id
    observed: $observed
    ceiling: $ceiling
    headroom: ($ceiling - $observed)
    passed: ($observed <= $ceiling)
    matches: $matches
  }
}

def main [
  --json                 # Emit machine-readable JSON scorecard
  --repo: string = ""    # Optional repository root override
] {
  let repo_root = (
    if ($repo | is-empty) {
      $env.CURRENT_FILE | path expand | path dirname | path dirname
    } else {
      $repo | path expand
    }
  )

  cd $repo_root

  # 1. `.nix` file counts across the repository.
  let nix_files_total = (
    glob "**/*.nix" --exclude [".git/**", "target/**"]
    | each { |p| $p | path relative-to $repo_root }
    | sort
  )
  let nix_files_active = (
    $nix_files_total
    | where { |rel|
      (not ($rel | str starts-with ".cairn/archive/")) and (not ($rel | str starts-with "vendor/")) and (not ($rel | str starts-with "fixtures/"))
    }
  )

  # 2. `scripts/` scan (excluding this ratchet script itself).
  let script_files = (
    glob "scripts/**/*" --no-dir
    | each { |p| $p | path relative-to $repo_root }
    | where { |rel| $rel != $SELF_REL_PATH }
    | sort
  )
  mut script_invocations = []
  mut script_all_refs = []
  for rel in $script_files {
    let raw = (open --raw $rel)
    for row in ($raw | lines | enumerate) {
      let line = $row.item
      if ($line =~ $NIX_CMD_LINE_RE) {
        let entry = {
          file: $rel
          line: ($row.index + 1)
          text: ($line | str trim)
        }
        $script_all_refs = ($script_all_refs | append $entry)
        if not (is_comment_line $rel $line) {
          $script_invocations = ($script_invocations | append $entry)
        }
      }
    }
  }

  # 3. `crates/kiln-cli/src/ops_tools/` scan (Rust argv builders + non-comment text refs).
  let ops_files = (
    glob "crates/kiln-cli/src/ops_tools/**/*.rs" --no-dir
    | each { |p| $p | path relative-to $repo_root }
    | sort
  )
  mut ops_argv_hits = []
  mut ops_text_hits = []
  for rel in $ops_files {
    let raw = (open --raw $rel)
    let is_test_file = ($rel | str ends-with "_tests.rs")

    if not $is_test_file {
      let build_count = ($raw | parse -r $RUST_NIX_BUILD_ARGV_RE | length)
      let develop_count = ($raw | parse -r $RUST_NIX_DEVELOP_ARGV_RE | length)
      let store_count = ($raw | parse -r $RUST_NIX_STORE_ARGV_RE | length)
      if $build_count > 0 {
        for _ in 0..<$build_count {
          $ops_argv_hits = ($ops_argv_hits | append { file: $rel, kind: "nix_build_argv" })
        }
      }
      if $develop_count > 0 {
        for _ in 0..<$develop_count {
          $ops_argv_hits = ($ops_argv_hits | append { file: $rel, kind: "nix_develop_argv" })
        }
      }
      if $store_count > 0 {
        for _ in 0..<$store_count {
          $ops_argv_hits = ($ops_argv_hits | append { file: $rel, kind: "nix_store_argv" })
        }
      }
    }

    for row in ($raw | lines | enumerate) {
      let line = $row.item
      if (not (is_comment_line $rel $line)) and ($line =~ $NIX_CMD_LINE_RE) {
        $ops_text_hits = ($ops_text_hits | append {
          file: $rel
          line: ($row.index + 1)
          text: ($line | str trim)
        })
      }
    }
  }

  let checks = [
    (make_check "repo_nix_files_total" ($nix_files_total | length) $CEILING_REPO_NIX_FILES_TOTAL $nix_files_total)
    (make_check "repo_nix_files_active" ($nix_files_active | length) $CEILING_REPO_NIX_FILES_ACTIVE $nix_files_active)
    (make_check "scripts_nix_invocations" ($script_invocations | length) $CEILING_SCRIPTS_NIX_INVOCATIONS $script_invocations)
    (make_check "scripts_nix_all_refs" ($script_all_refs | length) $CEILING_SCRIPTS_NIX_ALL_REFS $script_all_refs)
    (make_check "ops_tools_nix_argv_invocations" ($ops_argv_hits | length) $CEILING_OPS_TOOLS_NIX_ARGV_INVOCATIONS $ops_argv_hits)
    (make_check "ops_tools_nix_text_refs" ($ops_text_hits | length) $CEILING_OPS_TOOLS_NIX_TEXT_REFS $ops_text_hits)
  ]

  let failed = ($checks | where passed == false)
  let ok = ($failed | is-empty)
  let report = {
    schema_version: $SCHEMA_VERSION
    repo: $repo_root
    ok: $ok
    passed_checks: ($checks | where passed == true | length)
    total_checks: ($checks | length)
    checks: $checks
  }

  if $json {
    print ($report | to json)
  } else {
    print $"Kiln Nix Elimination Ratchet \(($report.passed_checks)/($report.total_checks) passed\):"
    for c in $checks {
      let badge = if $c.passed { "PASS" } else { "FAIL" }
      print $"  [($badge)] ($c.id): observed=($c.observed) ceiling=($c.ceiling) headroom=($c.headroom)"
    }
    if not $ok {
      print -e "ERROR: one or more Nix elimination ratchet ceilings were exceeded"
    }
  }

  if not $ok {
    exit 1
  }
}
