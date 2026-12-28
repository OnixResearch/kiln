#!/usr/bin/env nu
# A checkout is only an import input. Read the pinned Git object, never its
# mutable working tree. Runtime Cargo/Nix acquisition uses the committed bytes.

const PINS = {
  "lattice": {
    source_commit: "70496e67c7fd4a8b05914161a8e09de2759bebc8"
    archive_blake3: "65c2190700bf8a5e6760116267935b151082be97ed2b0a2b62036e4917c0392d"
  }
  "cairn": {
    source_commit: "ea31209158db4774216f438bc876a8aeefb26009"
    archive_blake3: "5845b6a96616933b20babae48184da47dbfc24c360d829eedc9045e516cc4b8c"
  }
  "valence": {
    source_commit: "220307a371e7bc4e3309447b09447d0fe6c4db5f"
    archive_blake3: "219c641cbdc074054809bbc906b9cfce853c0691ea8b4119ca654f1a0c520572"
  }
  "artifact": {
    source_commit: "e41340bec587b6d049b5cc518ec7db925dde84be"
    archive_blake3: "737362f0b98f8aa4fef2aa5727b2e747136648d24ccbe4f3f903e7679d50a77d"
  }
  "bounded-exec": {
    source_commit: "29dac88ecded94457572db3fdfaaaab95fa91525"
    archive_blake3: "d75d4f6f0df36c6b70080a37c0a88d5319035097aa4aecd0fab7cd25e571c33d"
  }
  "mantle": {
    source_commit: "d75158b00b080535f2ffea12430665ca3d57ea82"
    archive_blake3: "56120c08a7d04520b2af8926bec445bc23e69d69ac5e4a53131777d8d72e5083"
  }
  "ucan": {
    source_commit: "fca62a6ed6895689ff18112b497bc7a986516c20"
    archive_blake3: "55c68cddbaa7dc62bbb9c65ba254917911bda54ce82436534423d1a9f85b6722"
  }
  "basalt": {
    source_commit: "fac0d7f1fd7ac936ca4d3f251f3287666e93d4bb"
    archive_blake3: "8f5d3c4b89d7309c74c49707669e3ad163c0bce606b919df1eaf733e8bd47ecb"
  }
  "subwayrat": {
    source_commit: "2e52b3150819a2365aaefd3dcf8bbd2a2fa2e901"
    archive_blake3: "2e6588dd7b182c5a689c5e7be42f67fb09a5aa806449709f05066f6004e5f8d7"
  }
  "rio": {
    source_commit: "b13db0193c61c105b86e12b4ac6c6fc255cf0a36"
    archive_blake3: "59422cc7102df4ae873881daf8a7dff595a17e952d49fcd2e337bf2ffd881f32"
  }
  "cap-root": {
    source_commit: "b1911e42295887c399e17cad29ce298c2847f59d"
    archive_blake3: "681fbea08aec8deafaa3cf5bd7cc972cb0c42085592a32074fdbfc9d66c51238"
  }
  "durable-file-publication": {
    source_commit: "527c7828fa10970d42064460cd7cd15c1c5a6cca"
    archive_blake3: "2d972fc95190632fec3b9b9aec98b63dc25576b3d90daaa24d3a74a85663e180"
  }
  "bounded-cache": {
    source_commit: "e06b8065da8d180b8d7ade298471518641d68594"
    archive_blake3: "ca9c551da7b5110e094abdaa2f0ca5f4603cb984619a62a4add96ee29f280a7f"
  }
  "bounded-observability": {
    source_commit: "0461bf95a1ce14d829582d9edbc8bec98dac1e68"
    archive_blake3: "a1c1655e861436c31eb965840f1a62b1e87e1041659af4c5246b87d40f9818d5"
  }
  "transactional-reconciliation-core": {
    source_commit: "0b6e60c027a4f2eff1a5f92d98adbf4e1a0f38c8"
    archive_blake3: "1a731f703762e50c2d90f68b444eb473503a66d64c94bceffec1d00dca1b7971"
  }
  "durable-authority-state": {
    source_commit: "5ffb6a7db4525ae3c7ce2e82ce5617c95473a9cd"
    archive_blake3: "f6c6fddb3ea645ff76feba7fde678310097c5f6f269a70a1c67183a7e8a19c34"
  }
  "differential-execution-harness": {
    source_commit: "72f710f9267273aea423657582a239a9bd5b5a6e"
    archive_blake3: "0bd42ffb940bfd91208c6d1292741b9375174c3e6e3df08e4171a65405af1767"
  }
  "host-control": {
    source_commit: "8f3cccc6f146b23717422436243164e634dca5f9"
    archive_blake3: "7bf822adc76d1c4f2107a4854220e2c720fcee2f1f07aa32efd6453ff8cb9038"
  }
  "quantity-contracts": {
    source_commit: "8ef7a3bad91db4d735a021f91319f5fb89219315"
    archive_blake3: "0181d0fff30a729019edd27059ede491b9a2ba67041b6c14667ca6ad07b0f613"
  }
  "bounded-http": {
    source_commit: "bc4fe8d81f3defc178ed702096452f73d9675c76"
    archive_blake3: "8d054554685b4b74ef59aea82891ff9410ddd31f347f16e7a9e8ee815cc94018"
  }
  "bounded-tree": {
    source_commit: "ec305bf2ada5c5ac63e055c874cae420ed502566"
    archive_blake3: "a0314dddb6a1e44f6f0b0644ca532610d69fc3dcd36b1b5189584ee4c2387163"
  }
  "campaign": {
    source_commit: "5c40d92cefe386f7ebb47384d1201e9e2942e940"
    archive_blake3: "67a9093eecf5ba50b30a8d11a17a04078d737a16d6ab30033bb356f7f9b412c9"
  }
  "schema-identity-core": {
    source_commit: "dace0c70eef55baaaa1af2c9162a7f64d629299a"
    archive_blake3: "d6ae8651c8e6bc0582997e7d2de3220735f0894ffa7dbec838a4d25944a57222"
  }
  "schema-migration-core": {
    source_commit: "1e70648bcb06f3194eaf4eb5e7c30b130700a1c0"
    archive_blake3: "f4889843d497d52cd887ea02f08ca1befd310134fb04b25fcf5fd222d488519d"
  }
  "choregraph": {
    source_commit: "bec559fadaffd29a7f4d67d54e300d305d883e22"
    archive_blake3: "daa38a6e2996cdddf32f25d736909aee5402373662678b162708205964c885b3"
  }
  "component-lifecycle": {
    source_commit: "bffb07368293852ea49513d7650afbede6a0b59c"
    archive_blake3: "f326955ddc6cc3a9785750ed17d84b5116ba7a58c8d0c8ecadf709623cfe4adc"
  }
  "nickel-export": {
    source_commit: "07ea21c0666f72994d69849cf22e0cfec3132cc5"
    archive_blake3: "c79dcbc536a7bef5f1420606844ea8d9a2feaf374a414eb78ddb19c15231b4be"
  }
}

def check-pins [repo_root: string] {
  let entries = ($PINS | transpose name pin)
  if ($entries | is-empty) {
    error make { msg: "no pins found in importer script" }
  }
  mut seen = {}
  for entry in $entries {
    let name = $entry.name
    let pin = $entry.pin
    let record_path = ($repo_root | path join "vendor" $"($name).source.json")
    if not (($record_path | path exists) and (($record_path | path type) == "file")) {
      error make { msg: $"($name): missing source record ($record_path)" }
    }
    let record = (open --raw $record_path | from json)
    if (($record | get -o source_commit) != $pin.source_commit) or (($record | get -o archive_blake3) != $pin.archive_blake3) {
      error make { msg: $"($name): source record disagrees with importer pin" }
    }
    let identity = ([
      ($record | get -o source_repository)
      ($record | get -o source_commit)
      ($record | get -o archive_paths | default [])
    ] | to json -r)
    let digest = $pin.archive_blake3
    if ($digest in ($seen | columns)) {
      let prev = ($seen | get $digest)
      if $prev.identity != $identity {
        error make { msg: $"duplicate archive_blake3 ($digest) shared by ($prev.name) and ($name) with distinct sources" }
      }
    }
    $seen = ($seen | upsert $digest { name: $name, identity: $identity })
  }
}

def filter-cargo-members [root: string] {
  let manifest = ($root | path join "Cargo.toml")
  if not (($manifest | path exists) and (($manifest | path type) == "file")) {
    return
  }
  let text = (open --raw $manifest)
  let parsed = ($text | parse --regex '(?ms)(?P<before>.*?)(?P<block>^members\s*=\s*\[(?P<body>.*?)\])(?P<after>.*)')
  if ($parsed | is-empty) {
    return
  }
  let row = ($parsed | get 0)
  let entries = ($row.body | parse --regex '"(?P<entry>[^"]+)"' | get entry)
  let keep = ($entries | where {|e| let d = ($root | path join $e); ($d | path exists) and (($d | path type) == "dir") })
  if ($keep | length) != ($entries | length) {
    let indent_match = ($row.body | parse --regex '(?m)^(?P<ind>[ \t]*)"')
    let indent = if ($indent_match | is-empty) { "  " } else { $indent_match | get 0 | get ind }
    let inner = ($keep | each {|e| $'($indent)"($e)",' } | str join "\n")
    let replacement = $"members = [\n($inner)\n]"
    $"($row.before)($replacement)($row.after)" | save -f $manifest
  }
}

def disable-rustfmt [root: string] {
  let policy = "disable_all_formatting = true\n"
  mut configs = (glob ($root | path join "**" "rustfmt.toml"))
  let root_cfg = ($root | path join "rustfmt.toml")
  if not ($root_cfg in $configs) {
    $configs = ($configs | append $root_cfg)
  }
  for cfg in $configs {
    $policy | save -f $cfg
  }
}

def apply-manifest-rewrites [root: string, record: record] {
  for rewrite in ($record | get -o manifest_rewrites | default []) {
    let target = ($root | path join $rewrite.path)
    let text = (open --raw $target)
    let parts = ($text | split row $rewrite.from)
    let observed = (($parts | length) - 1)
    let expected = $rewrite.occurrences
    if $observed != $expected {
      error make { msg: $"($rewrite.path): expected ($expected) occurrence\(s\) of '($rewrite.from)', found ($observed)" }
    }
    ($parts | str join $rewrite.to) | save -f $target
  }
}

def main [
  --check-pins
  name?: string
  source_root?: string
] {
  const script_dir = (path self | path dirname)
  let repo_root = ($script_dir | path join ".." | path expand)

  if $check_pins {
    check-pins $repo_root
    print "verified importer pins match vendor source records with unique archive digests"
    return
  }

  if ($name == null) or ($source_root == null) {
    print -e $"usage: import-pinned-source.nu <($PINS | columns | str join '|')> <source-checkout>"
    print -e "   or: import-pinned-source.nu --check-pins"
    exit 2
  }

  if not ($name in ($PINS | columns)) {
    print -e $"unknown source import: ($name)"
    exit 2
  }
  let pin = ($PINS | get $name)
  check-pins $repo_root

  let destination = ($repo_root | path join "vendor" $name)
  let source_record_path = ($repo_root | path join "vendor" $"($name).source.json")
  let record = (open --raw $source_record_path | from json)
  if ($record.source_commit != $pin.source_commit) or ($record.archive_blake3 != $pin.archive_blake3) {
    error make { msg: $"($name) source record disagrees with importer pin" }
  }
  let archive_paths = $record.archive_paths
  let temporary = (mktemp -d)
  try {
    ^git -C $source_root cat-file -e $"($pin.source_commit)^{commit}"
    let tar_path = ($temporary | path join "source.tar")
    ^git -C $source_root archive --format=tar --output $tar_path $pin.source_commit -- ...$archive_paths
    let observed = (^b3sum --no-names $tar_path | str trim)
    if $observed != $pin.archive_blake3 {
      error make { msg: $"($name) source archive digest mismatch: ($observed)" }
    }
    let src_dir = ($temporary | path join "source")
    mkdir $src_dir
    ^tar -xf $tar_path -C $src_dir
    filter-cargo-members $src_dir
    disable-rustfmt $src_dir
    apply-manifest-rewrites $src_dir $record

    if ($destination | path exists) {
      # r[impl kiln.implementation.authority.cohort]
      # The recorded cohort is verified by crates/kiln-adapter-basalt/tests/cohort.rs.
      ^git diff --no-index --exit-code -- $src_dir $destination
      rm -rf $temporary
      print $"verified existing vendored ($name) source: ($pin.source_commit)"
      return
    }
    mkdir ($destination | path dirname)
    mv $src_dir $destination
    rm -rf $temporary
    print $"imported vendored ($name) source: ($pin.source_commit)"
  } catch {|err|
    rm -rf $temporary
    error make { msg: $err.msg }
  }
}
