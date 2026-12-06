#!/usr/bin/env nu
# Reviewed seed runbook script: release-cut.
#
# Prepares a release candidate summary (reads Cargo.toml version, computes
# candidate version/tag, verifies git cleanliness unless allow_dirty=true,
# runs cargo test when Cargo.toml is present), writes a release receipt JSON,
# and halts at the mandatory approval gate before any tag/push/release.

const VALID_CHANNELS = ["alpha", "beta", "rc", "stable"]
const VALID_BUMPS = ["patch", "minor", "major"]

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

def safe_relative_path [raw: string] {
  if ($raw | is-empty) or (($raw | str length) > 128) or ($raw | str contains "\u{0}") {
    error make { msg: "invalid crate_manifest" }
  }
  if ($raw | str starts-with "/") {
    error make { msg: "unsafe relative crate_manifest" }
  }
  if $raw == "." {
    return "."
  }
  let parts = ($raw | split row "/")
  if ($parts | any { |p| ($p == "") or ($p == "..") or ($p | str starts-with "-") }) {
    error make { msg: "unsafe relative crate_manifest" }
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

def bump_version [maj: int, min: int, pat: int, bump: string, channel: string] {
  let next = match $bump {
    "major" => { maj: ($maj + 1), min: 0, pat: 0 }
    "minor" => { maj: $maj, min: ($min + 1), pat: 0 }
    _ => { maj: $maj, min: $min, pat: ($pat + 1) }
  }
  let base = $"($next.maj).($next.min).($next.pat)"
  if $channel == "stable" { $base } else { $"($base)-($channel).1" }
}

def main [
  manifest_arg?: string
  channel_arg?: string
  bump_arg?: string
  allow_dirty_arg?: any
] {
  let manifest_raw = ($manifest_arg | default ($env.LATTICE_PARAM_CRATE_MANIFEST? | default "Cargo.toml"))
  let channel = ($channel_arg | default ($env.LATTICE_PARAM_RELEASE_CHANNEL? | default "rc"))
  let bump = ($bump_arg | default ($env.LATTICE_PARAM_BUMP_LEVEL? | default "patch"))
  let allow_dirty_raw = ($allow_dirty_arg | default ($env.LATTICE_PARAM_ALLOW_DIRTY? | default "false"))

  if not ($channel in $VALID_CHANNELS) {
    print -e $"invalid release_channel: ($channel)"
    exit 2
  }
  if not ($bump in $VALID_BUMPS) {
    print -e $"invalid bump_level: ($bump)"
    exit 2
  }

  let cfg = (try {
    let rel_manifest = (safe_relative_path $manifest_raw)
    let allow_dirty = (parse_bool_param $allow_dirty_raw)
    let work_dir_raw = ($env.KILN_WORK_DIR? | default ".")
    if (ptype $work_dir_raw) != "dir" {
      error make { msg: "work root missing" }
    }
    let work_root = ($work_dir_raw | path expand)
    let receipt_path = (resolve_receipt_path $work_root "release-cut-receipt.json")
    { rel_manifest: $rel_manifest, allow_dirty: $allow_dirty, work_root: $work_root, receipt_path: $receipt_path }
  } catch { |err|
    print -e $"unsafe release-cut configuration: ($err.msg)"
    exit 2
  })

  let manifest_path = (($cfg.work_root | path join $cfg.rel_manifest) | path expand)
  if not (is_within_root $cfg.work_root $manifest_path) {
    print -e "crate_manifest escapes work root"
    exit 2
  }
  if (ptype $manifest_path) != "file" {
    print -e $"crate manifest missing: ($manifest_path)"
    exit 1
  }

  let text = (open --raw $manifest_path)
  let matches = ($text | parse --regex '(?m)^version\s*=\s*"(?P<full>(?P<maj>\d+)\.(?P<min>\d+)\.(?P<pat>\d+)(?:-[^"]+)?)"')
  if ($matches | is-empty) {
    print -e "could not locate semver version in crate manifest"
    exit 1
  }
  let m = ($matches | get 0)
  let current_version = $m.full
  let candidate_version = (bump_version ($m.maj | into int) ($m.min | into int) ($m.pat | into int) $bump $channel)

  mut checks = []
  let git_bin = (find_exe "git")
  mut dirty: any = false
  mut git_available_and_ok = true
  if (($cfg.work_root | path join ".git") | path exists) {
    if $git_bin == null {
      $dirty = null
      $git_available_and_ok = false
      $checks = ($checks | append {
        check: "git status --porcelain",
        exit_code: null,
        status: "unavailable",
        summary: "git executable not found on PATH",
      })
    } else {
      let res = (try {
        cd $cfg.work_root
        ^$git_bin status --porcelain | complete
      } catch {
        null
      })
      if $res == null {
        $dirty = null
        $git_available_and_ok = false
        $checks = ($checks | append {
          check: "git status --porcelain",
          exit_code: null,
          status: "unavailable",
          summary: "git executable not found on PATH",
        })
      } else if $res.exit_code != 0 {
        $dirty = null
        $git_available_and_ok = false
        $checks = ($checks | append {
          check: "git status --porcelain",
          exit_code: $res.exit_code,
          status: "fail",
        })
      } else {
        $dirty = (not (($res.stdout | str trim) | is-empty))
        $checks = ($checks | append {
          check: "git status --porcelain",
          exit_code: $res.exit_code,
          status: (if (not $dirty) or $cfg.allow_dirty { "pass" } else { "fail" }),
        })
      }
    }
  }

  let clean_ok = ($git_available_and_ok and (($dirty == false) or $cfg.allow_dirty))
  let cargo_bin = (find_exe "cargo")
  if $clean_ok {
    if $cargo_bin == null {
      $checks = ($checks | append {
        check: "cargo test --locked",
        exit_code: null,
        status: "unavailable",
        summary: "cargo executable not found on PATH",
      })
    } else {
      let res = (try {
        cd $cfg.work_root
        ^$cargo_bin test --locked --manifest-path $manifest_path | complete
      } catch {
        null
      })
      if $res == null {
        $checks = ($checks | append {
          check: "cargo test --locked",
          exit_code: null,
          status: "unavailable",
          summary: "cargo executable not found on PATH",
        })
      } else {
        $checks = ($checks | append {
          check: "cargo test --locked",
          exit_code: $res.exit_code,
          status: (if $res.exit_code == 0 { "pass" } else { "fail" }),
        })
      }
    }
  }

  let has_unavailable = ($checks | any { |c| $c.status == "unavailable" })
  let has_fail = (($checks | any { |c| $c.status == "fail" }) or ((not $clean_ok) and (not $has_unavailable)))
  let has_pass = ($checks | any { |c| $c.status == "pass" })
  let overall_status = if $has_fail {
    "fail"
  } else if $has_unavailable or (not $has_pass) {
    "incomplete"
  } else {
    "pass"
  }

  let receipt = {
    allow_dirty: $cfg.allow_dirty,
    approval_gate: "kiln_publication",
    bump_level: $bump,
    candidate_tag: $"v($candidate_version)",
    candidate_version: $candidate_version,
    checks: $checks,
    crate_manifest: $cfg.rel_manifest,
    current_version: $current_version,
    grants_authority: false,
    mode: "mutating",
    non_claims: [
      "Worker step prepares a release candidate receipt only and creates no Git tag, push, or GitHub release.",
      "Tag creation and publication require explicit approval and Kiln's separately credentialed publisher.",
    ],
    overall_status: $overall_status,
    release_channel: $channel,
    runbook_id: "release-cut",
    schema: "kiln.runbook.release-cut-receipt.v1",
    source_repository: ($env.LATTICE_SOURCE_REPOSITORY? | default ""),
    source_revision: ($env.LATTICE_SOURCE_REVISION? | default ""),
    working_tree_dirty: $dirty,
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
