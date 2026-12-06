#!/usr/bin/env nu
# Reviewed seed runbook script: license-ci-scaffold.
#
# Scaffolds a reviewed LICENSE file and GitHub Actions CI workflow from pinned
# bundle assets, runs local verification when available, writes a provenance
# receipt, and stops before any remote push or PR creation.

const VALID_LICENSES = ["apache-2.0", "mit", "mit-or-apache-2.0"]
const VALID_CI_TEMPLATES = ["rust-cargo", "nix-flake", "rust-and-nix"]

def ptype [p: string] {
  $p | path type | default ""
}

def find_exe [name: string] {
  let found = (which $name | where type == "external")
  if ($found | is-empty) { null } else { $found | get 0.path }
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

def is_strict_child [root: string, target: string] {
  let norm_root = ($root | path expand)
  let norm_target = ($target | path expand)
  $norm_target | str starts-with $"($norm_root)/"
}

def validate_scaffold_targets [work_root: string] {
  let license_dest = ($work_root | path join "LICENSE")
  let lic_t = (ptype $license_dest)
  if ($lic_t == "symlink") or ($lic_t == "dir") {
    error make { msg: $"unsafe LICENSE target: ($license_dest)" }
  }
  if not (is_strict_child $work_root $license_dest) {
    error make { msg: "LICENSE target escapes work root" }
  }

  let dot_github = ($work_root | path join ".github")
  let gh_t = (ptype $dot_github)
  if ($gh_t == "symlink") or (($gh_t != "") and ($gh_t != "dir")) {
    error make { msg: $"unsafe .github directory: ($dot_github)" }
  }
  if not (is_strict_child $work_root $dot_github) {
    error make { msg: ".github directory escapes work root" }
  }

  let workflows_dir = ($dot_github | path join "workflows")
  let wf_t = (ptype $workflows_dir)
  if ($wf_t == "symlink") or (($wf_t != "") and ($wf_t != "dir")) {
    error make { msg: $"unsafe .github/workflows directory: ($workflows_dir)" }
  }
  if not (is_strict_child $work_root $workflows_dir) {
    error make { msg: ".github/workflows directory escapes work root" }
  }

  let ci_dest = ($workflows_dir | path join "ci.yml")
  let ci_t = (ptype $ci_dest)
  if ($ci_t == "symlink") or ($ci_t == "dir") {
    error make { msg: $"unsafe ci.yml target: ($ci_dest)" }
  }
  if not (is_strict_child $work_root $ci_dest) {
    error make { msg: "ci.yml target escapes work root" }
  }
}

def write_scaffold_file [
  work_root: string
  rel_dirs: list<string>
  filename: string
  text: string
  overwrite: bool
] {
  mut cur = $work_root
  for part in $rel_dirs {
    $cur = ($cur | path join $part)
    let t = (ptype $cur)
    if $t == "symlink" {
      error make { msg: $"refusing symlink directory: ($cur)" }
    }
    if $t == "" {
      mkdir $cur
    }
    if (ptype $cur) != "dir" {
      error make { msg: $"refusing non-directory: ($cur)" }
    }
    if not (is_strict_child $work_root $cur) {
      error make { msg: $"scaffold directory escapes work root: ($cur)" }
    }
  }
  let target = ($cur | path join $filename)
  let t = (ptype $target)
  if ($t == "symlink") or ($t == "dir") {
    error make { msg: $"refusing symlink or directory target: ($target)" }
  }
  if not (is_strict_child $work_root $target) {
    error make { msg: $"scaffold target escapes work root: ($target)" }
  }
  if $overwrite {
    $text | save --force $target
    return true
  }
  if $t != "" {
    return false
  }
  try {
    $text | save $target
    true
  } catch {
    if (ptype $target) == "symlink" {
      error make { msg: $"refusing symlink target: ($target)" }
    }
    false
  }
}

def main [
  license_spdx_arg?: string
  ci_template_arg?: string
  overwrite_arg?: any
] {
  let license_spdx = ($license_spdx_arg | default ($env.LATTICE_PARAM_LICENSE_SPDX? | default "mit-or-apache-2.0"))
  let ci_template = ($ci_template_arg | default ($env.LATTICE_PARAM_CI_TEMPLATE? | default "rust-and-nix"))
  let overwrite_raw = ($overwrite_arg | default ($env.LATTICE_PARAM_OVERWRITE_EXISTING? | default "false"))

  if not ($license_spdx in $VALID_LICENSES) {
    print -e $"invalid license_spdx: ($license_spdx)"
    exit 2
  }
  if not ($ci_template in $VALID_CI_TEMPLATES) {
    print -e $"invalid ci_template: ($ci_template)"
    exit 2
  }

  let cfg = (try {
    let overwrite = (parse_bool_param $overwrite_raw)
    let assets_dir = ($env.FILE_PWD | path expand)
    let work_dir_raw = ($env.KILN_WORK_DIR? | default ".")
    if (ptype $work_dir_raw) != "dir" {
      error make { msg: "work root missing" }
    }
    let work_root = ($work_dir_raw | path expand)
    let receipt_path = (resolve_receipt_path $work_root "license-ci-scaffold-receipt.json")
    validate_scaffold_targets $work_root
    { overwrite: $overwrite, assets_dir: $assets_dir, work_root: $work_root, receipt_path: $receipt_path }
  } catch { |err|
    print -e $"unsafe scaffold configuration: ($err.msg)"
    exit 2
  })

  let license_text = match $license_spdx {
    "mit" => (open --raw ($cfg.assets_dir | path join "LICENSE-MIT.txt"))
    "apache-2.0" => (open --raw ($cfg.assets_dir | path join "LICENSE-APACHE-2.0.txt"))
    _ => {
      let apache = (open --raw ($cfg.assets_dir | path join "LICENSE-APACHE-2.0.txt") | str trim --right)
      let mit = (open --raw ($cfg.assets_dir | path join "LICENSE-MIT.txt"))
      $"($apache)\n\n---\n\n($mit)"
    }
  }

  let ci_asset = match $ci_template {
    "rust-cargo" => "ci-rust-cargo.yml"
    "nix-flake" => "ci-nix-flake.yml"
    _ => "ci-rust-and-nix.yml"
  }
  let ci_text = (open --raw ($cfg.assets_dir | path join $ci_asset))

  mut written_files = []
  mut skipped_files = []
  try {
    if (write_scaffold_file $cfg.work_root [] "LICENSE" $license_text $cfg.overwrite) {
      $written_files = ($written_files | append "LICENSE")
    } else {
      $skipped_files = ($skipped_files | append "LICENSE")
    }
    if (write_scaffold_file $cfg.work_root [".github", "workflows"] "ci.yml" $ci_text $cfg.overwrite) {
      $written_files = ($written_files | append ".github/workflows/ci.yml")
    } else {
      $skipped_files = ($skipped_files | append ".github/workflows/ci.yml")
    }
  } catch { |err|
    print -e $"unsafe scaffold target: ($err.msg)"
    exit 2
  }

  mut checks = []
  let cargo_bin = (find_exe "cargo")
  if (ptype ($cfg.work_root | path join "Cargo.toml")) == "file" {
    if $cargo_bin == null {
      $checks = ($checks | append {
        check: "cargo check --locked",
        exit_code: null,
        status: "unavailable",
        summary: "cargo executable not found on PATH",
      })
    } else {
      let res = (try {
        cd $cfg.work_root
        ^$cargo_bin check --locked | complete
      } catch {
        null
      })
      if $res == null {
        $checks = ($checks | append {
          check: "cargo check --locked",
          exit_code: null,
          status: "unavailable",
          summary: "cargo executable not found on PATH",
        })
      } else {
        $checks = ($checks | append {
          check: "cargo check --locked",
          exit_code: $res.exit_code,
          status: (if $res.exit_code == 0 { "pass" } else { "fail" }),
        })
      }
    }
  } else {
    $checks = ($checks | append {
      check: "cargo check --locked",
      exit_code: null,
      status: "skipped",
      summary: "Cargo.toml absent in target directory",
    })
  }

  let has_fail = ($checks | any { |c| $c.status == "fail" })
  let has_unavailable = ($checks | any { |c| $c.status == "unavailable" })
  let has_pass = ($checks | any { |c| $c.status == "pass" })
  let overall_status = if $has_fail {
    "fail"
  } else if $has_unavailable or (not $has_pass) {
    "incomplete"
  } else {
    "pass"
  }

  let receipt = {
    approval_gate: "kiln_publication",
    checks: $checks,
    ci_template: $ci_template,
    grants_authority: false,
    license_spdx: $license_spdx,
    mode: "mutating",
    non_claims: [
      "Worker step writes workspace files only; no branch push or pull request is created without approval and Kiln's publisher.",
    ],
    overall_status: $overall_status,
    overwrite_existing: $cfg.overwrite,
    runbook_id: "license-ci-scaffold",
    schema: "kiln.runbook.license-ci-scaffold-receipt.v1",
    skipped_files: $skipped_files,
    source_repository: ($env.LATTICE_SOURCE_REPOSITORY? | default ""),
    source_revision: ($env.LATTICE_SOURCE_REVISION? | default ""),
    written_files: $written_files,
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
