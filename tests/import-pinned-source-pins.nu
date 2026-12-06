#!/usr/bin/env nu

def main [] {
  const script_dir = (path self | path dirname)
  let root = ($script_dir | path join ".." | path expand)
  cd $root

  # Positive: all pinned digests match their vendor/*.source.json and are unique.
  ^nu scripts/import-pinned-source.nu --check-pins

  # Negative: duplicate archive_blake3 across distinct sources must be refused.
  let tmp = (mktemp -d)
  try {
    mkdir ($tmp | path join "scripts")
    mkdir ($tmp | path join "vendor")
    cp scripts/import-pinned-source.nu ($tmp | path join "scripts" "import-pinned-source.nu")
    for src in (glob "vendor/*.source.json") {
      cp $src ($tmp | path join "vendor" ($src | path basename))
    }

    let mantle_digest = (open --raw ($tmp | path join "vendor" "mantle.source.json") | from json | get archive_blake3)
    let lattice_path = ($tmp | path join "vendor" "lattice.source.json")
    let lattice_old_digest = (open --raw $lattice_path | from json | get archive_blake3)
    open --raw $lattice_path
    | from json
    | upsert archive_blake3 $mantle_digest
    | to json -i 2
    | save -f $lattice_path

    let tmp_importer = ($tmp | path join "scripts" "import-pinned-source.nu")
    open --raw $tmp_importer
    | str replace $lattice_old_digest $mantle_digest
    | save -f $tmp_importer

    let res = (^nu $tmp_importer --check-pins | complete)
    if $res.exit_code == 0 {
      error make { msg: "importer pin check accepted a duplicate digest across distinct sources" }
    }
    if not ($res.stderr | str contains "duplicate archive_blake3") {
      error make { msg: $"unexpected duplicate-digest failure: ($res.stderr)" }
    }
    rm -rf $tmp
    print "importer pin check verified positive pins and refused duplicate digest"
  } catch {|err|
    rm -rf $tmp
    error make { msg: $err.msg }
  }
}
