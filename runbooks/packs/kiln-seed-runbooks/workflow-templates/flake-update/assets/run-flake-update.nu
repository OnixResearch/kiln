#!/usr/bin/env nu
# Reviewed seed runbook script: flake-update.
#
# Runs `nix flake update` (bounded by update_scope) and optional verification
# (`nix flake check --no-build`) inside the candidate checkout, emits a bounded
# provenance receipt JSON, and stops prior to any publication or push.

const VALID_SCOPES = ["all", "nixpkgs", "cairn", "toolchain"]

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
    error make { msg: "invalid flake_dir" }
  }
  if ($raw | str starts-with "/") {
    error make { msg: "unsafe relative flake_dir" }
  }
  if $raw == "." {
    return "."
  }
  let parts = ($raw | split row "/")
  if ($parts | any { |p| ($p == "") or ($p == "..") or ($p | str starts-with "-") }) {
    error make { msg: "unsafe relative flake_dir" }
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

def run_step_cmd [argv: list<string>, cwd: string] {
  let bin = ($argv | get 0)
  let args = ($argv | skip 1)
  let res = (try {
    cd $cwd
    ^$bin ...$args | complete
  } catch { |err|
    return {
      command: $argv,
      exit_code: null,
      status: "unavailable",
      stderr_tail: $"($bin) not found in PATH",
      stdout_tail: "",
    }
  })
  {
    command: $argv,
    exit_code: $res.exit_code,
    status: (if $res.exit_code == 0 { "pass" } else { "fail" }),
    stderr_tail: (tail_str $res.stderr 2048),
    stdout_tail: (tail_str $res.stdout 2048),
  }
}

def main [
  flake_dir_arg?: string
  scope_arg?: string
  run_check_arg?: any
] {
  let flake_dir_raw = ($flake_dir_arg | default ($env.LATTICE_PARAM_FLAKE_DIR? | default "."))
  let scope = ($scope_arg | default ($env.LATTICE_PARAM_UPDATE_SCOPE? | default "all"))
  let run_check_raw = ($run_check_arg | default ($env.LATTICE_PARAM_RUN_CHECK? | default "true"))

  if not ($scope in $VALID_SCOPES) {
    print -e $"invalid update_scope: ($scope)"
    exit 2
  }

  let cfg = (try {
    let rel_dir = (safe_relative_path $flake_dir_raw)
    let run_check = (parse_bool_param $run_check_raw)
    let work_dir_raw = ($env.KILN_WORK_DIR? | default ".")
    if (ptype $work_dir_raw) != "dir" {
      error make { msg: "work root missing" }
    }
    let work_root = ($work_dir_raw | path expand)
    let receipt_path = (resolve_receipt_path $work_root "flake-update-receipt.json")
    { rel_dir: $rel_dir, run_check: $run_check, work_root: $work_root, receipt_path: $receipt_path }
  } catch { |err|
    print -e $"unsafe flake-update configuration: ($err.msg)"
    exit 2
  })

  let target_dir = (($cfg.work_root | path join $cfg.rel_dir) | path expand)
  if not (is_within_root $cfg.work_root $target_dir) {
    print -e "flake_dir escapes work root"
    exit 2
  }

  let flake_nix = ($target_dir | path join "flake.nix")
  if (ptype $flake_nix) != "file" {
    print -e $"flake.nix missing at ($target_dir)"
    exit 1
  }

  let nix_bin = (find_exe "nix")
  mut steps = []
  if $nix_bin == null {
    $steps = ($steps | append {
      command: ["nix", "flake", "update"],
      exit_code: null,
      status: "unavailable",
      stderr_tail: "nix executable unavailable",
      stdout_tail: "",
    })
  } else {
    let update_argv = if $scope != "all" {
      [$nix_bin, "flake", "update", "--option", "builders", "", $scope]
    } else {
      [$nix_bin, "flake", "update", "--option", "builders", ""]
    }
    let update_res = (run_step_cmd $update_argv $target_dir)
    $steps = ($steps | append $update_res)
    if ($update_res.status == "pass") and $cfg.run_check {
      let check_res = (run_step_cmd [$nix_bin, "flake", "check", "--no-build", "--option", "builders", ""] $target_dir)
      $steps = ($steps | append $check_res)
    }
  }

  let has_fail = ($steps | any { |s| $s.status == "fail" })
  let has_unavailable = ($steps | any { |s| $s.status == "unavailable" })
  let has_pass = ($steps | any { |s| $s.status == "pass" })
  let overall_status = if $has_fail {
    "fail"
  } else if $has_unavailable or (not $has_pass) {
    "incomplete"
  } else {
    "pass"
  }

  let receipt = {
    approval_gate: "kiln_publication",
    flake_dir: $cfg.rel_dir,
    grants_authority: false,
    mode: "mutating",
    non_claims: [
      "Worker execution prepares candidate updates only and holds no push or PR credentials.",
      "Publication requires explicit operator approval and Kiln's separately credentialed publisher.",
    ],
    overall_status: $overall_status,
    run_check: $cfg.run_check,
    runbook_id: "flake-update",
    schema: "kiln.runbook.flake-update-receipt.v1",
    source_repository: ($env.LATTICE_SOURCE_REPOSITORY? | default ""),
    source_revision: ($env.LATTICE_SOURCE_REVISION? | default ""),
    steps: $steps,
    update_scope: $scope,
  }

  try {
    write_text_nofollow $cfg.receipt_path $"($receipt | to json --indent 2)\n"
  } catch { |err|
    print -e $"failed writing receipt safely: ($err.msg)"
    exit 2
  }
  print ($receipt | to json -r)
  if $overall_status == "pass" {
    exit 0
  }
  exit 1
}
