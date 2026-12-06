#!/usr/bin/env nu
# Import only the reviewed v0.2.0 source archive. The local source checkout is
# an import input, never a durable Cargo or Nix dependency.

const SOURCE_COMMIT = "a87ca01412fb62e69171925d79d2d6b0a23a7e72"
const ARCHIVE_BLAKE3 = "7c2902aee85ebcc923b1e7f9004d6235b550ddf18053194dd6c9286ef05859e6"

def main [source_root: string] {
  const script_dir = (path self | path dirname)
  let repo_root = ($script_dir | path join ".." | path expand)
  let destination = ($repo_root | path join "vendor" "radicle-cob-git-store")
  let source_record_path = ($repo_root | path join "vendor" "radicle-cob-git-store.source.json")
  let record = (open --raw $source_record_path | from json)
  if ($record.source_commit != $SOURCE_COMMIT) or ($record.archive_blake3 != $ARCHIVE_BLAKE3) {
    error make { msg: "shared COB source record disagrees with importer pin" }
  }
  let temporary = (mktemp -d)
  try {
    ^git -C $source_root cat-file -e $"($SOURCE_COMMIT)^{commit}"
    let tar_path = ($temporary | path join "source.tar")
    ^git -C $source_root archive --format=tar --output $tar_path $SOURCE_COMMIT
    let observed = (^b3sum --no-names $tar_path | str trim)
    if $observed != $ARCHIVE_BLAKE3 {
      error make { msg: $"shared COB source archive digest mismatch: ($observed)" }
    }
    let src_dir = ($temporary | path join "source")
    mkdir $src_dir
    ^tar -xf $tar_path -C $src_dir
    if ($destination | path exists) {
      ^git diff --no-index --exit-code -- $src_dir $destination
      rm -rf $temporary
      print $"verified existing vendored COB source: ($SOURCE_COMMIT)"
      return
    }
    mkdir ($destination | path dirname)
    mv $src_dir $destination
    rm -rf $temporary
    print $"imported vendored COB source: ($SOURCE_COMMIT)"
  } catch {|err|
    rm -rf $temporary
    error make { msg: $err.msg }
  }
}
