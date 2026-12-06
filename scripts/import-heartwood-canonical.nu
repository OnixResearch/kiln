#!/usr/bin/env nu
# Refresh the upstream-derived files of the vendored Radicle canonical module.
#
# Reads pinned Git objects from the provided heartwood checkout, strips the two
# fixture-dependent test modules and one test declaration, verifies every
# derived file SHA-256 digest against `vendor/heartwood-canonical.source.json`,
# and refreshes only the upstream-derived files while preserving hand-authored
# shims.

const SOURCE_COMMIT = "71a91042d96bb994c4cd4311d85f5cd1a6311b4e"

def strip-module [text: string, marker: string, label: string] {
  let idx = ($text | str index-of $marker)
  if $idx < 0 {
    error make { msg: $"missing test module marker in ($label)" }
  }
  let rest = ($text | str substring $idx..)
  let rel_brace = ($rest | str index-of "{")
  if $rel_brace < 0 {
    error make { msg: $"missing module brace in ($label)" }
  }
  let body = ($rest | str substring $rel_brace..)
  let chars = ($body | split chars)
  mut depth = 0
  mut end_pos = -1
  for row in ($chars | enumerate) {
    if $row.item == "{" {
      $depth = $depth + 1
    } else if $row.item == "}" {
      $depth = $depth - 1
      if $depth == 0 {
        $end_pos = $row.index + 1
        break
      }
    }
  }
  if $end_pos < 0 {
    error make { msg: $"unterminated test module in ($label)" }
  }
  let tail = ($chars | skip $end_pos | str join "" | str trim)
  if ($tail | is-not-empty) {
    error make { msg: $"unexpected trailing bytes after ($label) test module" }
  }
  let head = ($text | str substring 0..<$idx | str trim -r)
  $"($head)\n"
}

def main [source_root: string] {
  const script_dir = (path self | path dirname)
  let repo_root = ($script_dir | path join ".." | path expand)
  let destination = ($repo_root | path join "vendor" "heartwood-canonical")
  let source_record_path = ($repo_root | path join "vendor" "heartwood-canonical.source.json")
  let record = (open --raw $source_record_path | from json)

  if $record.source_commit != $SOURCE_COMMIT {
    error make { msg: "heartwood canonical source record disagrees with importer pin" }
  }
  for shim in ["src/lib.rs" "src/git.rs" "src/git/raw.rs" "src/identity.rs" "src/identity/doc.rs"] {
    let p = ($destination | path join $shim)
    if not (($p | path exists) and (($p | path type) == "file")) {
      error make { msg: $"missing hand-authored shim ($shim)" }
    }
  }
  ^git -C $source_root cat-file -e $"($SOURCE_COMMIT)^{commit}"

  let temporary = (mktemp -d)
  try {
    mkdir ($temporary | path join "src" "git" "canonical")
    mkdir ($temporary | path join "src" "identity")
    for file in [
      "canonical.rs"
      "canonical/convergence.rs"
      "canonical/effects.rs"
      "canonical/error.rs"
      "canonical/protect.rs"
      "canonical/quorum.rs"
      "canonical/rules.rs"
      "canonical/symbolic.rs"
      "canonical/voting.rs"
    ] {
      ^git -C $source_root show $"($SOURCE_COMMIT):crates/radicle/src/git/($file)"
      | save -f ($temporary | path join "src" "git" $file)
    }
    ^git -C $source_root show $"($SOURCE_COMMIT):crates/radicle/src/identity/did.rs"
    | save -f ($temporary | path join "src" "identity" "did.rs")
    for license in ["LICENSE-MIT" "LICENSE-APACHE"] {
      ^git -C $source_root show $"($SOURCE_COMMIT):($license)"
      | save -f ($temporary | path join $license)
    }

    let canonical_path = ($temporary | path join "src" "git" "canonical.rs")
    strip-module (open --raw $canonical_path) "#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {" "canonical.rs"
    | save -f $canonical_path

    let symbolic_path = ($temporary | path join "src" "git" "canonical" "symbolic.rs")
    strip-module (open --raw $symbolic_path) "#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod test {" "symbolic.rs"
    | save -f $symbolic_path

    let rules_path = ($temporary | path join "src" "git" "canonical" "rules.rs")
    let rules_text = (open --raw $rules_path)
    let decl = "#[cfg(test)]\nmod test;\n\n"
    let parts = ($rules_text | split row $decl)
    if ($parts | length) != 2 {
      error make { msg: "rules.rs test declaration context changed upstream" }
    }
    ($parts | str join "") | save -f $rules_path

    for entry in ($record.derived_files | transpose relative expected) {
      let digest = (open --raw ($temporary | path join $entry.relative) | hash sha256)
      if $digest != $entry.expected {
        error make { msg: $"derived file digest mismatch for ($entry.relative): ($digest)" }
      }
    }
    for entry in ($record.derived_files | transpose relative expected) {
      open --raw ($temporary | path join $entry.relative)
      | save -f ($destination | path join $entry.relative)
    }
    rm -rf $temporary
    print $"refreshed heartwood canonical files at ($SOURCE_COMMIT)"
  } catch {|err|
    rm -rf $temporary
    error make { msg: $err.msg }
  }
}
