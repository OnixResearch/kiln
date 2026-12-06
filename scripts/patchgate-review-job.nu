#!/usr/bin/env nu
# Produce one kiln.patchgate.review.v1 receipt for a pending Pijul inbox change.
#
# Runs inside a Kiln job checkout. Reads only the named local repositories, never
# contacts a model unless Patchgate itself decides a change needs one, and invokes
# the adapter once so it publishes the receipt atomically where the worker
# declares it for upload.

const PIN = "97c1216fe13000d9dcbb97f70ddd5423180eea2c"
const MAX_REQUEST_BYTES = 262144
const MAX_REPORT_BYTES = 4194304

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

def blake3-file [path: string] {
  ^b3sum --no-names $path | str trim
}

def blake3-bytes [data: binary] {
  $data | ^b3sum --no-names | str trim
}

def external-id [kind: string, value: string] {
  {
    contract_version: 1
    provider_namespace: "pijul"
    native_kind: $kind
    native_id: $value
  }
}

def mode-to-octal [mode_str: string] {
  # Convert 9-char rwx mode string (from `ls -l`) to regular-file st_mode octal (100xxx).
  let chars = ($mode_str | split chars)
  let rwx = (if ($chars | length) == 10 { $chars | skip 1 } else { $chars })
  let bits = [
    (if ($rwx | get 0) == "r" { 0o400 } else { 0 })
    (if ($rwx | get 1) == "w" { 0o200 } else { 0 })
    (if ($rwx | get 2) in ["x" "s"] { 0o100 } else { 0 })
    (if ($rwx | get 2) in ["s" "S"] { 0o4000 } else { 0 })
    (if ($rwx | get 3) == "r" { 0o040 } else { 0 })
    (if ($rwx | get 4) == "w" { 0o020 } else { 0 })
    (if ($rwx | get 5) in ["x" "s"] { 0o010 } else { 0 })
    (if ($rwx | get 5) in ["s" "S"] { 0o2000 } else { 0 })
    (if ($rwx | get 6) == "r" { 0o004 } else { 0 })
    (if ($rwx | get 7) == "w" { 0o002 } else { 0 })
    (if ($rwx | get 8) in ["x" "t"] { 0o001 } else { 0 })
    (if ($rwx | get 8) in ["t" "T"] { 0o1000 } else { 0 })
  ]
  let total = (0o100000 + ($bits | math sum))
  $total | format number | get octal | str substring 2..
}

def channel-state [pijul: string, repo: string, channel: string, home: string, sub_path: string] {
  let res = (with-env { HOME: $home, PATH: $sub_path } {
    ^$pijul log --channel $channel --state --output-format json --repository $repo | complete
  })
  if $res.exit_code != 0 {
    error make { msg: $"($pijul) failed (($res.exit_code)): ($res.stderr | str substring 0..<2000)" }
  }
  let entries = if ($res.stdout | str trim | is-empty) { [] } else { $res.stdout | from json }
  if ($entries | is-empty) { null } else { $entries | get 0 | get state }
}

def walk-copy [root: string, rel_dir: string] {
  let full_dir = if ($rel_dir | is-empty) { $root } else { $root | path join $rel_dir }
  let entries = (ls -la $full_dir | sort-by name)
  mut out = []
  for entry in $entries {
    let base = ($entry.name | path basename)
    let rel = if ($rel_dir | is-empty) { $base } else { $"($rel_dir)/($base)" }
    if ($rel == ".pijul") or ($rel == ".git") {
      continue
    }
    if $entry.type == "symlink" {
      $out = ($out | append { rel: $rel, kind: "symlink", target: $entry.target, mode: "" })
    } else if $entry.type == "dir" {
      $out = ($out | append (walk-copy $root $rel))
    } else if $entry.type == "file" {
      $out = ($out | append { rel: $rel, kind: "file", target: "", mode: $entry.mode })
    }
  }
  $out
}

def snapshot-change [repo: string, pijul: string, change: string, work: string, home: string, sub_path: string] {
  let short = ($change | str substring 0..<12)
  let copy = ($work | path join $"snapshot-($short)")
  cp -r $repo $copy
  let channel = $"snapshot-($short)"
  with-env { HOME: $home, PATH: $sub_path } {
    ^$pijul fork --channel main $channel --repository $copy
    ^$pijul apply --channel $channel $change --repository $copy
    do { cd $copy; ^$pijul channel switch $channel }
  }
  let entries = (walk-copy $copy "" | sort-by rel)
  mut chunks = []
  mut first = true
  for entry in $entries {
    if not $first {
      $chunks = ($chunks | append 0x[0a])
    }
    $first = false
    if $entry.kind == "symlink" {
      $chunks = ($chunks | append ($entry.rel | encode utf-8) | append 0x[00] | append ("symlink" | encode utf-8) | append 0x[00] | append ($entry.target | encode utf-8))
    } else {
      let oct = (mode-to-octal $entry.mode)
      let b3 = (blake3-file ($copy | path join $entry.rel))
      $chunks = ($chunks | append ($entry.rel | encode utf-8) | append 0x[00] | append ($oct | encode utf-8) | append 0x[00] | append ($b3 | encode utf-8))
    }
  }
  let manifest_bytes = ($chunks | bytes collect)
  blake3-bytes $manifest_bytes
}

def main [
  --target: string
  --patchgate: string
  --adapter: string
  --pijul: string
  --out: string = "patchgate-review.json"
  --home: string = "/home/brittonr/git/.patchgate-review-home"
  --pipeline: string = "patchgate-review-v1"
] {
  let repo = ($target | path expand)
  mkdir $home
  let home_resolved = ($home | path expand)
  let patchgate_resolved = ($patchgate | path expand)
  let sub_path = ($env.PATH? | default ["/run/current-system/sw/bin"] | str join (char esep))
  let work = (mktemp -d)
  try {
    let status_res = (with-env { HOME: $home_resolved, PATH: $sub_path } {
      do { cd $repo; ^$patchgate status --json } | complete
    })
    if $status_res.exit_code != 0 {
      error make { msg: $"($patchgate) status failed: ($status_res.stderr)" }
    }
    let observed = ($status_res.stdout | from json)
    if ($observed | get -o behind | default false) {
      error make { msg: "inbox is behind main; refusing to review" }
    }
    let items = ($observed | get -o items | default [])
    if ($items | is-empty) {
      error make { msg: "no pending inbox change to review" }
    }

    let config_raw = (open --raw ($repo | path join "patchgate.json"))
    let config_values = ($config_raw | from json | get settings)
    let policy_raw = (open --raw ($repo | path join $config_values.policy_path))
    let main_state = (channel-state $pijul $repo "main" $home_resolved $sub_path)
    let inbox_state = (channel-state $pijul $repo "inbox" $home_resolved $sub_path)

    mut snapshots = {}
    mut ordered = []
    for item in $items {
      let ch = $item.hash
      let snap = (snapshot-change $repo $pijul $ch $work $home_resolved $sub_path)
      $snapshots = ($snapshots | upsert $ch $snap)
      $ordered = ($ordered | append {
        change: (external-id "change" $ch)
        target_revision: (external-id "state" ($main_state | default "empty"))
        source_snapshot: $snap
        pipeline_revision: $pipeline
        collaboration_provider: "patchgate-review-provider"
      })
    }

    mut edges = []
    for row in ($items | enumerate) {
      let idx = $row.index
      let item = $row.item
      for need in ($item | get -o needs | default []) {
        let need_hash = ($need | str trim -r -c "?")
        for other_row in ($items | enumerate) {
          if $other_row.item.hash == $need_hash {
            $edges = ($edges | append { before_index: $other_row.index, after_index: $idx })
          }
        }
      }
    }

    let snapshots_final = $snapshots
    let uniq_hashes = ($items | each {|it| $it.hash } | uniq)
    let frozen_sources = ($uniq_hashes | each {|ch|
      { change: (external-id "change" $ch), snapshot: ($snapshots_final | get $ch) }
    })

    let profile = {
      source_revision: $PIN
      report_schema: 1
      program: $patchgate_resolved
      executable_identity: (blake3-file $patchgate_resolved)
      repository_root: $repo
      environment: { HOME: $home_resolved, PATH: $sub_path }
      provider: {
        contract_version: 1
        profile_id: "patchgate-review-provider"
        role: "Collaboration"
        namespace: {
          contract_version: 1
          provider_namespace: "patchgate"
          native_kind: "review-provider"
          native_id: $PIN
        }
        operations: ["Observe" "Reconcile"]
        outcomes: []
        limits: {
          max_request_bytes: $MAX_REQUEST_BYTES
          max_result_bytes: $MAX_REPORT_BYTES
          max_in_flight: 1
        }
      }
      native: {
        main: { channel: "main", state: $main_state }
        inbox: { channel: "inbox", state: $inbox_state }
        configuration: {
          source: "main"
          path: "patchgate.json"
          sha256: ($config_raw | hash sha256)
          values: $config_values
        }
        policy: {
          path: $config_values.policy_path
          sha256: ($policy_raw | hash sha256)
        }
      }
      limits: {
        max_changes: 32
        max_edges: 256
        max_request_bytes: $MAX_REQUEST_BYTES
        max_report_bytes: $MAX_REPORT_BYTES
        max_stderr_bytes: 65536
        max_executable_bytes: 134217728
        timeout_ms: 900000
        poll_interval_ms: 10
        teardown_timeout_ms: 5000
      }
    }

    let inbox_prefix = ($inbox_state | default "unknown" | str substring 0..<32)
    let intent = {
      effect_id: $"review-($inbox_prefix)"
      pipeline_revision: $pipeline
      candidate: {
        id: $"candidate-($inbox_prefix)"
        ordered_changes: $ordered
        dependencies: $edges
        frozen_sources: $frozen_sources
        policy_id: "patchgate-review-policy-v1"
      }
    }

    let profile_path = ($work | path join "profile.json")
    let intent_path = ($work | path join "intent.json")
    $"($profile | sort-keys | to json -i 2)\n" | save -f $profile_path
    $"($intent | sort-keys | to json -i 2)\n" | save -f $intent_path

    ^$adapter run --profile $profile_path --intent $intent_path --output $out
    let parsed = (open --raw $out | from json)
    let reviews = ($parsed | get -o observation.reviews | default [])
    let summary = {
      receipt: $out
      schema: ($parsed | get -o schema)
      decisions: ($reviews | each {|r| [($r | get -o change) ($r | get -o decision)] })
      authorizes_acceptance: ($parsed | get -o observation.authorizes_acceptance)
    }
    print ($summary | to json -i 2)
    rm -rf $work
  } catch {|err|
    rm -rf $work
    error make { msg: $err.msg }
  }
}
