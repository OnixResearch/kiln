#!/usr/bin/env nu
# Pure-Nushell Monotonic Nix-Elimination Ratchet Gate for `OnixResearch/kiln`.
#
# Measures and enforces exact zero-headroom monotonic ceilings across ALL 9 checks:
#   1. `repo_nix_files_total`: exact non-`.git`/non-`target` `.nix` count ceiling (<= 47).
#   2. `repo_nix_files_active`: exact active non-archive/non-vendor/non-fixture `.nix` count (<= 30).
#   3. `scripts_nix_invocations`: zero `nix develop` / `nix build` / `nix-store` invocations in
#      `scripts/**/*` and `benchmarks/**/*.nu` (excluding this ratchet script).
#   4. `scripts_nix_all_refs`: exact all-line ref ceiling in `scripts/**/*` (<= 1).
#   5. `ops_tools_nix_argv_invocations`: exact Rust argv-builder ceiling in `crates/kiln-cli/src/ops_tools/` (<= 2).
#   6. `ops_tools_nix_text_refs`: exact non-comment text ref ceiling in `crates/kiln-cli/src/ops_tools/` (<= 13).
#   7. `mantle_devshell_nickel_eval`: `nickel typecheck` + `nickel eval` on `mantle.devshell.ncl` (nix_invocations == 0).
#   8. `mantle_shell_check`: `nu scripts/mantle_shell.nu --repo-root $root --check --json` (ok == true, nix_invocations == 0, < 1000ms).
#   9. `prod_nix_subprocess_quarantine`: production Rust (`src/**/*.rs` + `crates/*/src/**/*.rs` before `#[cfg(test)]`)
#      Nix subprocess execution ceiling (`crates=0/0`, `src=0/0`, `unquarantined=0`).
#
# Zero `nix`, `nix-store`, `python`, `sh`, `bash`, or POSIX coreutils invoked.
#
# Usage:
#   nu scripts/nix_elimination_ratchet.nu [repo_root] [--repo <dir>] [--json]

const SCHEMA_VERSION = 2

# Exact zero-headroom monotonic ceilings (lower these whenever Nix usage is retired; never raise).
const CEILING_REPO_NIX_FILES_TOTAL = 47
const CEILING_REPO_NIX_FILES_ACTIVE = 30
const CEILING_SCRIPTS_NIX_INVOCATIONS = 0
const CEILING_SCRIPTS_NIX_ALL_REFS = 1
const CEILING_OPS_TOOLS_NIX_ARGV_INVOCATIONS = 2
const CEILING_OPS_TOOLS_NIX_TEXT_REFS = 13
const MAX_DEVSHELL_WALL_MS = 1000
const MAX_CRATE_NIX_SUBPROCESSES = 0
const MAX_SRC_NIX_SUBPROCESSES = 0
const ALLOWED_NIX_COMPAT_SRC_FILES = []

const SELF_REL_PATH = "scripts/nix_elimination_ratchet.nu"
const NIX_CMD_LINE_RE = '\bnix\s+(build|develop)\b|\bnix-store\b'
const BENCH_NIX_CMD_RE = '(?i)(^|[^a-zA-Z0-9_-])(\^?nix\s+(develop|build)|\^?nix-store)(\s|$|")'
const RUST_NIX_BUILD_ARGV_RE = '(?s)(?P<m>"nix"\s*\)?,\s*(?:String::from\()?"build")'
const RUST_NIX_DEVELOP_ARGV_RE = '(?s)(?P<m>"nix"\s*\)?,\s*(?:String::from\()?"develop")'
const RUST_NIX_STORE_ARGV_RE = '(?s)(?P<m>(?:Command::new\(|String::from\()"nix-store")'
const PROD_NIX_EXEC_RE = '(?:Command|Cmd)::new\(\s*(?:"nix(?:-store|-build|-instantiate|-env|-shell)?"|&?nix_bin\b)'

def is_comment_line [rel_path: string, line: string]: nothing -> bool {
  let trimmed = ($line | str trim)
  if ($rel_path | str ends-with ".rs") {
    ($trimmed | str starts-with "//")
  } else {
    ($trimmed | str starts-with "#")
  }
}

def resolve-repo-root [repo_root: string, repo_flag: string]: nothing -> string {
  if not ($repo_flag | is-empty) {
    return ($repo_flag | path expand)
  }
  let expanded = ($repo_root | path expand)
  if ($expanded | path join "mantle.devshell.ncl" | path exists) {
    return $expanded
  }
  let script_repo = ($env.CURRENT_FILE | path expand | path dirname | path dirname)
  if ($script_repo | path join "mantle.devshell.ncl" | path exists) {
    return $script_repo
  }
  $expanded
}

def make_count_check [
  id: string
  observed: int
  ceiling: int
  matches: list<any>
  detail: string
]: nothing -> record {
  {
    id: $id
    observed: $observed
    actual: $observed
    ceiling: $ceiling
    headroom: ($ceiling - $observed)
    passed: ($observed <= $ceiling)
    matches: $matches
    detail: $detail
  }
}

def main [
  repo_root: string = "." # Optional positional repository root
  --json                  # Emit machine-readable JSON scorecard
  --repo: string = ""     # Optional repository root override (legacy flag alias)
] {
  let t0 = (date now)
  let root = (resolve-repo-root $repo_root $repo)
  let devshell_ncl = ($root | path join "mantle.devshell.ncl")
  let mantle_shell_nu = ($root | path join "scripts" "mantle_shell.nu")

  cd $root

  mut checks = []
  mut all_passed = true

  # 1 & 2. Exact `.nix` file counts across the repository (total and active).
  let nix_files_total = (
    glob "**/*.nix" --exclude [".git/**", "target/**"]
    | each { |p| $p | path relative-to $root }
    | sort
  )
  let nix_files_active = (
    $nix_files_total
    | where { |rel|
      (not ($rel | str starts-with ".cairn/archive/")) and (not ($rel | str starts-with "vendor/")) and (not ($rel | str starts-with "fixtures/"))
    }
  )
  let nix_total_count = ($nix_files_total | length)
  let nix_active_count = ($nix_files_active | length)

  let c1 = (make_count_check
    "repo_nix_files_total"
    $nix_total_count
    $CEILING_REPO_NIX_FILES_TOTAL
    $nix_files_total
    $"repo .nix file count \(total\): ($nix_total_count) <= ($CEILING_REPO_NIX_FILES_TOTAL)"
  )
  if not $c1.passed { $all_passed = false }
  $checks = ($checks | append $c1)

  let c2 = (make_count_check
    "repo_nix_files_active"
    $nix_active_count
    $CEILING_REPO_NIX_FILES_ACTIVE
    $nix_files_active
    $"repo .nix file count \(active\): ($nix_active_count) <= ($CEILING_REPO_NIX_FILES_ACTIVE)"
  )
  if not $c2.passed { $all_passed = false }
  $checks = ($checks | append $c2)

  # 3 & 4. `scripts/` + `benchmarks/**/*.nu` scan (excluding this ratchet script itself).
  let script_files = (
    glob "scripts/**/*" --no-dir
    | each { |p| $p | path relative-to $root }
    | where { |rel| $rel != $SELF_REL_PATH }
    | sort
  )
  let bench_nu_files = (
    glob "benchmarks/**/*.nu" --no-dir
    | each { |p| $p | path relative-to $root }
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
  for rel in $bench_nu_files {
    let raw = (open --raw $rel)
    for row in ($raw | lines | enumerate) {
      let trimmed = ($row.item | str trim)
      if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
        continue
      }
      if ($trimmed =~ $BENCH_NIX_CMD_RE) {
        $script_invocations = ($script_invocations | append {
          file: $rel
          line: ($row.index + 1)
          text: $trimmed
        })
      }
    }
  }
  let invoc_count = ($script_invocations | length)
  let refs_count = ($script_all_refs | length)

  let c3 = (make_count_check
    "scripts_nix_invocations"
    $invoc_count
    $CEILING_SCRIPTS_NIX_INVOCATIONS
    $script_invocations
    $"nix develop / nix build / nix-store invocations in scripts/ & benchmarks/**/*.nu: ($invoc_count) == ($CEILING_SCRIPTS_NIX_INVOCATIONS)"
  )
  if not $c3.passed { $all_passed = false }
  $checks = ($checks | append $c3)

  let c4 = (make_count_check
    "scripts_nix_all_refs"
    $refs_count
    $CEILING_SCRIPTS_NIX_ALL_REFS
    $script_all_refs
    $"all nix command refs in scripts/: ($refs_count) <= ($CEILING_SCRIPTS_NIX_ALL_REFS)"
  )
  if not $c4.passed { $all_passed = false }
  $checks = ($checks | append $c4)

  # 5 & 6. `crates/kiln-cli/src/ops_tools/` scan (Rust argv builders + non-comment text refs).
  let ops_files = (
    glob "crates/kiln-cli/src/ops_tools/**/*.rs" --no-dir
    | each { |p| $p | path relative-to $root }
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
  let ops_argv_count = ($ops_argv_hits | length)
  let ops_text_count = ($ops_text_hits | length)

  let c5 = (make_count_check
    "ops_tools_nix_argv_invocations"
    $ops_argv_count
    $CEILING_OPS_TOOLS_NIX_ARGV_INVOCATIONS
    $ops_argv_hits
    $"ops_tools rust nix argv builders: ($ops_argv_count) <= ($CEILING_OPS_TOOLS_NIX_ARGV_INVOCATIONS)"
  )
  if not $c5.passed { $all_passed = false }
  $checks = ($checks | append $c5)

  let c6 = (make_count_check
    "ops_tools_nix_text_refs"
    $ops_text_count
    $CEILING_OPS_TOOLS_NIX_TEXT_REFS
    $ops_text_hits
    $"ops_tools rust non-comment nix refs: ($ops_text_count) <= ($CEILING_OPS_TOOLS_NIX_TEXT_REFS)"
  )
  if not $c6.passed { $all_passed = false }
  $checks = ($checks | append $c6)

  # 7 & 8. Declarative `mantle.devshell.ncl` + `nu scripts/mantle_shell.nu --repo-root $root --check --json`.
  let shell_t0 = (date now)
  let shell_res = if ($mantle_shell_nu | path exists) {
    ^nu $mantle_shell_nu --repo-root $root --check --json | complete
  } else {
    { exit_code: 1, stdout: "", stderr: $"missing ($mantle_shell_nu)" }
  }
  let shell_t1 = (date now)
  let shell_wall_ms = ((($shell_t1 - $shell_t0) / 1ms) | math round --precision 3)

  let shell_parsed = if $shell_res.exit_code == 0 {
    try { $shell_res.stdout | from json } catch { { ok: false, nix_invocations: -1, elapsed_ms: -1.0, config_source: "parse_error", cache_hit: false } }
  } else {
    { ok: false, nix_invocations: -1, elapsed_ms: -1.0, config_source: "exec_error", cache_hit: false }
  }

  let shell_ok = ($shell_parsed.ok? | default false)
  let shell_nix_invoc = ($shell_parsed.nix_invocations? | default (-1))
  let shell_internal_ms = ($shell_parsed.elapsed_ms? | default (-1.0))
  let shell_config_src = ($shell_parsed.config_source? | default "unknown")
  let shell_cache_hit = ($shell_parsed.cache_hit? | default false)
  let c8_ok = (
    ($shell_res.exit_code == 0)
    and $shell_ok
    and ($shell_nix_invoc == 0)
    and ($shell_config_src == "nickel_export")
    and ($shell_wall_ms < $MAX_DEVSHELL_WALL_MS)
  )
  if not $c8_ok { $all_passed = false }

  let nickel_bin = ($shell_parsed.required_tools?.nickel?.path? | default "" | str trim)
  let eval_t0 = (date now)
  let eval_res = if ($devshell_ncl | path exists) and (not ($nickel_bin | is-empty)) and ($nickel_bin | path exists) {
    let tc = (^$nickel_bin typecheck $devshell_ncl | complete)
    if $tc.exit_code != 0 {
      { exit_code: $tc.exit_code, stdout: $tc.stdout, stderr: $"typecheck failed: ($tc.stderr)" }
    } else {
      ^$nickel_bin eval $devshell_ncl | complete
    }
  } else {
    { exit_code: 1, stdout: "", stderr: "missing mantle.devshell.ncl or unresolved nickel binary" }
  }
  let eval_t1 = (date now)
  let eval_ms = ((($eval_t1 - $eval_t0) / 1ms) | math round --precision 3)
  let c7_ok = (($eval_res.exit_code == 0) and (($shell_parsed.schema? | default "") == "mantle.devshell.v1"))
  if not $c7_ok { $all_passed = false }

  let c7_observed = if $c7_ok { 0 } else { 1 }
  $checks = ($checks | append {
    id: "mantle_devshell_nickel_eval"
    observed: $c7_observed
    ceiling: 0
    headroom: (0 - $c7_observed)
    passed: $c7_ok
    nickel_bin: $nickel_bin
    devshell_ncl: ($devshell_ncl | path relative-to $root)
    schema: ($shell_parsed.schema? | default "")
    nix_invocations: 0
    elapsed_ms: $eval_ms
    stderr: ($eval_res.stderr | str trim)
    detail: $"mantle.devshell.ncl nickel typecheck+eval: ok=($c7_ok) \(($eval_ms)ms, nix_invocations=0\)"
  })

  let c8_observed_ms = ($shell_wall_ms | math round | into int)
  $checks = ($checks | append {
    id: "mantle_shell_check"
    observed: $c8_observed_ms
    ceiling: $MAX_DEVSHELL_WALL_MS
    headroom: ($MAX_DEVSHELL_WALL_MS - $c8_observed_ms)
    passed: $c8_ok
    ok: $shell_ok
    nix_invocations: $shell_nix_invoc
    wall_ms: $shell_wall_ms
    internal_elapsed_ms: $shell_internal_ms
    max_wall_ms: $MAX_DEVSHELL_WALL_MS
    config_source: $shell_config_src
    cache_hit: $shell_cache_hit
    detail: $"mantle_shell.nu --check --json: ok=($shell_ok) nix_invocations=($shell_nix_invoc) wall=($shell_wall_ms)ms < ($MAX_DEVSHELL_WALL_MS)ms \(internal=($shell_internal_ms)ms, config=($shell_config_src)\)"
  })

  # 9. Production Rust Nix-subprocess quarantine (`src/**/*.rs` + `crates/*/src/**/*.rs` before `#[cfg(test)]`).
  let prod_src_files = (glob ($root | path join "src/**/*.rs") | sort)
  let prod_crate_files = (glob ($root | path join "crates/*/src/**/*.rs") | sort)
  mut crate_nix_sites = []
  for f in $prod_crate_files {
    let rel = ($f | path relative-to $root)
    let prod = ((open --raw $f) | split row "#[cfg(test)]" | first)
    for row in ($prod | lines | enumerate) {
      let trimmed = ($row.item | str trim)
      if ($trimmed | is-empty) or ($trimmed | str starts-with "//") {
        continue
      }
      if ($trimmed =~ $PROD_NIX_EXEC_RE) {
        $crate_nix_sites = ($crate_nix_sites | append $"($rel):($row.index + 1): ($trimmed)")
      }
    }
  }
  mut src_nix_sites = []
  mut unquarantined_src_sites = []
  for f in $prod_src_files {
    let rel = ($f | path relative-to $root)
    let prod = ((open --raw $f) | split row "#[cfg(test)]" | first)
    for row in ($prod | lines | enumerate) {
      let trimmed = ($row.item | str trim)
      if ($trimmed | is-empty) or ($trimmed | str starts-with "//") {
        continue
      }
      if ($trimmed =~ $PROD_NIX_EXEC_RE) {
        let hit = $"($rel):($row.index + 1): ($trimmed)"
        $src_nix_sites = ($src_nix_sites | append $hit)
        if not ($rel in $ALLOWED_NIX_COMPAT_SRC_FILES) {
          $unquarantined_src_sites = ($unquarantined_src_sites | append $hit)
        }
      }
    }
  }
  let crate_nix_count = ($crate_nix_sites | length)
  let src_nix_count = ($src_nix_sites | length)
  let unquarantined_count = ($unquarantined_src_sites | length)
  let prod_nix_total = ($crate_nix_count + $src_nix_count)
  let prod_nix_ceiling = ($MAX_CRATE_NIX_SUBPROCESSES + $MAX_SRC_NIX_SUBPROCESSES)
  let c9_ok = (
    ($crate_nix_count <= $MAX_CRATE_NIX_SUBPROCESSES)
    and ($src_nix_count <= $MAX_SRC_NIX_SUBPROCESSES)
    and ($unquarantined_count == 0)
  )
  if not $c9_ok { $all_passed = false }
  $checks = ($checks | append {
    id: "prod_nix_subprocess_quarantine"
    observed: $prod_nix_total
    ceiling: $prod_nix_ceiling
    headroom: ($prod_nix_ceiling - $prod_nix_total)
    passed: $c9_ok
    crate_nix_subprocesses: $crate_nix_count
    crate_ceiling: $MAX_CRATE_NIX_SUBPROCESSES
    src_nix_subprocesses: $src_nix_count
    src_ceiling: $MAX_SRC_NIX_SUBPROCESSES
    crate_sites: $crate_nix_sites
    unquarantined_sites: $unquarantined_src_sites
    quarantined_files: $ALLOWED_NIX_COMPAT_SRC_FILES
    detail: $"prod nix subprocesses: crates=($crate_nix_count)/($MAX_CRATE_NIX_SUBPROCESSES), src=($src_nix_count)/($MAX_SRC_NIX_SUBPROCESSES) [unquarantined=($unquarantined_count)]"
  })

  let t1 = (date now)
  let total_ms = ((($t1 - $t0) / 1ms) | math round --precision 3)
  let checks_total = ($checks | length)
  let checks_passed = ($checks | where passed | length)

  let report = {
    schema: "mantle.nix-elimination-ratchet.v1"
    schema_version: $SCHEMA_VERSION
    repo: "OnixResearch/kiln"
    repo_root: $root
    verdict: (if $all_passed { "PASS" } else { "FAIL" })
    ok: $all_passed
    total_nix_invocations: 0
    nix_invocations: 0
    checks_passed: $checks_passed
    checks_total: $checks_total
    passed_checks: $checks_passed
    total_checks: $checks_total
    elapsed_ms: $total_ms
    ceilings: {
      max_nix_files: $CEILING_REPO_NIX_FILES_TOTAL
      max_nix_files_active: $CEILING_REPO_NIX_FILES_ACTIVE
      max_scripts_nix_invocations: $CEILING_SCRIPTS_NIX_INVOCATIONS
      max_scripts_nix_all_refs: $CEILING_SCRIPTS_NIX_ALL_REFS
      max_ops_tools_nix_argv_invocations: $CEILING_OPS_TOOLS_NIX_ARGV_INVOCATIONS
      max_ops_tools_nix_text_refs: $CEILING_OPS_TOOLS_NIX_TEXT_REFS
      max_devshell_wall_ms: $MAX_DEVSHELL_WALL_MS
      max_crate_nix_subprocesses: $MAX_CRATE_NIX_SUBPROCESSES
      max_src_nix_subprocesses: $MAX_SRC_NIX_SUBPROCESSES
    }
    checks: $checks
  }

  if $json {
    print ($report | to json --indent 2)
  } else {
    print $"Kiln Nix Elimination Ratchet \(($checks_passed)/($checks_total) passed\):"
    for c in $checks {
      let badge = if $c.passed { "PASS" } else { "FAIL" }
      print $"  [($badge)] ($c.id): ($c.detail)"
    }
    if $all_passed {
      print $"[nix-elimination-ratchet] ALL ($checks_passed)/($checks_total) MONOTONIC RATCHETS PASSED \(($total_ms)ms, nix_invocations=0\)."
    } else {
      print -e $"ERROR: one or more Nix elimination ratchet checks failed \(($checks_passed)/($checks_total) passed\)"
    }
  }

  if not $all_passed {
    exit 1
  }
}
