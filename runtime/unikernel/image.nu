#!/usr/bin/env nu
# Canonical native newc image builder; shares the hosted runner's byte contract.

def sort-keys [] {
  let val = $in
  let ty = ($val | describe -d | get type)
  if $ty == "record" {
    $val | columns | sort | reduce -f {} {|k, acc| $acc | insert $k ($val | get $k | sort-keys) }
  } else if $ty == "list" or $ty == "table" {
    $val | each {|item| $item | sort-keys }
  } else {
    $val
  }
}

export def digest [path: string] {
  ^b3sum --no-names $path | str trim
}

def read-regular [path: string] {
  if not ($path | path exists) or (($path | path type) != "file") {
    error make { msg: $"not a regular file: ($path)" }
  }
  open --raw $path | into binary
}

def u16-le [data: binary, off: int] {
  $data | bytes at $off..<($off + 2) | into int --endian little
}

def u32-le [data: binary, off: int] {
  $data | bytes at $off..<($off + 4) | into int --endian little
}

def u64-le [data: binary, off: int] {
  $data | bytes at $off..<($off + 8) | into int --endian little
}

def i64-le [data: binary, off: int] {
  $data | bytes at $off..<($off + 8) | into int --endian little --signed
}

def check-static-pie [data: binary] {
  let len = ($data | bytes length)
  if ($len < 64) or (($data | bytes at 0..<7) != 0x[7f 45 4c 46 02 01 01]) {
    error make { msg: "expected little-endian ELF64" }
  }
  let e_type = (u16-le $data 16)
  let e_machine = (u16-le $data 18)
  if ($e_type != 3) or ($e_machine != 62) {
    error make { msg: "expected x86_64 ET_DYN static PIE" }
  }
  let offset = (u64-le $data 32)
  let phentsize = (u16-le $data 54)
  let phnum = (u16-le $data 56)
  if ($phentsize != 56) or ($phnum == 0) or (($offset + ($phentsize * $phnum)) > $len) {
    error make { msg: "invalid program header table" }
  }
  for idx in 0..<$phnum {
    let hdr = ($offset + ($idx * $phentsize))
    let kind = (u32-le $data $hdr)
    if $kind == 3 {
      error make { msg: "PT_INTERP is forbidden" }
    }
    if $kind == 2 {
      let start = (u64-le $data ($hdr + 8))
      let seg_len = (u64-le $data ($hdr + 32))
      if (($start + $seg_len) > $len) or (($seg_len mod 16) != 0) {
        error make { msg: "invalid dynamic segment" }
      }
      let steps = ($seg_len // 16)
      for s in 0..<$steps {
        let cursor = ($start + ($s * 16))
        let tag = (i64-le $data $cursor)
        if $tag == 0 {
          break
        }
        if $tag == 1 {
          error make { msg: "DT_NEEDED is forbidden" }
        }
      }
    }
  }
}

def hex8 [n: int] {
  $n | format number | get lowerhex | str substring 2.. | fill -a r -c "0" -w 8
}

def pad4 [len: int] {
  let rem = ((4 - ($len mod 4)) mod 4)
  match $rem {
    1 => 0x[00]
    2 => 0x[00 00]
    3 => 0x[00 00 00]
    _ => 0x[]
  }
}

def newc-entry [name: string, data: binary, inode: int, mode: int] {
  let name_bytes = (bytes build ($name | encode utf-8) 0x[00])
  let data_len = ($data | bytes length)
  let name_len = ($name_bytes | bytes length)
  let fields = [$inode $mode 0 0 1 0 $data_len 0 0 0 0 $name_len 0]
  if ($fields | any {|v| $v > 0xFFFFFFFF }) {
    error make { msg: "newc field overflow" }
  }
  let field_hex = ($fields | each {|v| hex8 $v } | str join "")
  let header_prefix = ($"070701($field_hex)" | encode utf-8)
  let header = (bytes build $header_prefix $name_bytes)
  let hpad = (pad4 ($header | bytes length))
  let dpad = (pad4 $data_len)
  bytes build $header $hpad $data $dpad
}

export def build-image-bytes [binary: string, fixtures: list<record>] {
  let executable = (read-regular $binary)
  check-static-pie $executable
  mut entries = {
    ".": { data: 0x[], mode: 0o40755 }
    "test": { data: $executable, mode: 0o100755 }
  }
  for fixture in $fixtures {
    let name = $fixture.path
    let parts = ($name | split row "/")
    if ($name | is-empty) or ($name | str starts-with "/") or ($name | str contains (char nul)) or ($parts | any {|p| $p in ["" "." ".."] }) {
      error make { msg: $"invalid fixture path: ($name)" }
    }
    if (($parts | get 0) == "TRAILER!!!") or ($name in ($entries | columns)) {
      error make { msg: $"duplicate or reserved fixture path: ($name)" }
    }
    let data = (read-regular $fixture.source)
    $entries = ($entries | upsert $name { data: $data, mode: 0o100444 })
    let depth_limit = (($parts | length) - 1)
    for d in 1..<$depth_limit {
      let parent = ($parts | slice 0..<$d | str join "/")
      if ($parent in ($entries | columns)) and (($entries | get $parent | get mode) != 0o40755) {
        error make { msg: $"fixture collides with file: ($parent)" }
      }
      $entries = ($entries | upsert $parent { data: 0x[], mode: 0o40755 })
    }
    if $depth_limit > 0 {
      let parent = ($parts | slice 0..<$depth_limit | str join "/")
      if ($parent in ($entries | columns)) and (($entries | get $parent | get mode) != 0o40755) {
        error make { msg: $"fixture collides with file: ($parent)" }
      }
      $entries = ($entries | upsert $parent { data: 0x[], mode: 0o40755 })
    }
  }
  let sorted_names = ($entries | columns | sort)
  mut chunks = []
  mut inode = 0
  for name in $sorted_names {
    $inode = $inode + 1
    let item = ($entries | get $name)
    $chunks = ($chunks | append (newc-entry $name $item.data $inode $item.mode))
  }
  $chunks = ($chunks | append (newc-entry "TRAILER!!!" 0x[] ($inode + 1) 0))
  $chunks | bytes collect
}

def main [
  --binary: string
  --fixtures: string
  --guest: string = ""
  --out: string = ""
  --initrd-only: string = ""
] {
  let fixture_list = (open --raw $fixtures | from json)
  let cpio_bytes = (build-image-bytes $binary $fixture_list)

  if ($initrd_only | is-not-empty) {
    $cpio_bytes | save -f $initrd_only
    return
  }

  if ($guest | is-empty) or ($out | is-empty) {
    error make { msg: "missing required arguments (--guest and --out, or --initrd-only)" }
  }

  mkdir $out
  let initrd = ($out | path join "initrd.cpio")
  $cpio_bytes | save -f $initrd

  let kernel_path = ($guest | path join "kernel")
  let guest_sources = (open --raw ($guest | path join "sources.json") | from json)
  let guest_firecracker = (open --raw ($guest | path join "manifest.json") | from json | get firecracker)
  let fixture_records = (
    $fixture_list
    | sort-by path
    | each {|f| { path: $f.path, blake3: (digest $f.source) } }
  )

  let manifest = {
    schema: "kiln.unikernel.image.v1"
    guest_kind: "unikernel"
    project: "unikraft"
    version: "a4c494e80141bd402961c7d96150dd218c79db37"
    kernel: { path: $kernel_path, blake3: (digest $kernel_path) }
    sources: $guest_sources
    firecracker: $guest_firecracker
    binary: { path: $binary, blake3: (digest $binary) }
    fixtures: $fixture_records
    image: { path: $initrd, blake3: (digest $initrd) }
    hostile_isolation_claim: false
  }

  $"($manifest | sort-keys | to json -r)\n" | save -f ($out | path join "manifest.json")
}
