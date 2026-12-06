#!/usr/bin/env nu
# Import the published Git object, never mutable checkout bytes.

const SOURCE_COMMIT = "69a131d71a509f9c57646b71113f75f39ab637b1"
const SOURCE_PATH = "fixtures/kiln-wasm-discovery/flake.nix"
const SOURCE_BLAKE3 = "dbb21080c65c18ce318cf95106f8b112edb1c29219700f846d0721c77d5abbfb"

def main [source_checkout: string] {
  const script_dir = (path self | path dirname)
  let repo_root = ($script_dir | path join ".." | path expand)
  let destination = ($repo_root | path join "runtime" "onix-eval-cohort" "jobset" "flake.nix")
  let receipt = ($repo_root | path join "runtime" "onix-eval-cohort" "jobset.source.json")
  let temporary = (mktemp -d)
  try {
    let tmp_flake = ($temporary | path join "flake.nix")
    ^git -C $source_checkout show $"($SOURCE_COMMIT):($SOURCE_PATH)" | save -f $tmp_flake
    let observed = (^b3sum --no-names $tmp_flake | str trim)
    if $observed != $SOURCE_BLAKE3 {
      error make { msg: $"Onix discovery fixture digest mismatch: ($observed)" }
    }
    let receipt_text = ([
      "{"
      '  "source_repository": "ssh://git@github.com/onixcomputer/onix-modules.git",'
      $'  "source_commit": "($SOURCE_COMMIT)",'
      $'  "source_path": "($SOURCE_PATH)",'
      $'  "source_blake3": "($SOURCE_BLAKE3)",'
      '  "source_license": "AGPL-3.0-or-later",'
      '  "importer": "scripts/import-onix-discovery-fixture.nu",'
      '  "scope": "One unmodified, commit-bound discovery-only flake; no sibling checkout is required to build Kiln.",'
      '  "nonclaims": "Import identity is not source trust, remote publication, build success, deployment safety, or release eligibility."'
      "}"
      ""
    ] | str join "\n")
    let tmp_receipt = ($temporary | path join "jobset.source.json")
    $receipt_text | save -f $tmp_receipt

    if ($receipt | path exists) {
      if (open --raw $tmp_receipt) != (open --raw $receipt) {
        error make { msg: $"Onix fixture receipt disagrees with existing ($receipt)" }
      }
    }
    if ($destination | path exists) {
      if (open --raw $tmp_flake) != (open --raw $destination) {
        error make { msg: $"Onix fixture bytes disagree with existing ($destination)" }
      }
    } else {
      mkdir ($destination | path dirname)
      mv $tmp_flake $destination
    }
    if not ($receipt | path exists) {
      mv $tmp_receipt $receipt
    }
    rm -rf $temporary
    print $"verified immutable Onix discovery fixture: ($SOURCE_COMMIT)"
  } catch {|err|
    rm -rf $temporary
    error make { msg: $err.msg }
  }
}
