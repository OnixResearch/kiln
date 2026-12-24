#!/usr/bin/env nu
# Pure-Nushell Vein Local Dependency Cache <-> Aspen CAS Synchronization Tool.
#
# Syncs Vein's content-hashed local dependency cache (`~/.cache/vein/deps/*.bin`
# and `~/.cache/vein/extract-cache-v2.bin`, or `--cache-dir <DIR>`) to Aspen CAS
# (`--cas-url`, default `http://127.0.0.1:7780`) using `mantle ca-store sync-dir`,
# `mantle ca-store put-large`, and `mantle root set --name vein-cache-root`, with
# automatic `MANTLE_CAS_UCAN_TOKEN_FILE` detection and propagation.
#
# Modes:
#   --mode status  Inspect local Vein cache inventory, Aspen CAS health, Mantle CLI
#                  capabilities, and current `vein-cache-root` pointer (read-only).
#   --mode push    Sync local Vein cache artifacts into Aspen CAS and update
#                  `vein-cache-root` (use `--dry-run` to preview without mutating CAS).
#
# Zero Nix invocations, zero Python, zero POSIX shell or coreutils.

const SCHEMA = "kiln.vein-cas-sync.v1"
const MANIFEST_SCHEMA = "kiln.vein-cas-cache-manifest.v1"
const NIX_INVOCATIONS = 0
const DEFAULT_CAS_URL = "http://127.0.0.1:7780"
const DEFAULT_UCAN_TOKEN_FILE = "/run/mantle-ca/cas-put.ucan"
const DEFAULT_ROOT_NAME = "vein-cache-root"
const HEX64_RE = '^[0-9a-f]{64}$'
const ROOT_NAME_RE = '^[a-z0-9][a-z0-9._-]{0,63}$'

def resolve_b3sum_bin []: nothing -> string {
  let on_path = (which b3sum)
  if not ($on_path | is-empty) {
    return ($on_path | first | get path)
  }
  if ("/run/current-system/sw/bin/b3sum" | path exists) {
    return "/run/current-system/sw/bin/b3sum"
  }
  ""
}

def compute_digest [payload: string]: nothing -> record {
  let b3 = (resolve_b3sum_bin)
  if not ($b3 | is-empty) {
    let res = ($payload | ^$b3 --no-names | complete)
    if $res.exit_code == 0 {
      return {
        algorithm: "blake3"
        digest: ($res.stdout | str trim)
      }
    }
  }
  {
    algorithm: "sha256-fallback"
    digest: ($payload | hash sha256)
  }
}

def resolve_mantle_bin [override: string]: nothing -> record {
  if not ($override | is-empty) {
    if ($override | path exists) {
      return { found: true, path: ($override | path expand), source: "flag" }
    }
    let resolved = (which $override)
    if not ($resolved | is-empty) {
      return { found: true, path: ($resolved | first | get path), source: "flag_path" }
    }
    return { found: false, path: $override, source: "flag_missing" }
  }

  let env_bin = ($env.MANTLE_BIN? | default "")
  if (not ($env_bin | is-empty)) and ($env_bin | path exists) {
    return { found: true, path: ($env_bin | path expand), source: "env" }
  }

  let on_path = (which mantle)
  if not ($on_path | is-empty) {
    return { found: true, path: ($on_path | first | get path), source: "path" }
  }

  let candidates = [
    "/run/current-system/sw/bin/mantle"
    (($env.HOME? | default "/home/brittonr") | path join ".local" "bin" "mantle")
  ]
  for p in $candidates {
    if ($p | path exists) {
      return { found: true, path: $p, source: "system" }
    }
  }

  { found: false, path: "mantle", source: "missing" }
}

def resolve_ucan_token_file [override: string]: nothing -> record {
  if not ($override | is-empty) {
    let expanded = ($override | path expand)
    return {
      path: $expanded
      present: ($expanded | path exists)
      source: "flag"
      explicit: true
    }
  }
  let env_file = ($env.MANTLE_CAS_UCAN_TOKEN_FILE? | default "")
  if not ($env_file | is-empty) {
    let expanded = ($env_file | path expand)
    return {
      path: $expanded
      present: ($expanded | path exists)
      source: "env"
      explicit: false
    }
  }
  if ($DEFAULT_UCAN_TOKEN_FILE | path exists) {
    return {
      path: $DEFAULT_UCAN_TOKEN_FILE
      present: true
      source: "default"
      explicit: false
    }
  }
  {
    path: null
    present: false
    source: "absent"
    explicit: false
  }
}

def current_host_name []: nothing -> string {
  let env_host = ($env.HOSTNAME? | default "" | str trim)
  if not ($env_host | is-empty) {
    return $env_host
  }
  if ("/etc/hostname" | path exists) {
    let file_host = (try { open --raw "/etc/hostname" | str trim } catch { "" })
    if not ($file_host | is-empty) {
      return $file_host
    }
  }
  "localhost"
}

def inspect_mantle_sync_caps [mantle: record]: nothing -> record {
  if not $mantle.found {
    return {
      executable: false
      ca_store: false
      sync_dir: false
      put_large: false
      verify_large: false
      get_large: false
      root: false
    }
  }
  let ca_help = (^$mantle.path ca-store --help | complete)
  let has_ca_store = ($ca_help.exit_code == 0)
  let has_sync_dir = (if $has_ca_store { (^$mantle.path ca-store sync-dir --help | complete).exit_code == 0 } else { false })
  let has_put_large = (if $has_ca_store { (^$mantle.path ca-store put-large --help | complete).exit_code == 0 } else { false })
  let has_verify_large = (if $has_ca_store { (^$mantle.path ca-store verify-large --help | complete).exit_code == 0 } else { false })
  let has_get_large = (if $has_ca_store { (^$mantle.path ca-store get-large --help | complete).exit_code == 0 } else { false })
  let has_root = ((^$mantle.path root --help | complete).exit_code == 0)

  {
    executable: true
    ca_store: $has_ca_store
    sync_dir: $has_sync_dir
    put_large: $has_put_large
    verify_large: $has_verify_large
    get_large: $has_get_large
    root: $has_root
  }
}

def probe_cas_health [cas_url: string]: nothing -> record {
  let clean_url = ($cas_url | str trim --right --char '/')
  let health_url = $"($clean_url)/v1/cas/health"
  let resp = (try {
    let body = (http get --max-time 3sec $health_url)
    { reachable: true, body: $body, error: null }
  } catch { |e|
    { reachable: false, body: null, error: $e.msg }
  })

  if not $resp.reachable {
    return {
      url: $health_url
      reachable: false
      healthy: false
      service: null
      error: $resp.error
    }
  }

  let status_str = ($resp.body.status? | default "")
  let healthy = ($status_str == "ok")
  {
    url: $health_url
    reachable: true
    healthy: $healthy
    service: ($resp.body.service? | default "")
    error: (if $healthy { null } else { $"CAS health status was '($status_str)', expected 'ok'" })
  }
}

def scan_vein_cache [cache_dir: string]: nothing -> record {
  let exists = ($cache_dir | path exists)
  let deps_dir = ($cache_dir | path join "deps")
  let deps_dir_exists = ($deps_dir | path exists)
  let extract_path = ($cache_dir | path join "extract-cache-v2.bin")
  let extract_exists = ($extract_path | path exists)

  mut deps_count = 0
  mut deps_bytes = 0
  if $deps_dir_exists {
    let dep_entries = (
      try { ls $deps_dir } catch { [] }
      | where type == "file"
      | where { |entry| ($entry.name | str ends-with ".bin") }
    )
    $deps_count = ($dep_entries | length)
    if $deps_count > 0 {
      $deps_bytes = ($dep_entries | get size | math sum | into int)
    }
  }

  let extract_bytes = (if $extract_exists {
    try { ls $extract_path | first | get size | into int } catch { 0 }
  } else {
    0
  })

  {
    cache_dir: $cache_dir
    exists: $exists
    deps_dir: $deps_dir
    deps_dir_exists: $deps_dir_exists
    deps_bin_count: $deps_count
    deps_bin_bytes: $deps_bytes
    extract_cache_path: $extract_path
    extract_cache_exists: $extract_exists
    extract_cache_bytes: $extract_bytes
    total_bytes: ($deps_bytes + $extract_bytes)
  }
}

def query_remote_root [mantle: record, caps: record, root_name: string, cas_url: string]: nothing -> record {
  if (not $mantle.found) or (not $caps.root) {
    return {
      queried: false
      present: false
      root_name: $root_name
      generation: null
      root_blake3: null
      error: "mantle root subcommand unavailable"
    }
  }
  let r = (^$mantle.path root get --name $root_name --cas-url $cas_url --json | complete)
  if $r.exit_code != 0 {
    return {
      queried: true
      present: false
      root_name: $root_name
      generation: null
      root_blake3: null
      error: ($r.stderr | str trim)
    }
  }
  let doc = (try { $r.stdout | from json } catch { null })
  if $doc == null {
    return {
      queried: true
      present: false
      root_name: $root_name
      generation: null
      root_blake3: null
      error: "mantle root get returned non-JSON output"
    }
  }
  {
    queried: true
    present: true
    root_name: $root_name
    generation: ($doc.generation? | default null)
    root_blake3: ($doc.root_blake3? | default null)
    error: null
  }
}

def extract_manifest_digest [doc: any]: nothing -> string {
  if $doc == null {
    return ""
  }
  let candidates = [
    ($doc.manifest_digest? | default "")
    ($doc.manifest_blake3? | default "")
    ($doc.file_blake3? | default "")
    ($doc.root_blake3? | default "")
    ($doc.digest? | default "")
  ]
  for c in $candidates {
    if ($c =~ $HEX64_RE) {
      return $c
    }
  }
  ""
}

def put_manifest_object [cas_url: string, digest_hex: string, body_json: string, ucan_token: record]: nothing -> record {
  let clean_url = ($cas_url | str trim --right --char '/')
  let obj_url = $"($clean_url)/v1/cas/objects/($digest_hex)"
  let headers = (if $ucan_token.present and ($ucan_token.path != null) {
    let tok = (try { open --raw $ucan_token.path | str trim } catch { "" })
    if not ($tok | is-empty) {
      { Authorization: $"Ucan ($tok)" }
    } else {
      {}
    }
  } else {
    {}
  })
  let resp = (try {
    let r = (http put --full --allow-errors --max-time 10sec --headers $headers --content-type "application/octet-stream" $obj_url ($body_json | into binary))
    let status = ($r.status? | default 0)
    let ok = ($status >= 200 and $status < 300)
    { ok: $ok, status: $status, url: $obj_url, error: (if $ok { null } else { $"HTTP ($status) uploading manifest to ($obj_url)" }) }
  } catch { |e|
    { ok: false, status: null, url: $obj_url, error: $e.msg }
  })
  $resp
}

def main [
  --mode: string = "status"        # Execution mode: status | push
  --dry-run                        # Plan operations without mutating Aspen CAS or roots
  --json                           # Emit structured JSON report
  --cas-url: string = ""           # Aspen CAS HTTP URL (default: $env.MANTLE_CAS_URL or http://127.0.0.1:7780)
  --ucan-token-file: string = ""   # UCAN token file (default: $env.MANTLE_CAS_UCAN_TOKEN_FILE or /run/mantle-ca/cas-put.ucan)
  --cache-dir: string = ""         # Vein cache directory (default: ~/.cache/vein)
  --mantle-bin: string = ""        # Mantle binary path override
  --root-name: string = "vein-cache-root" # Replicated CA root name for Vein cache manifest
] {
  mut errors = []
  if not ($mode in ["status", "push"]) {
    $errors = ($errors | append $"unsupported --mode '($mode)': expected 'status' or 'push'")
  }
  if not ($root_name =~ $ROOT_NAME_RE) {
    $errors = ($errors | append $"invalid --root-name '($root_name)': must match ($ROOT_NAME_RE)")
  }

  let resolved_cas_url = (
    if ($cas_url | is-empty) {
      $env.MANTLE_CAS_URL? | default $DEFAULT_CAS_URL
    } else {
      $cas_url
    }
  )
  let resolved_cache_dir = (
    if ($cache_dir | is-empty) {
      ($env.HOME? | default "/home/brittonr") | path join ".cache" "vein"
    } else {
      $cache_dir | path expand
    }
  )
  let ucan_token = (resolve_ucan_token_file $ucan_token_file)
  if $ucan_token.explicit and (not $ucan_token.present) {
    $errors = ($errors | append $"explicit --ucan-token-file does not exist: ($ucan_token.path)")
  }

  let initial_errors = $errors

  let run_body = { ||
    mut run_errors = $initial_errors
    let mantle = (resolve_mantle_bin $mantle_bin)
    let caps = (inspect_mantle_sync_caps $mantle)
    let local_cache = (scan_vein_cache $resolved_cache_dir)
    let cas_health = (probe_cas_health $resolved_cas_url)
    let remote_root = (if $cas_health.healthy {
      query_remote_root $mantle $caps $root_name $resolved_cas_url
    } else {
      {
        queried: false
        present: false
        root_name: $root_name
        generation: null
        root_blake3: null
        error: "skipped: CAS endpoint not reachable/healthy"
      }
    })

    let strategy = (if $caps.sync_dir and $caps.put_large {
      "mantle_ca_store_sync_dir_and_put_large"
    } else if $caps.sync_dir {
      "mantle_ca_store_sync_dir"
    } else if $caps.put_large {
      "mantle_ca_store_put_large"
    } else {
      "pre_upgrade_mantle_cli"
    })

    mut sync_result: record = {
      executed: false
      dry_run: $dry_run
      strategy: $strategy
      deps_sync_ok: null
      deps_manifest_digest: null
      extract_cache_ok: null
      extract_manifest_digest: null
      combined_manifest_digest: null
      root_updated: false
      root_generation: null
    }

    if ($mode == "push") and ($run_errors | is-empty) {
      if not $local_cache.exists {
        $run_errors = ($run_errors | append $"vein cache directory does not exist: ($resolved_cache_dir)")
      } else if $dry_run {
        $sync_result = {
          executed: false
          dry_run: true
          strategy: $strategy
          planned_deps_files: $local_cache.deps_bin_count
          planned_deps_bytes: $local_cache.deps_bin_bytes
          planned_extract_cache: $local_cache.extract_cache_exists
          planned_extract_bytes: $local_cache.extract_cache_bytes
          planned_root_name: $root_name
          deps_sync_ok: null
          deps_manifest_digest: null
          extract_cache_ok: null
          extract_manifest_digest: null
          combined_manifest_digest: null
          root_updated: false
          root_generation: null
        }
      } else {
        if not $cas_health.healthy {
          $run_errors = ($run_errors | append ($cas_health.error | default $"Aspen CAS is not healthy at ($resolved_cas_url)"))
        }
        if (not $caps.sync_dir) and (not $caps.put_large) {
          $run_errors = ($run_errors | append "mantle binary lacks both `ca-store sync-dir` and `ca-store put-large`; upgrade mantle binary before --mode push")
        }

        mut deps_digest: any = null
        mut deps_ok: any = null
        mut extract_digest: any = null
        mut extract_ok: any = null

        if ($run_errors | is-empty) {
          # 1. Sync ~/.cache/vein/deps/*.bin via `mantle ca-store sync-dir`
          if $local_cache.deps_dir_exists and ($local_cache.deps_bin_count > 0) {
            if $caps.sync_dir {
              let sd = (^$mantle.path ca-store sync-dir $local_cache.deps_dir --cas-url $resolved_cas_url --manifest-key "vein-deps-cache" --json | complete)
              if $sd.exit_code != 0 {
                $deps_ok = false
                $run_errors = ($run_errors | append $"mantle ca-store sync-dir failed: ($sd.stderr | str trim)")
              } else {
                let sdoc = (try { $sd.stdout | from json } catch { null })
                let dhex = (extract_manifest_digest $sdoc)
                if ($dhex | is-empty) {
                  $deps_ok = false
                  $run_errors = ($run_errors | append "mantle ca-store sync-dir returned JSON without a 64-hex manifest digest")
                } else {
                  $deps_ok = true
                  $deps_digest = $dhex
                }
              }
            } else {
              $deps_ok = false
              $run_errors = ($run_errors | append "mantle `ca-store sync-dir` unavailable to sync vein deps directory")
            }
          }

          # 2. Upload ~/.cache/vein/extract-cache-v2.bin via `mantle ca-store put-large`
          if $local_cache.extract_cache_exists {
            if $caps.put_large {
              let pl = (^$mantle.path ca-store put-large $local_cache.extract_cache_path --cas-url $resolved_cas_url --json | complete)
              if $pl.exit_code != 0 {
                $extract_ok = false
                $run_errors = ($run_errors | append $"mantle ca-store put-large \(extract-cache-v2.bin\) failed: ($pl.stderr | str trim)")
              } else {
                let pdoc = (try { $pl.stdout | from json } catch { null })
                let ehex = (extract_manifest_digest $pdoc)
                if ($ehex | is-empty) {
                  $extract_ok = false
                  $run_errors = ($run_errors | append "mantle ca-store put-large returned JSON without a 64-hex manifest digest")
                } else {
                  $extract_ok = true
                  $extract_digest = $ehex
                }
              }
            } else {
              $extract_ok = false
              $run_errors = ($run_errors | append "mantle `ca-store put-large` unavailable to upload extract-cache-v2.bin")
            }
          }
        }

        # 3. Publish combined Vein cache manifest object & advance `vein-cache-root`
        mut combined_digest: any = null
        mut root_updated = false
        mut root_generation: any = null

        if ($run_errors | is-empty) {
          let combined_manifest = {
            schema: $MANIFEST_SCHEMA
            cache_dir: $resolved_cache_dir
            deps_bin_count: $local_cache.deps_bin_count
            deps_bin_bytes: $local_cache.deps_bin_bytes
            deps_manifest_digest: $deps_digest
            extract_cache_exists: $local_cache.extract_cache_exists
            extract_cache_bytes: $local_cache.extract_cache_bytes
            extract_manifest_digest: $extract_digest
          }
          let combined_json = ($combined_manifest | to json --raw)
          let cdig = (compute_digest $combined_json)
          if ($cdig.digest =~ $HEX64_RE) {
            $combined_digest = $cdig.digest
            let put_obj = (put_manifest_object $resolved_cas_url $cdig.digest $combined_json $ucan_token)
            if not $put_obj.ok {
              $run_errors = ($run_errors | append ($put_obj.error | default "failed to upload combined vein cache manifest to Aspen CAS"))
            } else if $caps.root {
              let host = (current_host_name)
              let rs = (^$mantle.path root set --name $root_name --root $cdig.digest --host $host --cas-url $resolved_cas_url --json | complete)
              if $rs.exit_code != 0 {
                $run_errors = ($run_errors | append $"mantle root set --name ($root_name) failed: ($rs.stderr | str trim)")
              } else {
                let rdoc = (try { $rs.stdout | from json } catch { null })
                $root_updated = true
                $root_generation = ($rdoc.generation? | default null)
              }
            }
          } else {
            $run_errors = ($run_errors | append "failed to compute 64-hex digest for combined vein cache manifest")
          }
        }

        $sync_result = {
          executed: true
          dry_run: false
          strategy: $strategy
          deps_sync_ok: $deps_ok
          deps_manifest_digest: $deps_digest
          extract_cache_ok: $extract_ok
          extract_manifest_digest: $extract_digest
          combined_manifest_digest: $combined_digest
          root_updated: $root_updated
          root_generation: $root_generation
        }
      }
    }

    let ok = ($run_errors | is-empty)
    let verdict = (if $ok { "PASS" } else { "FAIL" })
    let body = {
      schema: $SCHEMA
      mode: $mode
      dry_run: $dry_run
      ok: $ok
      verdict: $verdict
      nix_invocations: $NIX_INVOCATIONS
      cas_url: $resolved_cas_url
      root_name: $root_name
      mantle_bin: $mantle.path
      mantle_found: $mantle.found
      mantle_capabilities: $caps
      ucan_token_file: $ucan_token.path
      ucan_token_file_present: $ucan_token.present
      ucan_token_file_source: $ucan_token.source
      cas_health: $cas_health
      local_cache: $local_cache
      remote_root: $remote_root
      sync_result: $sync_result
      errors: $run_errors
    }
    let digest = (compute_digest ($body | to json --raw))
    $body | insert digest_algorithm $digest.algorithm | insert blake3_digest $digest.digest
  }

  let report = (if $ucan_token.present and ($ucan_token.path != null) {
    with-env { MANTLE_CAS_UCAN_TOKEN_FILE: $ucan_token.path } {
      do $run_body
    }
  } else {
    do $run_body
  })

  if $json {
    print ($report | to json --indent 2)
  } else {
    print $"Vein CAS Sync \(mode=($report.mode), dry_run=($report.dry_run), verdict=($report.verdict), nix_invocations=($report.nix_invocations)\):"
    print $"  cache_dir: ($report.local_cache.cache_dir) \(deps=($report.local_cache.deps_bin_count) files / ($report.local_cache.deps_bin_bytes) bytes, extract-cache-v2=($report.local_cache.extract_cache_exists) / ($report.local_cache.extract_cache_bytes) bytes\)"
    print $"  cas_url: ($report.cas_url) \(healthy=($report.cas_health.healthy)\)"
    print $"  root: ($report.root_name) \(present=($report.remote_root.present), gen=($report.remote_root.generation)\)"
    print $"  strategy: ($report.sync_result.strategy)"
    for err in $report.errors {
      print -e $"  ERROR: ($err)"
    }
    print $"blake3_digest=($report.blake3_digest)"
  }

  if not $report.ok {
    exit 1
  }
}
