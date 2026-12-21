#!/usr/bin/env nu
# Import the pinned upstream Cairn policy files after verifying both local
# snapshot hashes and upstream flake revision / NAR identity.

const REVISION = "ea31209158db4774216f438bc876a8aeefb26009"
const NAR_HASH = "sha256-oblfZaXqwHF/q8+MPZuz4P0i23r8W6VoCzDNvKXm0vE="
const SOURCE_DEFAULT_HASH = "c2e7f55a05c62123435c2e8041f9438cea30dc07807140a2e9736392a91c5617"
const SOURCE_CONTRACTS_HASH = "938a34e05269bac04e7348df919f42ac363a11d3c4e39b44276d6aeb82b793c6"
const PREVIOUS_DEFAULT_HASH = "18d7c4ec3985108cde68fd7022f51dd62b69f8e4d9c98c22c19e397301088fed"
const PREVIOUS_CONTRACTS_HASH = "46ebe026e1b69bb6bee7e24947bd5d18be307e4d977100dd6f8f8fc696d1a15e"

def actual-hash [path: string] {
  ^b3sum --no-names $path | str trim
}

def require-hash [path: string, prev: string, curr: string] {
  let observed = (actual-hash $path)
  if ($observed != $prev) and ($observed != $curr) {
    error make { msg: $"refusing modified Cairn policy snapshot: ($path)" }
  }
}

def main [] {
  const script_dir = (path self | path dirname)
  let root = ($script_dir | path join ".." | path expand)
  require-hash ($root | path join "cairn-policy" "upstream-default.ncl") $PREVIOUS_DEFAULT_HASH $SOURCE_DEFAULT_HASH
  require-hash ($root | path join "cairn-policy" "contracts.ncl") $PREVIOUS_CONTRACTS_HASH $SOURCE_CONTRACTS_HASH

  let meta_raw = (^nix flake metadata --json $"git+ssh://git@github.com/OnixResearch/cairn.git?rev=($REVISION)")
  let metadata = ($meta_raw | from json)
  if (($metadata | get -o locked.rev) != $REVISION) or (($metadata | get -o locked.narHash) != $NAR_HASH) {
    error make { msg: "refusing Cairn source with unexpected revision or NAR identity" }
  }
  let source = $metadata.path
  let src_default = ($source | path join "cairn-policy" "default.ncl")
  let src_contracts = ($source | path join "cairn-policy" "contracts.ncl")
  if ((actual-hash $src_default) != $SOURCE_DEFAULT_HASH) or ((actual-hash $src_contracts) != $SOURCE_CONTRACTS_HASH) {
    error make { msg: "refusing Cairn policy source with unexpected file bytes" }
  }
  open --raw $src_default | save -f ($root | path join "cairn-policy" "upstream-default.ncl")
  open --raw $src_contracts | save -f ($root | path join "cairn-policy" "contracts.ncl")
  print $"imported Cairn policy revision ($REVISION) (($NAR_HASH))"
}
