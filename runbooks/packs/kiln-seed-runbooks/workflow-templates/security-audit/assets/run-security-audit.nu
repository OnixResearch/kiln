#!/usr/bin/env nu
# Reviewed seed runbook script: security-audit.
#
# Executes read-only security and policy checks (cairn validate, cargo-audit,
# octet) against a target checkout and writes a structured Provenance summary
# receipt (`kiln.runbook.security-audit-receipt.v1`). Unavailable tools or
# offline advisory databases are reported explicitly as `unavailable`, never
# fabricated as `pass`.

const VALID_SCOPES = ["all", "cairn", "cargo-audit", "octet"]

def ptype [p: string] {
  $p | path type | default ""
}

def find_exe [name: string] {
  let found = (which $name | where type == "external")
  if ($found | is-empty) { null } else { $found | get 0.path }
}

def tail_str [s: string, limit: int] {
  let len = ($s | str length)
  if $len > $limit {
    $s | str substring ($len - $limit)..
  } else {
    $s
  }
}

def parse_bool_param [raw: any] {
  let t = ($raw | describe)
  if $t == "bool" {
    $raw
  } else if $t == "string" {
    match $raw {
      "true" => true
      "false" => false
      _ => { error make { msg: $"invalid boolean parameter: ($raw)" } }
    }
  } else {
    error make { msg: $"invalid boolean parameter: ($raw)" }
  }
}

def safe_relative_path [raw: string] {
  if ($raw | is-empty) or (($raw | str length) > 128) or ($raw | str contains "\u{0}") {
    error make { msg: "invalid crate_root" }
  }
  if ($raw | str starts-with "/") {
    error make { msg: "unsafe relative crate_root" }
  }
  if $raw == "." {
    return "."
  }
  let parts = ($raw | split row "/")
  if ($parts | any { |p| ($p == "") or ($p == "..") or ($p | str starts-with "-") }) {
    error make { msg: "unsafe relative crate_root" }
  }
  let filtered = ($parts | where { |p| $p != "." })
  if ($filtered | is-empty) { "." } else { $filtered | str join "/" }
}

def is_within_root [root: string, target: string] {
  let norm_root = ($root | path expand)
  let norm_target = ($target | path expand)
  ($norm_target == $norm_root) or ($norm_target | str starts-with $"($norm_root)/")
}

def resolve_receipt_path [work_root: string, default_name: string] {
  let raw_env = ($env.KILN_RECEIPT_PATH? | default "")
  let raw = if ($raw_env | is-empty) { $default_name } else { $raw_env }
  if ($raw | str contains "\u{0}") {
    error make { msg: "invalid KILN_RECEIPT_PATH" }
  }
  if ($raw | str starts-with "/") {
    let parent = ($raw | path dirname)
    if ((ptype $raw) == "symlink") or ((ptype $parent) == "symlink") {
      error make { msg: $"refusing symlinked receipt path: ($raw)" }
    }
    if (ptype $raw) == "dir" {
      error make { msg: $"receipt path is a directory: ($raw)" }
    }
    return $raw
  }
  let parts = ($raw | split row "/")
  if ($raw == ".") or ($parts | is-empty) or ($parts | any { |p| ($p == "..") or ($p == "") }) {
    error make { msg: $"unsafe relative receipt path: ($raw)" }
  }
  let filtered = ($parts | where { |p| $p != "." })
  if ($filtered | is-empty) {
    error make { msg: $"unsafe relative receipt path: ($raw)" }
  }
  mut cur = $work_root
  let last_idx = (($filtered | length) - 1)
  for entry in ($filtered | enumerate) {
    $cur = ($cur | path join $entry.item)
    let t = (ptype $cur)
    if $t == "symlink" {
      error make { msg: $"refusing symlink in receipt path: ($cur)" }
    }
    if ($entry.index < $last_idx) and ($t != "") and ($t != "dir") {
      error make { msg: $"non-directory component in receipt path: ($cur)" }
    }
  }
  let resolved = ($cur | path expand)
  let work_resolved = ($work_root | path expand)
  if ($resolved == $work_resolved) or (not ($resolved | str starts-with $"($work_resolved)/")) {
    error make { msg: $"receipt path escapes work root: ($raw)" }
  }
  if (ptype $cur) == "dir" {
    error make { msg: $"receipt path is a directory: ($cur)" }
  }
  $cur
}

def write_text_nofollow [path: string, content: string] {
  let parent = ($path | path dirname)
  if ((ptype $path) == "symlink") or ((ptype $parent) == "symlink") {
    error make { msg: $"refusing symlinked path: ($path)" }
  }
  if (ptype $parent) == "" {
    mkdir $parent
  }
  if ((ptype $parent) == "symlink") or ((ptype $path) == "symlink") or ((ptype $path) == "dir") {
    error make { msg: $"refusing unsafe path: ($path)" }
  }
  $content | save --force $path
}

def run_tool_check [tool: string, argv: list<string>, cwd: string] {
  let bin = ($argv | get 0)
  let args = ($argv | skip 1)
  let res = (try {
    cd $cwd
    ^$bin ...$args | complete
  } catch {
    return {
      exit_code: null,
      status: "unavailable",
      summary: $"($bin) not found on PATH",
      tool: $tool,
    }
  })
  let raw_out = if not ($res.stdout | is-empty) { $res.stdout } else { $res.stderr }
  let summary = (tail_str ($raw_out | str trim) 1024)
  let status = if $res.exit_code == 0 { "pass" } else { "fail" }
  mut rec = {
    exit_code: $res.exit_code,
    status: $status,
    summary: $summary,
    tool: $tool,
  }
  if ($tool == "cargo-audit") and ($status == "pass") and (not ($res.stdout | is-empty)) {
    let findings = (try {
      let parsed = ($res.stdout | from json)
      $parsed.vulnerabilities?.list? | default [] | length
    } catch {
      null
    })
    if $findings != null {
      $rec = ($rec | insert findings_count $findings)
    }
  }
  $rec
}

def check_cairn [target_dir: string] {
  let cairn_bin = (find_exe "cairn")
  if $cairn_bin == null {
    return {
      exit_code: null,
      status: "unavailable",
      summary: "cairn executable not found on PATH",
      tool: "cairn",
    }
  }
  let policy = ($target_dir | path join "cairn-policy" "generated" "cairn-policy.json")
  let argv = if (ptype $policy) == "file" {
    [$cairn_bin, "validate", "--root", $target_dir, "--policy", $policy]
  } else {
    [$cairn_bin, "validate", "--root", $target_dir]
  }
  run_tool_check "cairn" $argv $target_dir
}

def check_cargo_audit [target_dir: string] {
  let lockfile = ($target_dir | path join "Cargo.lock")
  if (ptype $lockfile) != "file" {
    return {
      exit_code: null,
      status: "skipped",
      summary: "Cargo.lock absent in target directory",
      tool: "cargo-audit",
    }
  }
  let ca_bin = (find_exe "cargo-audit")
  let cargo_bin = (find_exe "cargo")
  let exec_bin = if $ca_bin != null {
    $ca_bin
  } else if $cargo_bin != null {
    let probe = (try { ^$cargo_bin audit --version | complete } catch { null })
    if ($probe == null) or ($probe.exit_code != 0) {
      return {
        exit_code: null,
        status: "unavailable",
        summary: "cargo-audit subcommand unavailable",
        tool: "cargo-audit",
      }
    }
    $cargo_bin
  } else {
    return {
      exit_code: null,
      status: "unavailable",
      summary: "cargo-audit executable unavailable",
      tool: "cargo-audit",
    }
  }

  let advisory_db = ($env.CARGO_AUDIT_DB? | default "")
  let home_db = (($env.HOME? | default "") | path join ".cargo" "advisory-db")
  let argv = if not ($advisory_db | is-empty) {
    [$exec_bin, "audit", "--json", "--file", $lockfile, "--db", $advisory_db, "--no-fetch"]
  } else if (not (($env.HOME? | default "") | is-empty)) and ($home_db | path exists) {
    [$exec_bin, "audit", "--json", "--file", $lockfile, "--no-fetch"]
  } else {
    return {
      exit_code: null,
      status: "unavailable",
      summary: "offline advisory-db not provisioned (refusing unverified network fetch)",
      tool: "cargo-audit",
    }
  }
  run_tool_check "cargo-audit" $argv $target_dir
}

def check_octet [target_dir: string] {
  let octet_bin = (find_exe "octet-standards")
  if $octet_bin == null {
    return {
      exit_code: null,
      status: "unavailable",
      summary: "octet-standards executable not found on PATH",
      tool: "octet",
    }
  }
  let artifacts_dir = ($env.OCTET_POLICY_ARTIFACTS_DIR? | default "")
  let registry_path = ($env.OCTET_POLICY_REGISTRY? | default "")
  let argv = if (not ($artifacts_dir | is-empty)) and ((ptype $artifacts_dir) == "dir") {
    [$octet_bin, "check", "--policy-artifacts-dir", $artifacts_dir, "--source", $target_dir, "--output", "json"]
  } else if (not ($registry_path | is-empty)) and ((ptype $registry_path) == "file") {
    [$octet_bin, "check", "--registry", $registry_path, "--source", $target_dir, "--output", "json"]
  } else {
    return {
      exit_code: null,
      status: "unavailable",
      summary: "octet-standards policy artifacts/registry not configured (set OCTET_POLICY_ARTIFACTS_DIR or OCTET_POLICY_REGISTRY)",
      tool: "octet",
    }
  }
  run_tool_check "octet" $argv $target_dir
}

def main [
  crate_root_arg?: string
  scope_arg?: string
  strict_arg?: any
] {
  let crate_root_raw = ($crate_root_arg | default ($env.LATTICE_PARAM_CRATE_ROOT? | default "."))
  let scope = ($scope_arg | default ($env.LATTICE_PARAM_AUDIT_SCOPE? | default "all"))
  let strict_raw = ($strict_arg | default ($env.LATTICE_PARAM_STRICT? | default "true"))

  if not ($scope in $VALID_SCOPES) {
    print -e $"invalid audit_scope: ($scope)"
    exit 2
  }

  let cfg = (try {
    let rel_root = (safe_relative_path $crate_root_raw)
    let strict = (parse_bool_param $strict_raw)
    let work_dir_raw = ($env.KILN_WORK_DIR? | default ".")
    if (ptype $work_dir_raw) != "dir" {
      error make { msg: "work root missing" }
    }
    let work_root = ($work_dir_raw | path expand)
    let receipt_path = (resolve_receipt_path $work_root "security-audit-receipt.json")
    { rel_root: $rel_root, strict: $strict, work_root: $work_root, receipt_path: $receipt_path }
  } catch { |err|
    print -e $"unsafe security-audit configuration: ($err.msg)"
    exit 2
  })

  let target_dir = (($cfg.work_root | path join $cfg.rel_root) | path expand)
  if not (is_within_root $cfg.work_root $target_dir) {
    print -e "crate_root escapes work root"
    exit 2
  }

  mut checks = []
  if ($scope == "all") or ($scope == "cairn") {
    $checks = ($checks | append (check_cairn $target_dir))
  }
  if ($scope == "all") or ($scope == "cargo-audit") {
    $checks = ($checks | append (check_cargo_audit $target_dir))
  }
  if ($scope == "all") or ($scope == "octet") {
    $checks = ($checks | append (check_octet $target_dir))
  }

  let has_fail = ($checks | any { |c| $c.status == "fail" })
  let has_unavailable = ($checks | any { |c| $c.status == "unavailable" })
  let overall_status = if $has_fail {
    "fail"
  } else if $has_unavailable {
    "incomplete"
  } else {
    "pass"
  }

  let receipt = {
    audit_scope: $scope,
    checks: $checks,
    crate_root: $cfg.rel_root,
    grants_authority: false,
    mode: "read_only",
    non_claims: [
      "Read-only audit summary receipt records observed check outputs only; it grants no merge, approval, or release authority.",
      "Unavailable or skipped checks are never treated as passing.",
    ],
    overall_status: $overall_status,
    runbook_id: "security-audit",
    schema: "kiln.runbook.security-audit-receipt.v1",
    source_repository: ($env.LATTICE_SOURCE_REPOSITORY? | default ""),
    source_revision: ($env.LATTICE_SOURCE_REVISION? | default ""),
    strict: $cfg.strict,
  }

  try {
    write_text_nofollow $cfg.receipt_path $"($receipt | to json --indent 2)\n"
  } catch { |err|
    print -e $"failed writing receipt safely: ($err.msg)"
    exit 2
  }
  print ($receipt | to json -r)

  if $has_fail or ($cfg.strict and $has_unavailable) {
    exit 1
  }
  exit 0
}
