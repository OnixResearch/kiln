#!/usr/bin/env nu
# Pure-Nushell 12-Layer Distributed CA Store Plane Verification Ratchet for `OnixResearch/kiln`.
#
# Verifies all 12 items/layers of the Mantle / Aspen / OnixOS Distributed CA Store Plane:
#   L1_store_overlay                     - Distributed lazy store & unified host state overlay (`mantle ca-store` / `/mantle/store` / `ca-store-contracts.ncl`)
#   L2_tree_snapshots                    - Immutable CA `tree://<blake3>` source snapshots (`mantle tree`)
#   L3_hyperstore                        - Unified fleet CA Hyperstore & 2-of-2 Ed25519 quorum promotion (`mantle hyperstore`)
#   L4_merkle_receipts                   - Parent-chained BLAKE3 Merkle receipt logs (`mantle receipt append/verify`)
#   L5_ca_roots                          - Replicated 32-byte monotonic CA control-plane roots (`mantle root` + 7 canonical roots)
#   L6_ucan_vault                        - Ed25519 UCAN capability tokens (`mantle ucan`), optional 401 unauth PUT gate (`--require-ucan`), + Aspen Vault / zero Clan `vars/`
#   L7_app_silo_budget                   - Compile-time `LegacySiloBudget` contract in `ca-store-contracts.ncl` + zero legacy stateful silos on `britton-mac-pro`
#   L8_fleet_5host_convergence           - All 5 fleet host inventories (`aspen1`, `aspen2`, `aspen3`, `britton-mac-pro`, `britton-desktop`) zero Clan `vars/` + `mantle-ca-plane` wiring
#   L9_unified_cas_blobs                 - Zero split Mantle state dirs (`NoSplitMantleStateDirs`), `BoundedPeerTimeoutMs` (<= 2500ms), Snix `blobs/b3/`+`chunks/b3/` unification, + live `mantle ca-store unify-blobs` (`zero_double_storage == true`)
#   L10_chunked_model_assets             - `CaModelAssets` contract, `scripts/vein_cas_sync.nu` validity, + live 5 MiB multi-chunk `put-large`/`verify-large`/`get-large` round-trip
#   L11_lazy_store_and_mantle_exec       - `SeededLazyStoreRoots` contract, `/etc/mantle-ca/lazy-store-roots.json`, `DEFAULT_DEST_STORE_DIR == "/mantle/store"`, + live `/mantle/store` & `/mantle/lazy-store` checks
#   L12_host_visible_fuse_and_mantle_exec - Host-visible FUSE3 mount (`assert_host_visible_fuse_mount`/`validate_host_visible_fuse_mount`, `MountFlags = "shared"`, zero mount-ns isolation), `/etc/mantle-ca/exec-mantle.nu` daemon wiring, + live `/proc/mounts` & `/proc/[0-9]*/cmdline` verification
#
# Supports both offline/CI mode (default) and live CAS round-trip probe mode (`--live`).
# Automatically exports `MANTLE_CAS_UCAN_TOKEN_FILE` when `--ucan-token-file` or `/run/mantle-ca/cas-put.ucan` is present.
# Zero Nix invocations, zero Python, zero POSIX shell or coreutils.

const SCHEMA = "kiln.distributed-ca-plane-ratchet.v1"
const PEERS_SCHEMA = "kiln.mantle-cas-peers.v1"
const NIX_INVOCATIONS = 0
const DEFAULT_UCAN_TOKEN_FILE = "/run/mantle-ca/cas-put.ucan"
const DEFAULT_MANTLE_STORE_DIR = "/mantle/store"
const DEFAULT_CAS_DIR = "/var/lib/kiln-mantle/cas"
const DEFAULT_LAZY_MOUNT_DIR = "/mantle/lazy-store"
const DEFAULT_EXEC_MANTLE_SCRIPT = "/etc/mantle-ca/exec-mantle.nu"
const DEFAULT_SYSTEMD_CA_ENV_FILE = "/etc/systemd/environment.d/50-mantle-ca-plane.conf"
const MAX_PEER_TIMEOUT_MS = 2500
const FORBIDDEN_LAZY_MOUNT_NS_DIRECTIVES = [
  "InaccessiblePaths"
  "ProtectHome"
  "ProtectSystem"
  "PrivateTmp"
  "PrivateMounts"
  "ReadWritePaths"
  "ReadOnlyPaths"
  "BindPaths"
]
const BASELINE_CANONICAL_CA_ROOTS = [
  "receipt-chain-head"
  "lattice-store-root"
  "pathinfo-root"
  "tree-main-kiln"
  "tree-main-onix-core"
]
const REQUIRED_CANONICAL_CA_ROOTS = [
  "receipt-chain-head"
  "lattice-store-root"
  "pathinfo-root"
  "tree-main-kiln"
  "tree-main-onix-core"
  "app-state-root"
  "model-assets-root"
]
const CANONICAL_CA_ROOTS = [
  "pathinfo-root"
  "lattice-store-root"
  "receipt-chain-head"
  "tree-main-kiln"
  "tree-main-onix-core"
  "tree-main-mantle"
  "app-state-root"
  "model-assets-root"
]
const FORBIDDEN_SPLIT_STATE_DIRS = [
  "/var/lib/kiln-mantle/rust-cache-state"
  "/var/lib/kiln-mantle/mantle-store-state"
  "/var/lib/kiln-mantle/eval-daemon-state"
  "/var/lib/mantle-nix"
  "/root/.local/state/onix"
]
const HYPERSTORE_DOMAINS = [
  "rust-rlib"
  "nickel-eval"
  "verus-z3"
  "lattice-memo"
]
const LEGACY_STATEFUL_SILOS = [
  "prometheus"
  "loki"
  "grafana"
  "docker"
  "borgbackup"
  "music-assistant"
  "syncthing"
  "radicle-node"
]
const FLEET_5HOST_INVENTORIES = [
  { host: "aspen1", rel: "onixos/host/aspen1-inventory.ncl" }
  { host: "aspen2", rel: "onixos/host/inventory.ncl" }
  { host: "aspen3", rel: "onixos/host/aspen3-inventory.ncl" }
  { host: "britton-mac-pro", rel: "onixos/host/britton-mac-pro-inventory.ncl" }
  { host: "britton-desktop", rel: "onixos/host/britton-desktop-inventory.ncl" }
]
const ROOT_NAME_RE = '^[a-z0-9][a-z0-9._-]{0,63}$'
const HEX64_RE = '^[0-9a-f]{64}$'
const IROH_ENDPOINT_RE = '^iroh://[0-9a-f]{64}$'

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

def compute_file_digest [file_path: string]: nothing -> record {
  let b3 = (resolve_b3sum_bin)
  if not ($b3 | is-empty) {
    let res = (^$b3 --no-names $file_path | complete)
    if $res.exit_code == 0 {
      return {
        algorithm: "blake3"
        digest: ($res.stdout | str trim)
      }
    }
  }
  {
    algorithm: "sha256-fallback"
    digest: (open --raw $file_path | hash sha256)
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

def resolve_nickel_bin []: nothing -> record {
  let env_override = ($env.NICKEL_BIN? | default "")
  if (not ($env_override | is-empty)) and ($env_override | path exists) {
    return { found: true, path: $env_override, source: "env" }
  }
  let on_path = (which nickel)
  if not ($on_path | is-empty) {
    return { found: true, path: ($on_path | first | get path), source: "path" }
  }
  let home = ($env.HOME? | default "/home/brittonr")
  let user = ($env.USER? | default "brittonr")
  let profile_paths = [
    ($home | path join ".local" "bin" "nickel")
    ($"/etc/profiles/per-user/($user)/bin/nickel")
    "/run/current-system/sw/bin/nickel"
  ]
  for p in $profile_paths {
    if ($p | path exists) {
      return { found: true, path: $p, source: "profile" }
    }
  }
  let store_globs = [
    "/mantle/store/*-nickel-1.*/bin/nickel"
    "/mantle/store/*-nickel-lang-1.*/bin/nickel"
    "/nix/store/*-nickel-1.*/bin/nickel"
    "/nix/store/*-nickel-lang-1.*/bin/nickel"
  ]
  let excludes = [".drv", "-musl-", "-aarch64-", "-doc", "-man", "-nls", "-dev"]
  mut candidates = []
  for pattern in $store_globs {
    let matches = (try { glob $pattern } catch { [] })
    for bin_path in $matches {
      if ($excludes | any { |ex| $bin_path | str contains $ex }) {
        continue
      }
      if ($bin_path | path exists) {
        let store_dir = ($bin_path | path dirname | path dirname | path basename)
        let pkg_name = ($store_dir | str replace -r '^[0-9a-z]{32}-' '' | str replace 'nickel-lang-' 'nickel-')
        $candidates = ($candidates | append { pkg: $pkg_name, path: $bin_path })
      }
    }
  }
  if not ($candidates | is-empty) {
    return { found: true, path: ($candidates | sort-by pkg | last | get path), source: "store_direct" }
  }
  { found: false, path: "", source: "missing" }
}

def classify_ipv4 [addr: string]: nothing -> record {
  if not ($addr =~ '^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$') {
    return { valid: false, rfc1918: false, reason: "invalid_ipv4_syntax" }
  }
  let parts = ($addr | split row "." | each { |x| $x | into int })
  if ($parts | length) != 4 {
    return { valid: false, rfc1918: false, reason: "invalid_octet_count" }
  }
  if ($parts | any { |o| $o < 0 or $o > 255 }) {
    return { valid: false, rfc1918: false, reason: "octet_out_of_range" }
  }
  let a = ($parts | get 0)
  let b = ($parts | get 1)
  let c = ($parts | get 2)
  let d = ($parts | get 3)
  if $a == 0 and $b == 0 and $c == 0 and $d == 0 {
    return { valid: true, rfc1918: false, reason: "unspecified_0_0_0_0_forbidden" }
  }
  if $a == 100 and $b >= 64 and $b <= 127 {
    return { valid: true, rfc1918: false, reason: "cgnat_100_64_0_0_10_forbidden" }
  }
  let is_rfc1918 = (
    ($a == 10)
    or ($a == 172 and $b >= 16 and $b <= 31)
    or ($a == 192 and $b == 168)
  )
  if $is_rfc1918 {
    { valid: true, rfc1918: true, reason: "rfc1918_direct_lan" }
  } else {
    { valid: true, rfc1918: false, reason: "non_rfc1918_forbidden" }
  }
}

def validate_peers_manifest [peers_file: string]: nothing -> record {
  if not ($peers_file | path exists) {
    return {
      present: false
      valid: false
      peer_count: 0
      schema: null
      transport: null
      violations: [$"peers manifest not found at ($peers_file)"]
    }
  }
  let doc = (try { open $peers_file } catch { |e|
    return {
      present: true
      valid: false
      peer_count: 0
      schema: null
      transport: null
      violations: [$"failed to parse JSON peers manifest ($peers_file): ($e.msg)"]
    }
  })

  mut violations = []
  let schema = ($doc.schema? | default "")
  let transport = ($doc.transport? | default "")
  let store_prefix = ($doc.store_prefix? | default "")
  let peers = ($doc.peers? | default [])

  if $schema != $PEERS_SCHEMA {
    $violations = ($violations | append $"unexpected peers schema '($schema)', expected '($PEERS_SCHEMA)'")
  }
  if $transport != "iroh-only" {
    $violations = ($violations | append $"unexpected peers transport '($transport)', expected 'iroh-only'")
  }
  if $store_prefix != "/mantle/store" {
    $violations = ($violations | append $"unexpected store_prefix '($store_prefix)', expected '/mantle/store'")
  }
  if ($peers | is-empty) {
    $violations = ($violations | append "peers manifest has zero peers")
  }

  for p in $peers {
    let host = ($p.host? | default "<unnamed>")
    let addr = ($p.address? | default "")
    let ep = ($p.cache_endpoint? | default "")
    let tr = ($p.transport? | default "")
    let port = ($p.iroh_port? | default 0)
    let cls = (classify_ipv4 $addr)
    if (not $cls.valid) or (not $cls.rfc1918) {
      $violations = ($violations | append $"peer ($host) address '($addr)' rejected: ($cls.reason)")
    }
    if $tr != "iroh-only" {
      $violations = ($violations | append $"peer ($host) transport '($tr)' != 'iroh-only'")
    }
    if not ($ep =~ $IROH_ENDPOINT_RE) {
      $violations = ($violations | append $"peer ($host) cache_endpoint '($ep)' is not valid iroh://<64-hex>")
    }
    if ($port < 1) or ($port > 65535) {
      $violations = ($violations | append $"peer ($host) iroh_port ($port) out of range")
    }
  }

  {
    present: true
    valid: ($violations | is-empty)
    peer_count: ($peers | length)
    schema: $schema
    transport: $transport
    store_prefix: $store_prefix
    violations: $violations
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
      transport_mode: null
      blake3_rejections: null
      error: $resp.error
    }
  }

  let body = $resp.body
  let status_str = ($body.status? | default "")
  let service = ($body.service? | default "")
  let transport_mode = ($body.transport_mode? | default "")
  let b3_rej = ($body.blake3_rejections? | default 0)
  let healthy = ($status_str == "ok")
  {
    url: $health_url
    reachable: true
    healthy: $healthy
    service: $service
    transport_mode: $transport_mode
    blake3_rejections: $b3_rej
    error: (if $healthy { null } else { $"CAS health status was '($status_str)', expected 'ok'" })
  }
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

def probe_cas_unauth_put_rejected [cas_url: string]: nothing -> record {
  let clean_url = ($cas_url | str trim --right --char '/')
  let probe_payload = $"kiln-ca-ratchet-unauth-ucan-probe-(random uuid)\n"
  let probe_digest = (compute_digest $probe_payload | get digest)
  let probe_url = $"($clean_url)/v1/cas/objects/($probe_digest)"
  let resp = (try {
    let r = (http put --full --allow-errors --max-time 3sec --content-type "application/octet-stream" $probe_url $probe_payload)
    { reachable: true, status: ($r.status? | default 0), error: null }
  } catch { |e|
    { reachable: false, status: null, error: $e.msg }
  })

  if not $resp.reachable {
    return {
      probed: true
      required: true
      url: $probe_url
      http_status: null
      rejected_401: false
      error: $"failed to probe unauthenticated PUT at ($probe_url): ($resp.error)"
    }
  }

  let rejected_401 = ($resp.status == 401)
  {
    probed: true
    required: true
    url: $probe_url
    http_status: $resp.status
    rejected_401: $rejected_401
    error: (if $rejected_401 { null } else { $"expected HTTP 401 Unauthorized for unauthenticated PUT to ($probe_url), got HTTP ($resp.status)" })
  }
}

def inspect_ca_store_contracts [onix_core_dir: string, nickel: record]: nothing -> record {
  let rel = "onixos/lib/ca-store-contracts.ncl"
  let full = ($onix_core_dir | path join $rel)
  if not ($full | path exists) {
    return {
      present: false
      path: $rel
      status: "pending_merge"
      typechecked: null
      typecheck_error: null
      has_legacy_silo_budget: false
      has_bounded_peer_timeout_ms: false
      has_seeded_lazy_store_roots: false
      has_no_split_mantle_state_dirs: false
      has_ca_model_assets: false
      has_assert_host_visible_fuse_mount: false
      has_validate_host_visible_fuse_mount: false
      missing_baseline_canonical_roots: []
      missing_canonical_roots: []
    }
  }

  mut typecheck_ok: any = null
  mut typecheck_error: any = null
  if $nickel.found {
    let tc = (^$nickel.path typecheck $full | complete)
    if $tc.exit_code != 0 {
      $typecheck_ok = false
      $typecheck_error = $"nickel typecheck failed for ($rel): ($tc.stderr | str trim)"
    } else {
      $typecheck_ok = true
    }
  }

  let raw = (open --raw $full)
  let active_lines = (
    $raw
    | lines
    | each { |l| $l | str trim }
    | where { |l| (not ($l | is-empty)) and (not ($l | str starts-with "#")) }
    | str join "\n"
  )
  let has_legacy_silo_budget = ($active_lines =~ '\bLegacySiloBudget\b')
  let has_bounded_peer_timeout_ms = ($active_lines =~ '\bBoundedPeerTimeoutMs\b')
  let has_seeded_lazy_store_roots = ($active_lines =~ '\bSeededLazyStoreRoots\b')
  let has_no_split_mantle_state_dirs = (($active_lines =~ '\bNoSplitMantleStateDirs\b') or ($active_lines =~ '\bassert_no_split_mantle_state_dirs\b'))
  let has_ca_model_assets = ($active_lines =~ '\bCaModelAssets\b')
  let has_assert_host_visible_fuse_mount = ($active_lines =~ '\bassert_host_visible_fuse_mount\b')
  let has_validate_host_visible_fuse_mount = ($active_lines =~ '\bvalidate_host_visible_fuse_mount\b')

  mut missing_baseline_roots = []
  for rn in $BASELINE_CANONICAL_CA_ROOTS {
    if not ($active_lines | str contains $rn) {
      $missing_baseline_roots = ($missing_baseline_roots | append $rn)
    }
  }

  mut missing_roots = []
  for rn in $REQUIRED_CANONICAL_CA_ROOTS {
    if not ($active_lines | str contains $rn) {
      $missing_roots = ($missing_roots | append $rn)
    }
  }

  {
    present: true
    path: $rel
    status: "present"
    typechecked: $typecheck_ok
    typecheck_error: $typecheck_error
    has_legacy_silo_budget: $has_legacy_silo_budget
    has_bounded_peer_timeout_ms: $has_bounded_peer_timeout_ms
    has_seeded_lazy_store_roots: $has_seeded_lazy_store_roots
    has_no_split_mantle_state_dirs: $has_no_split_mantle_state_dirs
    has_ca_model_assets: $has_ca_model_assets
    has_assert_host_visible_fuse_mount: $has_assert_host_visible_fuse_mount
    has_validate_host_visible_fuse_mount: $has_validate_host_visible_fuse_mount
    missing_baseline_canonical_roots: $missing_baseline_roots
    missing_canonical_roots: $missing_roots
  }
}

def inspect_mantle_cli [mantle: record]: nothing -> record {
  if not $mantle.found {
    return {
      executable: false
      version: null
      subcommands: {
        ca_store: false
        ca_store_put_large: false
        ca_store_get_large: false
        ca_store_verify_large: false
        ca_store_unify_blobs: false
        ca_store_sync_dir: false
        tree: false
        hyperstore: false
        receipt: false
        receipt_append: false
        receipt_verify: false
        root: false
        ucan: false
        store: false
      }
      error: $"mantle binary not found at ($mantle.path)"
    }
  }

  let help_res = (^$mantle.path --help | complete)
  if $help_res.exit_code != 0 {
    return {
      executable: false
      version: null
      subcommands: {
        ca_store: false
        ca_store_put_large: false
        ca_store_get_large: false
        ca_store_verify_large: false
        ca_store_unify_blobs: false
        ca_store_sync_dir: false
        tree: false
        hyperstore: false
        receipt: false
        receipt_append: false
        receipt_verify: false
        root: false
        ucan: false
        store: false
      }
      error: $"mantle --help exited ($help_res.exit_code): ($help_res.stderr | str trim)"
    }
  }

  let ver_res = (^$mantle.path --version | complete)
  let version = (if $ver_res.exit_code == 0 { $ver_res.stdout | str trim } else { "unknown" })
  let help_text = $help_res.stdout

  let has_ca_store = (($help_text =~ '(?m)^\s+ca-store\b') or ((^$mantle.path ca-store --help | complete).exit_code == 0))
  let has_tree = (($help_text =~ '(?m)^\s+tree\b') or ((^$mantle.path tree --help | complete).exit_code == 0))
  let has_hyperstore = (($help_text =~ '(?m)^\s+hyperstore\b') or ((^$mantle.path hyperstore --help | complete).exit_code == 0))
  let has_receipt = (($help_text =~ '(?m)^\s+receipt\b') or ((^$mantle.path receipt --help | complete).exit_code == 0))
  let has_root = (($help_text =~ '(?m)^\s+root\b') or ((^$mantle.path root --help | complete).exit_code == 0))
  let has_ucan = (($help_text =~ '(?m)^\s+ucan\b') or ((^$mantle.path ucan --help | complete).exit_code == 0))
  let has_store = ($help_text =~ '(?m)^\s+store\b')

  let ca_store_help = (if $has_ca_store {
    let r = (^$mantle.path ca-store --help | complete)
    if $r.exit_code == 0 { $r.stdout } else { "" }
  } else { "" })
  let has_ca_store_put_large = (if $has_ca_store {
    ($ca_store_help =~ '(?m)^\s+put-large\b') or ((^$mantle.path ca-store put-large --help | complete).exit_code == 0)
  } else { false })
  let has_ca_store_get_large = (if $has_ca_store {
    ($ca_store_help =~ '(?m)^\s+get-large\b') or ((^$mantle.path ca-store get-large --help | complete).exit_code == 0)
  } else { false })
  let has_ca_store_verify_large = (if $has_ca_store {
    ($ca_store_help =~ '(?m)^\s+verify-large\b') or ((^$mantle.path ca-store verify-large --help | complete).exit_code == 0)
  } else { false })
  let has_ca_store_unify_blobs = (if $has_ca_store {
    ($ca_store_help =~ '(?m)^\s+unify-blobs\b') or ((^$mantle.path ca-store unify-blobs --help | complete).exit_code == 0)
  } else { false })
  let has_ca_store_sync_dir = (if $has_ca_store {
    ($ca_store_help =~ '(?m)^\s+sync-dir\b') or ((^$mantle.path ca-store sync-dir --help | complete).exit_code == 0)
  } else { false })

  let receipt_help = (if $has_receipt {
    let r = (^$mantle.path receipt --help | complete)
    if $r.exit_code == 0 { $r.stdout } else { "" }
  } else { "" })
  let has_receipt_append = (($receipt_help =~ '(?m)^\s+append\b') or ((^$mantle.path receipt append --help | complete).exit_code == 0))
  let has_receipt_verify = (($receipt_help =~ '(?m)^\s+verify\b') or ((^$mantle.path receipt verify --help | complete).exit_code == 0))

  {
    executable: true
    version: $version
    subcommands: {
      ca_store: $has_ca_store
      ca_store_put_large: $has_ca_store_put_large
      ca_store_get_large: $has_ca_store_get_large
      ca_store_verify_large: $has_ca_store_verify_large
      ca_store_unify_blobs: $has_ca_store_unify_blobs
      ca_store_sync_dir: $has_ca_store_sync_dir
      tree: $has_tree
      hyperstore: $has_hyperstore
      receipt: $has_receipt
      receipt_append: $has_receipt_append
      receipt_verify: $has_receipt_verify
      root: $has_root
      ucan: $has_ucan
      store: $has_store
    }
    error: null
  }
}

def check_l1_store_overlay [
  mantle: record
  cli: record
  cas_url: string
  peers_check: record
  state_dir: string
  ca_contracts: record
  live: bool
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  let has_cli = $cli.subcommands.ca_store
  let state_dir_exists = ($state_dir | path exists)
  let state_parent = ($state_dir | path dirname)
  let state_root_exists = ($state_parent | path exists)
  let mantle_store_exists = ($DEFAULT_MANTLE_STORE_DIR | path exists)

  if not $cli.executable {
    $errors = ($errors | append ($cli.error | default "mantle binary not executable"))
  }

  if $peers_check.present and (not $peers_check.valid) {
    $errors = ($errors | append $peers_check.violations)
  }

  if $ca_contracts.present {
    if $ca_contracts.typecheck_error != null {
      $errors = ($errors | append $ca_contracts.typecheck_error)
    }
  } else if $strict_contracts {
    $errors = ($errors | append $"missing required OnixOS CA store contracts file ($ca_contracts.path)")
  }

  let cas_health = (probe_cas_health $cas_url)
  mut ca_store_status: any = null
  mut probe_mode = "offline_surface"

  if $live {
    if not $cas_health.healthy {
      $errors = ($errors | append ($cas_health.error | default $"CAS health check failed at ($cas_url)"))
    }
    if not $mantle_store_exists {
      $errors = ($errors | append $"mantle store directory missing for --live L1 check: ($DEFAULT_MANTLE_STORE_DIR)")
    }
    if $has_cli {
      $probe_mode = "live_ca_store_status"
      let res = (^$mantle.path ca-store status --state-dir $state_dir --cas-url $cas_url --json | complete)
      if $res.exit_code != 0 {
        $errors = ($errors | append $"mantle ca-store status failed \(exit ($res.exit_code)\): ($res.stderr | str trim)")
      } else {
        let parsed = (try { $res.stdout | from json } catch { null })
        if $parsed == null {
          $errors = ($errors | append "mantle ca-store status emitted non-JSON output")
        } else {
          $ca_store_status = $parsed
        }
      }
    } else {
      $probe_mode = "live_cas_health_and_state_dir"
      if not $state_dir_exists {
        $errors = ($errors | append $"unified state dir missing for L1 fallback check: ($state_dir)")
      }
    }
  } else {
    if $has_cli {
      $probe_mode = "offline_ca_store_cli"
      let help_r = (^$mantle.path ca-store --help | complete)
      if $help_r.exit_code != 0 {
        $errors = ($errors | append $"mantle ca-store --help failed: ($help_r.stderr | str trim)")
      }
    } else if not $cli.subcommands.store {
      $errors = ($errors | append "mantle binary exposes neither `ca-store` nor `store` subcommand")
    }
  }

  let ok = ($errors | is-empty)
  {
    layer: "L1_store_overlay"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $has_cli
    store_cli_available: $cli.subcommands.store
    mantle_store_dir: $DEFAULT_MANTLE_STORE_DIR
    mantle_store_exists: $mantle_store_exists
    state_dir: $state_dir
    unified_state_dir_exists: $state_dir_exists
    unified_state_root_exists: $state_root_exists
    ca_store_contracts: {
      present: $ca_contracts.present
      path: $ca_contracts.path
      status: $ca_contracts.status
      typechecked: $ca_contracts.typechecked
    }
    cas_health: $cas_health
    peers_manifest: $peers_check
    ca_store_status: $ca_store_status
    errors: $errors
  }
}

def check_l2_tree_snapshots [
  mantle: record
  cli: record
  cas_url: string
  tmp_dir: string
  live: bool
]: nothing -> record {
  mut errors = []
  let has_cli = $cli.subcommands.tree
  let fixture_dir = ($tmp_dir | path join "l2-fixture")
  let sub_dir = ($fixture_dir | path join "sub")
  mkdir $sub_dir

  let alpha_content = "mantle-ca-plane-layer2-deterministic-fixture\n"
  let ncl_content = "{ schema = \"mantle.ca-tree-snapshot.v1\", layer = 2, verified = true }\n"
  $alpha_content | save -f ($fixture_dir | path join "alpha.txt")
  $ncl_content | save -f ($sub_dir | path join "contract.ncl")

  let alpha_digest = (compute_digest $alpha_content)
  let ncl_digest = (compute_digest $ncl_content)
  let fixture_manifest_seed = $"mantle.ca-tree.v1\nalpha.txt:($alpha_digest.digest)\nsub/contract.ncl:($ncl_digest.digest)\n"
  let offline_tree_digest = (compute_digest $fixture_manifest_seed)

  mut tree_uri: any = null
  mut materialize_verified = false
  mut probe_mode = "offline_fixture_digest"

  if $live {
    if not $has_cli {
      $errors = ($errors | append "mantle `tree` subcommand unavailable for --live L2 snapshot/materialize/verify probe")
    } else {
      $probe_mode = "live_tree_roundtrip"
      let snap = (^$mantle.path tree snapshot $fixture_dir --cas-url $cas_url --push --json | complete)
      if $snap.exit_code != 0 {
        $errors = ($errors | append $"mantle tree snapshot --push failed: ($snap.stderr | str trim)")
      } else {
        let doc = (try { $snap.stdout | from json } catch { null })
        let ref_val = (if $doc == null { "" } else {
          $doc.uri? | default ($doc.tree_root? | default ($doc.root_blake3? | default ""))
        })
        if ($ref_val | is-empty) {
          $errors = ($errors | append "mantle tree snapshot --push returned JSON without uri/tree_root/root_blake3")
        } else {
          $tree_uri = $ref_val
          let mat_dir = ($tmp_dir | path join "l2-materialized")
          let mat = (^$mantle.path tree materialize $ref_val $mat_dir --cas-url $cas_url --json | complete)
          if $mat.exit_code != 0 {
            $errors = ($errors | append $"mantle tree materialize failed: ($mat.stderr | str trim)")
          } else {
            let ver = (^$mantle.path tree verify $ref_val $mat_dir --cas-url $cas_url --json | complete)
            if $ver.exit_code != 0 {
              $errors = ($errors | append $"mantle tree verify failed: ($ver.stderr | str trim)")
            } else {
              let mat_alpha = (try { open --raw ($mat_dir | path join "alpha.txt") } catch { "" })
              let mat_ncl = (try { open --raw ($mat_dir | path join "sub" "contract.ncl") } catch { "" })
              if ($mat_alpha != $alpha_content) or ($mat_ncl != $ncl_content) {
                $errors = ($errors | append "materialized L2 tree contents did not match source fixture bit-for-bit")
              } else {
                $materialize_verified = true
              }
            }
          }
        }
      }
    }
  } else {
    if $has_cli {
      $probe_mode = "offline_tree_snapshot"
      let snap = (^$mantle.path tree snapshot $fixture_dir --json | complete)
      if $snap.exit_code != 0 {
        $errors = ($errors | append $"mantle tree snapshot \(offline\) failed: ($snap.stderr | str trim)")
      } else {
        let doc = (try { $snap.stdout | from json } catch { null })
        let ref_val = (if $doc == null { "" } else {
          $doc.uri? | default ($doc.tree_root? | default ($doc.root_blake3? | default ""))
        })
        if ($ref_val | is-empty) {
          $errors = ($errors | append "mantle tree snapshot returned JSON without uri/tree_root/root_blake3")
        } else {
          $tree_uri = $ref_val
        }
      }
    } else if not ($offline_tree_digest.digest =~ $HEX64_RE) {
      $errors = ($errors | append "deterministic offline tree digest was not 64-hex")
    }
  }

  let ok = ($errors | is-empty)
  {
    layer: "L2_tree_snapshots"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $has_cli
    expected_schema: "mantle.ca-tree-snapshot.v1"
    offline_fixture_digest: $offline_tree_digest
    tree_uri: $tree_uri
    materialize_verified: $materialize_verified
    errors: $errors
  }
}

def check_l3_hyperstore [
  mantle: record
  cli: record
  cas_url: string
  tmp_dir: string
  live: bool
]: nothing -> record {
  mut errors = []
  let has_cli = $cli.subcommands.hyperstore
  mut stats_doc: any = null
  mut staging_roundtrip_ok = false
  mut forged_quorum_rejected = false
  mut probe_mode = "offline_contract_schema"

  if $live {
    if not $has_cli {
      $errors = ($errors | append "mantle `hyperstore` subcommand unavailable for --live L3 probe")
    } else {
      $probe_mode = "live_hyperstore_roundtrip_and_quorum_reject"
      let st = (^$mantle.path hyperstore stats --cas-url $cas_url --json | complete)
      if $st.exit_code != 0 {
        $errors = ($errors | append $"mantle hyperstore stats failed: ($st.stderr | str trim)")
      } else {
        $stats_doc = (try { $st.stdout | from json } catch { null })
        if $stats_doc == null {
          $errors = ($errors | append "mantle hyperstore stats emitted non-JSON output")
        }
      }

      let probe_id = (random uuid | str replace -a '-' '' | str substring 0..12)
      let probe_key = $"kiln-ca-ratchet-($probe_id)"
      let payload_in = ($tmp_dir | path join "l3-payload-in.txt")
      let payload_out = ($tmp_dir | path join "l3-payload-out.txt")
      let payload_body = $"hyperstore-staging-probe-($probe_id)\n"
      $payload_body | save -f $payload_in

      let put_r = (^$mantle.path hyperstore put --domain nickel-eval --key $probe_key --file $payload_in --cas-url $cas_url --tier staging --host ratchet-probe --json | complete)
      if $put_r.exit_code != 0 {
        $errors = ($errors | append $"mantle hyperstore put \(staging\) failed: ($put_r.stderr | str trim)")
      } else {
        let get_r = (^$mantle.path hyperstore get --domain nickel-eval --key $probe_key --out $payload_out --cas-url $cas_url --tier staging --json | complete)
        if $get_r.exit_code != 0 {
          $errors = ($errors | append $"mantle hyperstore get \(staging\) failed: ($get_r.stderr | str trim)")
        } else {
          let roundtrip = (try { open --raw $payload_out } catch { "" })
          if $roundtrip != $payload_body {
            $errors = ($errors | append "L3 hyperstore staging get output did not match put payload")
          } else {
            $staging_roundtrip_ok = true
          }
        }

        # Verify quorum promotion fails closed on forged single-host attestation.
        let forged_file = ($tmp_dir | path join "l3-forged-quorum.json")
        let forged_doc = {
          schema: "mantle.hyperstore-quorum-cert.v1"
          quorum_threshold: 2
          distinct_hosts: ["forged-single-host"]
          signatures: [
            {
              host: "forged-single-host"
              verifying_key_hex: ("0" | fill -c '0' -w 64)
              signature_hex: ("0" | fill -c '0' -w 128)
            }
          ]
        }
        $forged_doc | to json --indent 2 | save -f $forged_file
        let prom_r = (^$mantle.path hyperstore promote --domain nickel-eval --key $probe_key --attestations $forged_file --cas-url $cas_url --quorum 2 --json | complete)
        if $prom_r.exit_code == 0 {
          $errors = ($errors | append "SECURITY FAILURE: hyperstore promote accepted forged single-host certificate")
        } else {
          $forged_quorum_rejected = true
        }
      }
    }
  } else {
    if $has_cli {
      $probe_mode = "offline_hyperstore_cli"
      let help_r = (^$mantle.path hyperstore --help | complete)
      if $help_r.exit_code != 0 {
        $errors = ($errors | append $"mantle hyperstore --help failed: ($help_r.stderr | str trim)")
      } else {
        for sub in ["put", "get", "attest", "promote", "stats"] {
          if not ($help_r.stdout | str contains $sub) {
            $errors = ($errors | append $"mantle hyperstore --help missing subcommand '($sub)'")
          }
        }
      }
    }
  }

  let ok = ($errors | is-empty)
  {
    layer: "L3_hyperstore"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $has_cli
    expected_domains: $HYPERSTORE_DOMAINS
    min_quorum_distinct_hosts: 2
    stats: $stats_doc
    staging_roundtrip_ok: $staging_roundtrip_ok
    forged_quorum_rejected: $forged_quorum_rejected
    errors: $errors
  }
}

def check_l4_merkle_receipts [
  mantle: record
  cli: record
  cas_url: string
  tmp_dir: string
  live: bool
]: nothing -> record {
  mut errors = []
  let has_receipt = $cli.subcommands.receipt
  let has_ca_chain_cli = ($cli.subcommands.receipt_append and $cli.subcommands.receipt_verify)
  mut head_digest: any = null
  mut chain_verified = false
  mut probe_mode = "offline_receipt_surface"

  let p1 = ($tmp_dir | path join "l4-receipt-1.json")
  let p2 = ($tmp_dir | path join "l4-receipt-2.json")
  let p1_raw = ({ schema: "kiln.ratchet-probe.v1", step: 1, layer: "L4" } | to json --raw)
  let p2_raw = ({ schema: "kiln.ratchet-probe.v1", step: 2, layer: "L4" } | to json --raw)
  $p1_raw | save -f $p1
  $p2_raw | save -f $p2
  let p1_digest = (compute_digest $p1_raw)

  if $live {
    if not $has_ca_chain_cli {
      $errors = ($errors | append "mantle `receipt append`/`verify` subcommands unavailable for --live L4 Merkle chain probe")
    } else {
      $probe_mode = "live_merkle_chain_append_and_verify"
      let chain_file = ($tmp_dir | path join "l4-chain.json")
      let a1 = (^$mantle.path receipt append --kind ratchet --host ratchet-probe --payload-file $p1 --summary "ca-ratchet-genesis" --chain-file $chain_file --cas-url $cas_url --json | complete)
      if $a1.exit_code != 0 {
        $errors = ($errors | append $"mantle receipt append \(genesis\) failed: ($a1.stderr | str trim)")
      } else {
        let a2 = (^$mantle.path receipt append --kind ratchet --host ratchet-probe --payload-file $p2 --summary "ca-ratchet-link2" --chain-file $chain_file --cas-url $cas_url --json | complete)
        if $a2.exit_code != 0 {
          $errors = ($errors | append $"mantle receipt append \(link2\) failed: ($a2.stderr | str trim)")
        } else {
          let doc2 = (try { $a2.stdout | from json } catch { null })
          let hd = (if $doc2 == null { "" } else {
            $doc2.node_digest? | default ($doc2.head_digest? | default ($doc2.digest? | default ""))
          })
          if not ($hd =~ $HEX64_RE) {
            $errors = ($errors | append $"mantle receipt append returned invalid head digest: '($hd)'")
          } else {
            $head_digest = $hd
            let v = (^$mantle.path receipt verify --head $hd --cas-url $cas_url --json | complete)
            if $v.exit_code != 0 {
              $errors = ($errors | append $"mantle receipt verify failed: ($v.stderr | str trim)")
            } else {
              $chain_verified = true
            }
          }
        }
      }
    }
  } else {
    if not $has_receipt {
      $errors = ($errors | append "mantle binary does not expose `receipt` subcommand")
    }
    if not ($p1_digest.digest =~ $HEX64_RE) {
      $errors = ($errors | append "failed to compute 64-hex payload digest for L4 receipt check")
    }
    if $has_ca_chain_cli {
      $probe_mode = "offline_merkle_receipt_cli"
    }
  }

  let ok = ($errors | is-empty)
  {
    layer: "L4_merkle_receipts"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    receipt_cli_available: $has_receipt
    cli_subcommand_available: $has_ca_chain_cli
    expected_schema: "mantle.ca-receipt-node.v1"
    offline_payload_digest: $p1_digest
    head_digest: $head_digest
    chain_verified: $chain_verified
    errors: $errors
  }
}

def check_l5_ca_roots [
  mantle: record
  cli: record
  cas_url: string
  peers_check: record
  ca_contracts: record
  live: bool
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  let has_cli = $cli.subcommands.root
  mut invalid_root_names = []
  for rn in $CANONICAL_CA_ROOTS {
    if not ($rn =~ $ROOT_NAME_RE) {
      $invalid_root_names = ($invalid_root_names | append $rn)
    }
  }
  if not ($invalid_root_names | is-empty) {
    $errors = ($errors | append $"invalid canonical CA root names: ($invalid_root_names | str join ', ')")
  }

  mut missing_required_roots = []
  for rn in $REQUIRED_CANONICAL_CA_ROOTS {
    if (not ($rn in $CANONICAL_CA_ROOTS)) or (not ($rn =~ $ROOT_NAME_RE)) {
      $missing_required_roots = ($missing_required_roots | append $rn)
    }
  }
  if not ($missing_required_roots | is-empty) {
    $errors = ($errors | append $"missing or invalid required canonical CA root names: ($missing_required_roots | str join ', ')")
  }

  mut pending_contract_roots = []
  if $ca_contracts.present {
    if not ($ca_contracts.missing_baseline_canonical_roots | is-empty) {
      $errors = ($errors | append $"ca-store-contracts.ncl missing baseline canonical roots: ($ca_contracts.missing_baseline_canonical_roots | str join ', ')")
    }
    if not ($ca_contracts.missing_canonical_roots | is-empty) {
      if $strict_contracts or $live or $ca_contracts.has_ca_model_assets {
        $errors = ($errors | append $"ca-store-contracts.ncl missing required 7 canonical roots: ($ca_contracts.missing_canonical_roots | str join ', ')")
      } else {
        $pending_contract_roots = $ca_contracts.missing_canonical_roots
      }
    }
  }

  mut probe_root_name: any = null
  mut observed_generation: any = null
  mut sync_ok = false
  mut canonical_roots_live = {}
  mut probe_mode = "offline_root_contract"

  if $live {
    if not $has_cli {
      $errors = ($errors | append "mantle `root` subcommand unavailable for --live L5 monotonic root probe")
    } else {
      $probe_mode = "live_root_set_get_sync"
      let suffix = (random uuid | str replace -a '-' '' | str substring 0..12)
      let rname = $"ratchet-probe-($suffix)"
      $probe_root_name = $rname
      let root1 = (compute_digest $"l5-gen1-($suffix)" | get digest)
      let root2 = (compute_digest $"l5-gen2-($suffix)" | get digest)

      let s1 = (^$mantle.path root set --name $rname --root $root1 --host ratchet-probe --fence 1 --cas-url $cas_url --json | complete)
      if $s1.exit_code != 0 {
        $errors = ($errors | append $"mantle root set \(gen 1\) failed: ($s1.stderr | str trim)")
      } else {
        let s2 = (^$mantle.path root set --name $rname --root $root2 --host ratchet-probe --fence 2 --cas-url $cas_url --json | complete)
        if $s2.exit_code != 0 {
          $errors = ($errors | append $"mantle root set \(gen 2\) failed: ($s2.stderr | str trim)")
        } else {
          let g = (^$mantle.path root get --name $rname --cas-url $cas_url --json | complete)
          if $g.exit_code != 0 {
            $errors = ($errors | append $"mantle root get failed: ($g.stderr | str trim)")
          } else {
            let gdoc = (try { $g.stdout | from json } catch { null })
            let gen = ($gdoc.generation? | default 0)
            let got_root = ($gdoc.root_blake3? | default "")
            $observed_generation = $gen
            if ($gen != 2) or ($got_root != $root2) {
              $errors = ($errors | append $"L5 root get mismatch: expected gen=2 root=($root2), got gen=($gen) root=($got_root)")
            }
          }

          let sy = (^$mantle.path root sync --name $rname --cas-url $cas_url --json | complete)
          if $sy.exit_code != 0 {
            $errors = ($errors | append $"mantle root sync failed: ($sy.stderr | str trim)")
          } else {
            $sync_ok = true
          }
        }
      }

      for rn in $REQUIRED_CANONICAL_CA_ROOTS {
        let cg = (^$mantle.path root get --name $rn --cas-url $cas_url --json | complete)
        if $cg.exit_code == 0 {
          let cdoc = (try { $cg.stdout | from json } catch { null })
          $canonical_roots_live = ($canonical_roots_live | insert $rn {
            present: true
            generation: ($cdoc.generation? | default null)
            root_blake3: ($cdoc.root_blake3? | default null)
          })
        } else {
          $canonical_roots_live = ($canonical_roots_live | insert $rn {
            present: false
            generation: null
            root_blake3: null
          })
        }
      }
    }
  } else {
    if $has_cli {
      $probe_mode = "offline_root_cli"
      let help_r = (^$mantle.path root --help | complete)
      if $help_r.exit_code != 0 {
        $errors = ($errors | append $"mantle root --help failed: ($help_r.stderr | str trim)")
      } else {
        for sub in ["set", "get", "sync"] {
          if not ($help_r.stdout | str contains $sub) {
            $errors = ($errors | append $"mantle root --help missing subcommand '($sub)'")
          }
        }
      }
    }
  }

  let ok = ($errors | is-empty)
  {
    layer: "L5_ca_roots"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $has_cli
    expected_schema: "mantle.ca-root-pointer.v1"
    required_canonical_roots: $REQUIRED_CANONICAL_CA_ROOTS
    required_canonical_roots_count: ($REQUIRED_CANONICAL_CA_ROOTS | length)
    canonical_roots_count: ($CANONICAL_CA_ROOTS | length)
    canonical_roots_contract_ok: (($missing_required_roots | is-empty) and ($ca_contracts.missing_canonical_roots | is-empty))
    canonical_roots_pending_merge: $pending_contract_roots
    canonical_roots_live: $canonical_roots_live
    peers_ready: $peers_check.valid
    probe_root_name: $probe_root_name
    observed_generation: $observed_generation
    sync_ok: $sync_ok
    errors: $errors
  }
}

def scan_inventory_for_clan_vars [file_path: string, display_name: string]: nothing -> list<record> {
  let raw = (open --raw $file_path)
  mut hits = []
  for row in ($raw | lines | enumerate) {
    let trimmed = ($row.item | str trim)
    if ($trimmed | str starts-with "#") {
      continue
    }
    let hit_raw_secrets = ($trimmed =~ '/run/secrets/')
    let hit_clan_vars = ($trimmed =~ 'clan\.core\.vars|secrets_layout\s*=\s*''clan_vars')
    let hit_artifact_creds = ($trimmed =~ 'credentials_mode\s*=\s*''artifact')
    if $hit_raw_secrets or $hit_clan_vars or $hit_artifact_creds {
      $hits = ($hits | append {
        inventory: $display_name
        line: ($row.index + 1)
        text: $trimmed
      })
    }
  }
  $hits
}

def scan_inventory_for_legacy_silos [file_path: string, display_name: string]: nothing -> list<record> {
  let raw = (open --raw $file_path)
  mut hits = []
  for row in ($raw | lines | enumerate) {
    let trimmed = ($row.item | str trim)
    if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
      continue
    }
    for silo in $LEGACY_STATEFUL_SILOS {
      let re_service = ('service\s*=\s*"' + $silo + '"')
      let re_import = ('instances/' + $silo + '\.ncl')
      let re_roles = ('(?:^|[^a-zA-Z0-9_-])' + $silo + '\.roles\.')
      if ($trimmed =~ $re_service) or ($trimmed =~ $re_import) or ($trimmed =~ $re_roles) {
        $hits = ($hits | append {
          inventory: $display_name
          silo: $silo
          line: ($row.index + 1)
          text: $trimmed
        })
      }
    }
  }
  $hits
}

def inventory_wires_service [
  file_path: string
  service_name: string
  sibling_instances_path: string
]: nothing -> bool {
  let re_service = ('service\s*=\s*"' + $service_name + '"')
  let re_import = ('instances/' + $service_name + '\.ncl')
  let raw = (open --raw $file_path)
  mut imports_sibling = false
  for row in ($raw | lines) {
    let trimmed = ($row | str trim)
    if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
      continue
    }
    if ($trimmed =~ $re_service) or ($trimmed =~ $re_import) {
      return true
    }
    if ($trimmed =~ 'import\s+"instances\.ncl"') {
      $imports_sibling = true
    }
  }
  if $imports_sibling and (not ($sibling_instances_path | is-empty)) and ($sibling_instances_path | path exists) {
    let sib_raw = (open --raw $sibling_instances_path)
    for row in ($sib_raw | lines) {
      let trimmed = ($row | str trim)
      if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
        continue
      }
      if ($trimmed =~ $re_service) or ($trimmed =~ $re_import) {
        return true
      }
    }
  }
  false
}

def check_l6_ucan_vault [
  mantle: record
  cli: record
  cas_url: string
  onix_core_dir: string
  tmp_dir: string
  ucan_token: record
  nickel: record
  live: bool
  require_ucan: bool
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  let has_cli = $cli.subcommands.ucan
  mut ucan_roundtrip_ok = false
  mut scope_rejection_ok = false
  mut expiry_rejection_ok = false
  mut probe_mode = "offline_ucan_and_onixos_contracts"

  if $ucan_token.explicit and (not $ucan_token.present) {
    $errors = ($errors | append $"explicit --ucan-token-file does not exist: ($ucan_token.path)")
  }

  # 1. UCAN mint / verify / scope & expiry rejection probe (runs whenever `mantle ucan` exists, required in --live)
  if $has_cli {
    $probe_mode = (if $live { "live_ucan_and_onixos_contracts" } else { "offline_ucan_roundtrip_and_onixos_contracts" })
    let ucan_dir = ($tmp_dir | path join "l6-ucan")
    mkdir $ucan_dir
    let kg = (^$mantle.path ucan keygen --out-dir $ucan_dir --json | complete)
    if $kg.exit_code != 0 {
      $errors = ($errors | append $"mantle ucan keygen failed: ($kg.stderr | str trim)")
    } else {
      let sk = ($ucan_dir | path join "ucan-signing.key")
      let vk = ($ucan_dir | path join "ucan-verifying.pub")
      let mint = (^$mantle.path ucan mint --signing-key $sk --audience ratchet-probe --cap cas:put --ttl-secs 300 --resource "/v1/cas/" --json | complete)
      if $mint.exit_code != 0 {
        $errors = ($errors | append $"mantle ucan mint failed: ($mint.stderr | str trim)")
      } else {
        let mdoc = (try { $mint.stdout | from json } catch { null })
        let token = ($mdoc.token? | default "")
        if ($token | is-empty) {
          $errors = ($errors | append "mantle ucan mint returned JSON without `token`")
        } else {
          let ver_ok = (^$mantle.path ucan verify --token $token --verifying-key $vk --required-cap cas:put --resource "/v1/cas/objects/probe" --json | complete)
          if $ver_ok.exit_code != 0 {
            $errors = ($errors | append $"mantle ucan verify \(valid token\) failed: ($ver_ok.stderr | str trim)")
          } else {
            $ucan_roundtrip_ok = true
          }

          # Verify insufficient capability scope is rejected fail-closed.
          let bad_cap = (^$mantle.path ucan verify --token $token --verifying-key $vk --required-cap root:set --resource "/v1/cas/objects/probe" --json | complete)
          # Verify out-of-prefix resource scope is rejected fail-closed.
          let bad_res = (^$mantle.path ucan verify --token $token --verifying-key $vk --required-cap cas:put --resource "/v1/admin/secret" --json | complete)
          if ($bad_cap.exit_code == 0) or ($bad_res.exit_code == 0) {
            $errors = ($errors | append "SECURITY FAILURE: mantle ucan verify accepted insufficient capability or resource scope")
          } else {
            $scope_rejection_ok = true
          }

          # Verify zero-TTL / expired token is rejected fail-closed.
          let exp_mint = (^$mantle.path ucan mint --signing-key $sk --audience ratchet-probe --cap cas:put --ttl-secs 0 --resource "/v1/cas/" --json | complete)
          if $exp_mint.exit_code != 0 {
            $expiry_rejection_ok = true
          } else {
            let edoc = (try { $exp_mint.stdout | from json } catch { null })
            let etok = ($edoc.token? | default "")
            if ($etok | is-empty) {
              $expiry_rejection_ok = true
            } else {
              let exp_ver = (^$mantle.path ucan verify --token $etok --verifying-key $vk --required-cap cas:put --resource "/v1/cas/objects/probe" --json | complete)
              if $exp_ver.exit_code == 0 {
                $errors = ($errors | append "SECURITY FAILURE: mantle ucan verify accepted zero-TTL expired token")
              } else {
                $expiry_rejection_ok = true
              }
            }
          }
        }
      }
    }
  } else if $live {
    $errors = ($errors | append "mantle `ucan` subcommand unavailable for --live L6 UCAN probe")
  }

  # 2. Optional live unauthenticated PUT -> 401 Unauthorized gate (--require-ucan).
  let unauth_put_probe = (if $require_ucan {
    let p = (probe_cas_unauth_put_rejected $cas_url)
    if not $p.rejected_401 {
      $errors = ($errors | append $"SECURITY FAILURE: ($p.error | default 'unauthenticated CAS PUT was not rejected with HTTP 401')")
    }
    $p
  } else {
    {
      probed: false
      required: false
      url: null
      http_status: null
      rejected_401: null
      error: null
    }
  })

  # 3. OnixOS zero Clan vars/ check on aspen2 + aspen3 inventories & CA-plane/vault contract presence.
  let onix_exists = ($onix_core_dir | path exists)
  mut clan_vars_violations = []
  mut inventories_checked = {}
  mut contracts_checked = {}

  if not $onix_exists {
    $errors = ($errors | append $"onix-core directory does not exist: ($onix_core_dir)")
  } else {
    let inv_targets = [
      { host: "aspen2", rel: "onixos/host/inventory.ncl" }
      { host: "aspen3", rel: "onixos/host/aspen3-inventory.ncl" }
    ]
    for t in $inv_targets {
      let full = ($onix_core_dir | path join $t.rel)
      if ($full | path exists) {
        let hits = (scan_inventory_for_clan_vars $full $t.rel)
        $clan_vars_violations = ($clan_vars_violations | append $hits)
        $inventories_checked = ($inventories_checked | insert $t.host {
          present: true
          path: $t.rel
          clan_vars_violations: ($hits | length)
        })
      } else {
        if $strict_contracts or $live {
          $errors = ($errors | append $"missing OnixOS inventory ($t.rel) in ($onix_core_dir)")
        }
        $inventories_checked = ($inventories_checked | insert $t.host {
          present: false
          path: $t.rel
          status: "pending_merge"
          clan_vars_violations: 0
        })
      }
    }

    if not ($clan_vars_violations | is-empty) {
      $errors = ($errors | append $"found ($clan_vars_violations | length) forbidden Clan vars/ or /run/secrets/ references in aspen2/aspen3 inventories")
    }

    let contract_targets = [
      { name: "mantle-ca-plane", rel: "onixos/services/mantle-ca-plane.ncl" }
      { name: "aspen-vault", rel: "onixos/services/aspen-vault.ncl" }
      { name: "onix-creds-agent", rel: "onixos/services/onix-creds-agent.ncl" }
    ]
    for c in $contract_targets {
      let full = ($onix_core_dir | path join $c.rel)
      if ($full | path exists) {
        let typecheck_ok = (if $nickel.found {
          let tc = (^$nickel.path typecheck $full | complete)
          if $tc.exit_code != 0 {
            $errors = ($errors | append $"nickel typecheck failed for ($c.rel): ($tc.stderr | str trim)")
            false
          } else {
            true
          }
        } else {
          null
        })
        $contracts_checked = ($contracts_checked | insert $c.name {
          present: true
          path: $c.rel
          typechecked: $typecheck_ok
        })
      } else {
        if $strict_contracts or $live {
          $errors = ($errors | append $"missing required OnixOS CA/Vault contract ($c.rel) in ($onix_core_dir)")
        }
        $contracts_checked = ($contracts_checked | insert $c.name {
          present: false
          path: $c.rel
          status: "pending_merge"
          typechecked: null
        })
      }
    }
  }

  let ok = ($errors | is-empty)
  {
    layer: "L6_ucan_vault"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $has_cli
    expected_schema: "mantle.ucan.v1"
    ucan_token_file: $ucan_token.path
    ucan_token_file_present: $ucan_token.present
    ucan_token_file_source: $ucan_token.source
    require_ucan: $require_ucan
    unauth_put_probe: $unauth_put_probe
    ucan_roundtrip_ok: $ucan_roundtrip_ok
    ucan_scope_rejection_ok: $scope_rejection_ok
    ucan_expiry_rejection_ok: $expiry_rejection_ok
    onix_core_dir: $onix_core_dir
    zero_clan_vars_enforced: ($clan_vars_violations | is-empty)
    clan_vars_violations: $clan_vars_violations
    inventories: $inventories_checked
    contracts: $contracts_checked
    errors: $errors
  }
}

def check_l7_app_silo_budget [
  onix_core_dir: string
  ca_contracts: record
  nickel: record
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  let onix_exists = ($onix_core_dir | path exists)
  mut mac_pro_hits = []
  mut mac_pro_info: record = {
    present: false
    path: "onixos/host/britton-mac-pro-inventory.ncl"
    status: "pending_merge"
    legacy_silo_count: 0
    violations: []
  }

  if not $onix_exists {
    $errors = ($errors | append $"onix-core directory does not exist: ($onix_core_dir)")
  } else {
    if $ca_contracts.present {
      if $ca_contracts.typecheck_error != null {
        $errors = ($errors | append $ca_contracts.typecheck_error)
      }
      if not $ca_contracts.has_legacy_silo_budget {
        $errors = ($errors | append $"($ca_contracts.path) is missing required compile-time `LegacySiloBudget` contract")
      }
    } else if $strict_contracts {
      $errors = ($errors | append $"missing required compile-time contract ($ca_contracts.path) \(`LegacySiloBudget`\) in ($onix_core_dir)")
    }

    let mac_pro_rel = "onixos/host/britton-mac-pro-inventory.ncl"
    let mac_pro_full = ($onix_core_dir | path join $mac_pro_rel)
    if ($mac_pro_full | path exists) {
      $mac_pro_hits = (scan_inventory_for_legacy_silos $mac_pro_full $mac_pro_rel)
      if not ($mac_pro_hits | is-empty) {
        let found_silos = ($mac_pro_hits | get silo | uniq | str join ", ")
        $errors = ($errors | append $"britton-mac-pro-inventory.ncl violates 0 legacy stateful silo budget \(found ($mac_pro_hits | length) ref\(s\): ($found_silos)\)")
      }
      $mac_pro_info = {
        present: true
        path: $mac_pro_rel
        status: (if ($mac_pro_hits | is-empty) { "clean_zero_silos" } else { "budget_exceeded" })
        legacy_silo_count: ($mac_pro_hits | length)
        violations: $mac_pro_hits
      }
    } else if $strict_contracts {
      $errors = ($errors | append $"missing required host inventory ($mac_pro_rel) in ($onix_core_dir)")
    }
  }

  let probe_mode = (if $strict_contracts { "strict_app_silo_budget" } else { "contracts_app_silo_budget" })
  let ok = ($errors | is-empty)
  {
    layer: "L7_app_silo_budget"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $nickel.found
    onix_core_dir: $onix_core_dir
    strict_contracts: $strict_contracts
    monitored_legacy_silos: $LEGACY_STATEFUL_SILOS
    ca_store_contracts: {
      present: $ca_contracts.present
      path: $ca_contracts.path
      status: $ca_contracts.status
      typechecked: $ca_contracts.typechecked
      has_legacy_silo_budget: $ca_contracts.has_legacy_silo_budget
    }
    britton_mac_pro: $mac_pro_info
    mac_pro_legacy_silo_count: ($mac_pro_hits | length)
    mac_pro_legacy_silo_budget: 0
    errors: $errors
  }
}

def check_l8_fleet_5host_convergence [
  onix_core_dir: string
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  let onix_exists = ($onix_core_dir | path exists)
  mut hosts_checked = {}
  mut all_clan_hits = []
  mut hosts_present = 0
  mut hosts_converged = 0

  if not $onix_exists {
    $errors = ($errors | append $"onix-core directory does not exist: ($onix_core_dir)")
  } else {
    let sibling_instances = ($onix_core_dir | path join "onixos/host/instances.ncl")
    for t in $FLEET_5HOST_INVENTORIES {
      let full = ($onix_core_dir | path join $t.rel)
      if ($full | path exists) {
        $hosts_present = ($hosts_present + 1)
        let clan_hits = (scan_inventory_for_clan_vars $full $t.rel)
        $all_clan_hits = ($all_clan_hits | append $clan_hits)
        let sib = (if $t.host == "aspen2" { $sibling_instances } else { "" })
        let ca_plane_wired = (inventory_wires_service $full "mantle-ca-plane" $sib)
        let fleet_wired = (inventory_wires_service $full "mantle-fleet" $sib)
        let scheduler_wired = (inventory_wires_service $full "mantle-ratchet-scheduler" $sib)
        let converged = (($clan_hits | is-empty) and $ca_plane_wired)
        if $converged {
          $hosts_converged = ($hosts_converged + 1)
        }
        if not ($clan_hits | is-empty) {
          $errors = ($errors | append $"host ($t.host) inventory ($t.rel) has ($clan_hits | length) forbidden Clan vars/ reference\(s\)")
        }
        if not $ca_plane_wired {
          if $strict_contracts {
            $errors = ($errors | append $"host ($t.host) inventory ($t.rel) missing required `mantle-ca-plane` wiring")
          }
        }
        let host_status = (if $converged {
          "converged"
        } else if not ($clan_hits | is-empty) {
          "clan_vars_violation"
        } else if $strict_contracts {
          "missing_mantle_ca_plane"
        } else {
          "pending_merge"
        })
        $hosts_checked = ($hosts_checked | insert $t.host {
          present: true
          path: $t.rel
          status: $host_status
          clan_vars_violations: ($clan_hits | length)
          mantle_ca_plane_wired: $ca_plane_wired
          mantle_fleet_wired: $fleet_wired
          mantle_ratchet_scheduler_wired: $scheduler_wired
          converged: $converged
        })
      } else {
        if $strict_contracts {
          $errors = ($errors | append $"missing required fleet host inventory ($t.rel) for ($t.host) in ($onix_core_dir)")
        }
        $hosts_checked = ($hosts_checked | insert $t.host {
          present: false
          path: $t.rel
          status: "pending_merge"
          clan_vars_violations: 0
          mantle_ca_plane_wired: false
          mantle_fleet_wired: false
          mantle_ratchet_scheduler_wired: false
          converged: false
        })
      }
    }
  }

  let probe_mode = (if $strict_contracts { "strict_5host_convergence" } else { "pending_merge_tolerant_5host_convergence" })
  let ok = ($errors | is-empty)
  {
    layer: "L8_fleet_5host_convergence"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: true
    onix_core_dir: $onix_core_dir
    strict_contracts: $strict_contracts
    hosts_total: ($FLEET_5HOST_INVENTORIES | length)
    hosts_present: $hosts_present
    hosts_converged: $hosts_converged
    zero_clan_vars_enforced: ($all_clan_hits | is-empty)
    clan_vars_violations: $all_clan_hits
    hosts: $hosts_checked
    errors: $errors
  }
}

def scan_production_split_state_dirs [file_path: string, display_name: string]: nothing -> list<record> {
  let raw = (open --raw $file_path)
  let is_ncl = ($file_path | str ends-with ".ncl")
  mut hits = []
  let split_re = '(/var/lib/kiln-mantle/(?:rust-cache-state|mantle-store-state|eval-daemon-state)|/(?:rust-cache-state|mantle-store-state|eval-daemon-state)\b|/var/lib/mantle-nix\b|/root/\.local/state/onix\b)'
  for row in ($raw | lines | enumerate) {
    let line = $row.item
    let trimmed = ($line | str trim)
    if $is_ncl and ($line =~ '^\s*tests\s*(\||=)') {
      break
    }
    if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
      continue
    }
    # Ignore compile-time contract rejection error strings explaining forbidden legacy paths.
    if $is_ncl and (($trimmed =~ "^'Error\\s*\\{") or ($trimmed =~ 'rejects legacy')) {
      continue
    }
    if ($trimmed =~ $split_re) {
      $hits = ($hits | append {
        file: $display_name
        line: ($row.index + 1)
        text: $trimmed
      })
    }
  }
  $hits
}

def inspect_systemd_peer_timeout [env_file: string]: nothing -> record {
  if not ($env_file | path exists) {
    return {
      present: false
      path: $env_file
      peer_timeout_ms: null
      bounded_ok: null
      has_split_dir_ref: false
      error: null
    }
  }
  let raw = (try { open --raw $env_file } catch { "" })
  mut timeout_val: any = null
  mut has_split = false
  mut parse_err: any = null
  for line in ($raw | lines) {
    let trimmed = ($line | str trim)
    if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
      continue
    }
    if ($trimmed =~ 'rust-cache-state|mantle-store-state|eval-daemon-state|/var/lib/mantle-nix|/root/\.local/state/onix') {
      $has_split = true
    }
    if ($trimmed | str starts-with "MANTLE_CAS_PEER_TIMEOUT_MS=") {
      let val_str = ($trimmed | str replace "MANTLE_CAS_PEER_TIMEOUT_MS=" "" | str trim | str trim --char '"' | str trim --char "'")
      if ($val_str =~ '^[0-9]+$') {
        $timeout_val = ($val_str | into int)
      } else {
        $parse_err = $"invalid MANTLE_CAS_PEER_TIMEOUT_MS value '($val_str)' in ($env_file)"
      }
    }
  }
  let bounded_ok = (if $timeout_val == null {
    null
  } else {
    ($timeout_val >= 100) and ($timeout_val <= $MAX_PEER_TIMEOUT_MS)
  })
  {
    present: true
    path: $env_file
    peer_timeout_ms: $timeout_val
    bounded_ok: $bounded_ok
    has_split_dir_ref: $has_split
    error: $parse_err
  }
}

def inspect_mantle_snix_unify [mantle_repo_dir: string]: nothing -> record {
  let rel = "crates/crunch-store/src/distributed_ca_store.rs"
  if ($mantle_repo_dir | is-empty) or (not ($mantle_repo_dir | path exists)) {
    return {
      repo_present: false
      path: $rel
      has_is_snix_encoded_blob_rel_path: null
      has_blobs_b3: null
      has_chunks_b3: null
      ok: null
    }
  }
  let full = ($mantle_repo_dir | path join $rel)
  if not ($full | path exists) {
    return {
      repo_present: true
      path: $rel
      has_is_snix_encoded_blob_rel_path: false
      has_blobs_b3: false
      has_chunks_b3: false
      ok: false
    }
  }
  let raw = (open --raw $full)
  let has_fn = ($raw =~ '\bis_snix_encoded_blob_rel_path\b')
  let has_blobs_b3 = ($raw | str contains '"blobs/b3/"')
  let has_chunks_b3 = ($raw | str contains '"chunks/b3/"')
  {
    repo_present: true
    path: $rel
    has_is_snix_encoded_blob_rel_path: $has_fn
    has_blobs_b3: $has_blobs_b3
    has_chunks_b3: $has_chunks_b3
    ok: ($has_fn and $has_blobs_b3 and $has_chunks_b3)
  }
}

def check_l9_unified_cas_blobs [
  mantle: record
  cli: record
  onix_core_dir: string
  mantle_repo_dir: string
  ca_contracts: record
  state_dir: string
  cas_dir: string
  live: bool
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  mut pending_items = []
  let has_unify_cli = $cli.subcommands.ca_store_unify_blobs
  let onix_exists = ($onix_core_dir | path exists)
  let enforce_static = ($strict_contracts or $live or $ca_contracts.has_no_split_mantle_state_dirs)

  mut split_hits = []
  mut scanned_files = {}

  if not $onix_exists {
    $errors = ($errors | append $"onix-core directory does not exist: ($onix_core_dir)")
  } else {
    if $ca_contracts.present {
      if not $ca_contracts.has_no_split_mantle_state_dirs {
        if $strict_contracts or $live {
          $errors = ($errors | append $"($ca_contracts.path) missing required `NoSplitMantleStateDirs` / `assert_no_split_mantle_state_dirs` contract")
        } else {
          $pending_items = ($pending_items | append "ca-store-contracts.ncl:NoSplitMantleStateDirs")
        }
      }
      if not $ca_contracts.has_bounded_peer_timeout_ms {
        if $strict_contracts or $live {
          $errors = ($errors | append $"($ca_contracts.path) missing required `BoundedPeerTimeoutMs` contract")
        } else {
          $pending_items = ($pending_items | append "ca-store-contracts.ncl:BoundedPeerTimeoutMs")
        }
      }
    } else if $strict_contracts or $live {
      $errors = ($errors | append $"missing required OnixOS contracts file ($ca_contracts.path)")
    } else {
      $pending_items = ($pending_items | append "ca-store-contracts.ncl:pending_merge")
    }

    let prod_targets = [
      { key: "mantle_fleet", rel: "onixos/services/mantle-fleet.ncl" }
      { key: "mantle_ca_plane", rel: "onixos/services/mantle-ca-plane.ncl" }
      { key: "relocate_tool", rel: "onixos/tools/relocate-to-mantle-store.nu" }
    ]
    for t in $prod_targets {
      let full = ($onix_core_dir | path join $t.rel)
      if ($full | path exists) {
        let hits = (scan_production_split_state_dirs $full $t.rel)
        $split_hits = ($split_hits | append $hits)
        $scanned_files = ($scanned_files | insert $t.key {
          present: true
          path: $t.rel
          split_state_dir_refs: ($hits | length)
        })
      } else {
        if $strict_contracts or $live {
          $errors = ($errors | append $"missing OnixOS production file ($t.rel) in ($onix_core_dir)")
        }
        $scanned_files = ($scanned_files | insert $t.key {
          present: false
          path: $t.rel
          status: "pending_merge"
          split_state_dir_refs: 0
        })
      }
    }

    if not ($split_hits | is-empty) {
      if $enforce_static {
        $errors = ($errors | append $"found ($split_hits | length) forbidden split Mantle state dir reference\(s\) in production OnixOS files")
      } else {
        $pending_items = ($pending_items | append $"split_state_dir_refs:($split_hits | length)")
      }
    }
  }

  let snix_unify = (inspect_mantle_snix_unify $mantle_repo_dir)
  if $snix_unify.repo_present and ($snix_unify.ok != true) {
    if $strict_contracts or $live {
      $errors = ($errors | append $"mantle repo ($snix_unify.path) missing required Snix blob unification helper `is_snix_encoded_blob_rel_path` \(`blobs/b3/` & `chunks/b3/`\)")
    } else {
      $pending_items = ($pending_items | append "mantle-repo:is_snix_encoded_blob_rel_path")
    }
  }

  let env_check = (inspect_systemd_peer_timeout $DEFAULT_SYSTEMD_CA_ENV_FILE)
  mut unify_report: any = null
  mut unify_zero_double_storage: any = null
  mut probe_mode = (if $live {
    "live_unify_blobs_and_bounded_timeout"
  } else if ($pending_items | is-empty) {
    "static_unified_cas_contracts"
  } else {
    "pending_merge_static_unified_cas"
  })

  if $live {
    if not $has_unify_cli {
      $errors = ($errors | append "mantle `ca-store unify-blobs` subcommand unavailable for --live L9 probe")
    } else {
      let help_r = (^$mantle.path ca-store unify-blobs --help | complete)
      if $help_r.exit_code != 0 {
        $errors = ($errors | append $"mantle ca-store unify-blobs --help failed: ($help_r.stderr | str trim)")
      } else {
        let ur = (^$mantle.path ca-store unify-blobs --state-dir $state_dir --cas-dir $cas_dir --json | complete)
        if $ur.exit_code != 0 {
          $errors = ($errors | append $"mantle ca-store unify-blobs failed \(exit ($ur.exit_code)\): ($ur.stderr | str trim)")
        } else {
          let parsed = (try { $ur.stdout | from json } catch { null })
          if $parsed == null {
            $errors = ($errors | append "mantle ca-store unify-blobs emitted non-JSON output")
          } else {
            $unify_report = $parsed
            let zds = (($parsed.zero_double_storage? | default false) == true)
            $unify_zero_double_storage = $zds
            if not $zds {
              $errors = ($errors | append $"mantle ca-store unify-blobs reported zero_double_storage=($parsed.zero_double_storage? | default 'null'), expected true")
            }
          }
        }
      }
    }

    if $env_check.present {
      if $env_check.error != null {
        $errors = ($errors | append $env_check.error)
      }
      if $env_check.has_split_dir_ref {
        $errors = ($errors | append $"($env_check.path) references forbidden split Mantle state dir")
      }
      if ($env_check.peer_timeout_ms != null) and ($env_check.bounded_ok == false) {
        $errors = ($errors | append $"MANTLE_CAS_PEER_TIMEOUT_MS=($env_check.peer_timeout_ms) in ($env_check.path) exceeds bounded limit 100..=($MAX_PEER_TIMEOUT_MS)")
      }
    }
  }

  let ok = ($errors | is-empty)
  {
    layer: "L9_unified_cas_blobs"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $has_unify_cli
    onix_core_dir: $onix_core_dir
    mantle_repo_dir: (if ($mantle_repo_dir | is-empty) { null } else { $mantle_repo_dir })
    strict_contracts: $strict_contracts
    forbidden_split_state_dirs: $FORBIDDEN_SPLIT_STATE_DIRS
    contracts: {
      present: $ca_contracts.present
      has_no_split_mantle_state_dirs: $ca_contracts.has_no_split_mantle_state_dirs
      has_bounded_peer_timeout_ms: $ca_contracts.has_bounded_peer_timeout_ms
    }
    mantle_snix_unify: $snix_unify
    scanned_files: $scanned_files
    zero_split_state_dir_refs: ($split_hits | is-empty)
    split_state_dir_violations: $split_hits
    pending_items: $pending_items
    systemd_peer_timeout: $env_check
    unify_zero_double_storage: $unify_zero_double_storage
    unify_blobs_report: $unify_report
    errors: $errors
  }
}

def extract_chunked_manifest_digest [doc: any]: nothing -> string {
  if $doc == null {
    return ""
  }
  let candidates = [
    ($doc.manifest_digest? | default "")
    ($doc.manifest_blake3? | default "")
    ($doc.digest? | default "")
    ($doc.root_blake3? | default "")
  ]
  for c in $candidates {
    if ($c =~ $HEX64_RE) {
      return $c
    }
  }
  ""
}

def make_deterministic_5mib_blob [dest_path: string]: nothing -> record {
  let seeds = [
    "kiln-ca-ratchet-l10-chunk0-slice0-5mib-deterministic-blob-seed0\n"
    "kiln-ca-ratchet-l10-chunk0-slice1-5mib-deterministic-blob-seed1\n"
    "kiln-ca-ratchet-l10-chunk0-slice2-5mib-deterministic-blob-seed2\n"
    "kiln-ca-ratchet-l10-chunk0-slice3-5mib-deterministic-blob-seed3\n"
    "kiln-ca-ratchet-l10-chunk1-slice4-5mib-deterministic-blob-seed4\n"
  ]
  mut slices = []
  for s in $seeds {
    mut blk = $s
    for _ in 0..<14 {
      $blk = ($blk + $blk)
    }
    $slices = ($slices | append $blk)
  }
  let full_blob = ($slices | str join "")
  $full_blob | save -f $dest_path
  let sz = (try { ls $dest_path | first | get size | into int } catch { 0 })
  let dig = (compute_file_digest $dest_path)
  {
    path: $dest_path
    bytes: $sz
    algorithm: $dig.algorithm
    digest: $dig.digest
  }
}

def check_l10_chunked_model_assets [
  mantle: record
  cli: record
  cas_url: string
  kiln_repo_root: string
  onix_core_dir: string
  ca_contracts: record
  ucan_token: record
  tmp_dir: string
  live: bool
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  mut pending_items = []
  let has_put_large = $cli.subcommands.ca_store_put_large
  let has_get_large = $cli.subcommands.ca_store_get_large
  let has_verify_large = $cli.subcommands.ca_store_verify_large
  let has_sync_dir = $cli.subcommands.ca_store_sync_dir
  let all_large_cli = ($has_put_large and $has_get_large and $has_verify_large and $has_sync_dir)

  # 1. CaModelAssets contract in onix-core
  if $ca_contracts.present {
    if not $ca_contracts.has_ca_model_assets {
      if $strict_contracts or $live {
        $errors = ($errors | append $"($ca_contracts.path) missing required `CaModelAssets` contract")
      } else {
        $pending_items = ($pending_items | append "ca-store-contracts.ncl:CaModelAssets")
      }
    }
  } else if $strict_contracts or $live {
    $errors = ($errors | append $"missing required OnixOS contracts file ($ca_contracts.path)")
  } else {
    $pending_items = ($pending_items | append "ca-store-contracts.ncl:pending_merge")
  }

  # 2. Local scripts/vein_cas_sync.nu presence & nu --ide-check validity (always strict)
  let vein_sync_rel = "scripts/vein_cas_sync.nu"
  let vein_sync_path = ($kiln_repo_root | path join $vein_sync_rel)
  let vein_sync_exists = ($vein_sync_path | path exists)
  mut vein_sync_ide_ok = false
  mut vein_sync_diag_count = 0

  if not $vein_sync_exists {
    $errors = ($errors | append $"missing required script ($vein_sync_rel) at ($vein_sync_path)")
  } else {
    let ide_res = (^nu --ide-check 50 $vein_sync_path | complete)
    let diag_lines = (
      $ide_res.stdout
      | lines
      | where { |l| $l | str contains '"type":"diagnostic"' }
    )
    $vein_sync_diag_count = ($diag_lines | length)
    if ($ide_res.exit_code != 0) or ($vein_sync_diag_count > 0) {
      $errors = ($errors | append $"nu --ide-check failed for ($vein_sync_rel) \(exit=($ide_res.exit_code), diagnostics=($vein_sync_diag_count)\)")
    } else {
      $vein_sync_ide_ok = true
    }
  }

  # 3. Large-blob CLI surface & live 5 MiB multi-chunk round-trip + vein_cas_sync status probe
  mut mantle_cli_status = (if $all_large_cli { "upgraded" } else { "pre_upgrade" })
  mut roundtrip_5mib: record = {
    executed: false
    bytes: null
    expected_digest: null
    manifest_digest: null
    verify_ok: false
    get_ok: false
    byte_for_byte_equal: false
  }
  mut vein_sync_status: any = null

  if $live {
    if not $all_large_cli {
      $errors = ($errors | append $"mantle binary missing required large-blob CLI subcommands for --live L10 probe \(put-large=($has_put_large), get-large=($has_get_large), verify-large=($has_verify_large), sync-dir=($has_sync_dir)\)")
    } else {
      let blob_in = ($tmp_dir | path join "l10-5mib-in.bin")
      let blob_out = ($tmp_dir | path join "l10-5mib-out.bin")
      let blob_info = (make_deterministic_5mib_blob $blob_in)

      mut manifest_dig = ""
      mut verify_ok = false
      mut get_ok = false
      mut eq_ok = false

      if $blob_info.bytes != 5242880 {
        $errors = ($errors | append $"L10 temp 5 MiB blob size mismatch: expected 5242880, got ($blob_info.bytes)")
      } else {
        let put_r = (^$mantle.path ca-store put-large $blob_in --cas-url $cas_url --json | complete)
        if $put_r.exit_code != 0 {
          $errors = ($errors | append $"mantle ca-store put-large failed: ($put_r.stderr | str trim)")
        } else {
          let pdoc = (try { $put_r.stdout | from json } catch { null })
          $manifest_dig = (extract_chunked_manifest_digest $pdoc)
          if ($manifest_dig | is-empty) {
            $errors = ($errors | append "mantle ca-store put-large returned JSON without a 64-hex manifest digest")
          } else {
            let ver_r = (^$mantle.path ca-store verify-large $manifest_dig --cas-url $cas_url --json | complete)
            if $ver_r.exit_code != 0 {
              $errors = ($errors | append $"mantle ca-store verify-large failed: ($ver_r.stderr | str trim)")
            } else {
              $verify_ok = true
            }

            let get_help = (^$mantle.path ca-store get-large --help | complete)
            let get_r = (if ($get_help.stdout | str contains "--out") {
              ^$mantle.path ca-store get-large $manifest_dig --out $blob_out --cas-url $cas_url --json | complete
            } else {
              ^$mantle.path ca-store get-large $manifest_dig $blob_out --cas-url $cas_url --json | complete
            })
            if $get_r.exit_code != 0 {
              $errors = ($errors | append $"mantle ca-store get-large failed: ($get_r.stderr | str trim)")
            } else if not ($blob_out | path exists) {
              $errors = ($errors | append $"mantle ca-store get-large did not write output file ($blob_out)")
            } else {
              $get_ok = true
              let out_sz = (try { ls $blob_out | first | get size | into int } catch { 0 })
              let out_dig = (compute_file_digest $blob_out)
              if ($out_sz != $blob_info.bytes) or ($out_dig.digest != $blob_info.digest) {
                $errors = ($errors | append $"L10 5 MiB round-trip mismatch: expected ($blob_info.bytes)B / ($blob_info.digest), got ($out_sz)B / ($out_dig.digest)")
              } else {
                $eq_ok = true
              }
            }
          }
        }
      }

      if ($blob_in | path exists) { try { rm -f $blob_in } catch { } }
      if ($blob_out | path exists) { try { rm -f $blob_out } catch { } }

      $roundtrip_5mib = {
        executed: true
        bytes: $blob_info.bytes
        expected_digest: $blob_info.digest
        manifest_digest: (if ($manifest_dig | is-empty) { null } else { $manifest_dig })
        verify_ok: $verify_ok
        get_ok: $get_ok
        byte_for_byte_equal: $eq_ok
      }
    }

    if $vein_sync_exists {
      mut vs_args = [$vein_sync_path "--mode" "status" "--cas-url" $cas_url "--mantle-bin" $mantle.path "--json"]
      if $ucan_token.present and ($ucan_token.path != null) {
        $vs_args = ($vs_args | append ["--ucan-token-file" $ucan_token.path])
      }
      let vs_r = (^nu ...$vs_args | complete)
      if $vs_r.exit_code != 0 {
        $errors = ($errors | append $"scripts/vein_cas_sync.nu --mode status --json failed \(exit ($vs_r.exit_code)\): ($vs_r.stderr | str trim)")
      } else {
        let vdoc = (try { $vs_r.stdout | from json } catch { null })
        if ($vdoc == null) or (($vdoc.ok? | default false) != true) {
          $errors = ($errors | append "scripts/vein_cas_sync.nu --mode status --json did not return ok=true JSON")
        } else {
          $vein_sync_status = {
            ok: true
            verdict: ($vdoc.verdict? | default "PASS")
            deps_bin_count: ($vdoc.local_cache?.deps_bin_count? | default 0)
            extract_cache_exists: ($vdoc.local_cache?.extract_cache_exists? | default false)
            strategy: ($vdoc.sync_result?.strategy? | default "unknown")
          }
        }
      }
    }
  } else {
    if not $all_large_cli {
      $pending_items = ($pending_items | append "mantle-bin:pre_upgrade_ca_store_large_subcommands")
    }
  }

  let probe_mode = (if $live {
    "live_5mib_chunked_roundtrip_and_vein_sync"
  } else if $all_large_cli {
    "static_chunked_assets_and_cli"
  } else {
    "static_chunked_assets_pre_upgrade_cli"
  })
  let ok = ($errors | is-empty)
  {
    layer: "L10_chunked_model_assets"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: $all_large_cli
    mantle_cli_status: $mantle_cli_status
    subcommands: {
      put_large: $has_put_large
      get_large: $has_get_large
      verify_large: $has_verify_large
      sync_dir: $has_sync_dir
    }
    contracts: {
      present: $ca_contracts.present
      has_ca_model_assets: $ca_contracts.has_ca_model_assets
    }
    vein_cas_sync: {
      path: $vein_sync_rel
      present: $vein_sync_exists
      ide_check_ok: $vein_sync_ide_ok
      diagnostics: $vein_sync_diag_count
      live_status: $vein_sync_status
    }
    roundtrip_5mib: $roundtrip_5mib
    pending_items: $pending_items
    errors: $errors
  }
}

def is_path_mounted [mount_path: string]: nothing -> bool {
  if not ("/proc/mounts" | path exists) {
    return false
  }
  let raw = (try { open --raw "/proc/mounts" } catch { "" })
  $raw
  | lines
  | any { |line|
    let cols = ($line | split row " ")
    (($cols | length) >= 2) and (($cols | get 1) == $mount_path)
  }
}

def inspect_mantle_dest_store_const [mantle_repo_dir: string]: nothing -> record {
  if ($mantle_repo_dir | is-empty) or (not ($mantle_repo_dir | path exists)) {
    return {
      repo_present: false
      path: "crates/crunch-store/src/distributed_ca_store.rs"
      observed_value: null
      matches_mantle_store: null
    }
  }
  let rel = "crates/crunch-store/src/distributed_ca_store.rs"
  let full = ($mantle_repo_dir | path join $rel)
  if not ($full | path exists) {
    return {
      repo_present: true
      path: $rel
      observed_value: null
      matches_mantle_store: false
    }
  }
  let raw = (open --raw $full)
  let parsed = ($raw | parse -r 'pub\s+const\s+DEFAULT_DEST_STORE_DIR\s*:\s*&str\s*=\s*"(?P<val>[^"]+)"')
  let val = (if ($parsed | is-empty) { null } else { $parsed | first | get val })
  {
    repo_present: true
    path: $rel
    observed_value: $val
    matches_mantle_store: ($val == $DEFAULT_MANTLE_STORE_DIR)
  }
}

def check_l11_lazy_store_and_mantle_exec [
  onix_core_dir: string
  mantle_repo_dir: string
  ca_contracts: record
  live: bool
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  mut pending_items = []
  let onix_exists = ($onix_core_dir | path exists)

  # 1. SeededLazyStoreRoots contract & /etc/mantle-ca/lazy-store-roots.json emission
  mut emits_lazy_store_roots_json = false
  let ca_plane_rel = "onixos/services/mantle-ca-plane.ncl"
  let ca_plane_full = ($onix_core_dir | path join $ca_plane_rel)

  if not $onix_exists {
    $errors = ($errors | append $"onix-core directory does not exist: ($onix_core_dir)")
  } else {
    if $ca_contracts.present {
      if not $ca_contracts.has_seeded_lazy_store_roots {
        if $strict_contracts or $live {
          $errors = ($errors | append $"($ca_contracts.path) missing required `SeededLazyStoreRoots` contract")
        } else {
          $pending_items = ($pending_items | append "ca-store-contracts.ncl:SeededLazyStoreRoots")
        }
      }
    } else if $strict_contracts or $live {
      $errors = ($errors | append $"missing required OnixOS contracts file ($ca_contracts.path)")
    } else {
      $pending_items = ($pending_items | append "ca-store-contracts.ncl:pending_merge")
    }

    if ($ca_plane_full | path exists) {
      let raw = (open --raw $ca_plane_full)
      for line in ($raw | lines) {
        if ($line =~ '^\s*tests\s*(\||=)') {
          break
        }
        let trimmed = ($line | str trim)
        if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
          continue
        }
        if ($trimmed | str contains "/etc/mantle-ca/lazy-store-roots.json") {
          $emits_lazy_store_roots_json = true
          break
        }
      }
      if not $emits_lazy_store_roots_json {
        if $strict_contracts or $live or $ca_contracts.has_seeded_lazy_store_roots {
          $errors = ($errors | append $"($ca_plane_rel) does not emit /etc/mantle-ca/lazy-store-roots.json")
        } else {
          $pending_items = ($pending_items | append "mantle-ca-plane.ncl:/etc/mantle-ca/lazy-store-roots.json")
        }
      }
    } else if $strict_contracts or $live {
      $errors = ($errors | append $"missing OnixOS service module ($ca_plane_rel) in ($onix_core_dir)")
    }
  }

  # 2. DEFAULT_DEST_STORE_DIR == "/mantle/store" in --mantle-repo (if present)
  let dest_const = (inspect_mantle_dest_store_const $mantle_repo_dir)
  if $dest_const.repo_present and ($dest_const.matches_mantle_store != true) {
    if $strict_contracts or $live {
      $errors = ($errors | append $"mantle repo ($dest_const.path) DEFAULT_DEST_STORE_DIR is '($dest_const.observed_value | default '<missing>')', expected '($DEFAULT_MANTLE_STORE_DIR)'")
    } else {
      $pending_items = ($pending_items | append $"mantle-repo:DEFAULT_DEST_STORE_DIR=($dest_const.observed_value | default '<missing>')")
    }
  }

  # 3. Live runtime verification of /mantle/store manifest, seeded lazy-store-roots.json, and /mantle/lazy-store mount
  let mantle_store_exists = ($DEFAULT_MANTLE_STORE_DIR | path exists)
  let lazy_mounted = (is_path_mounted $DEFAULT_LAZY_MOUNT_DIR)
  mut manifest_info: record = {
    checked: false
    path: null
    present: false
    zero_nix_elf_verified: null
  }
  mut lazy_roots_info: record = {
    checked: false
    path: null
    present: false
    store_paths_count: 0
    substituters_count: 0
    seeded_ok: false
  }

  if $live {
    if not $mantle_store_exists {
      $errors = ($errors | append $"required relocated store directory missing for --live L11 check: ($DEFAULT_MANTLE_STORE_DIR)")
    }
    let manifest_candidates = [
      "/var/lib/kiln-mantle/mantle-store-manifest.json"
      "/mantle/store/mantle-store-manifest.json"
    ]
    let found_manifest = ($manifest_candidates | where { |p| $p | path exists } | get -o 0)
    if $found_manifest == null {
      $manifest_info = {
        checked: true
        path: null
        present: false
        zero_nix_elf_verified: false
      }
      $errors = ($errors | append "missing relocated /mantle/store manifest (checked /var/lib/kiln-mantle/mantle-store-manifest.json and /mantle/store/mantle-store-manifest.json)")
    } else {
      let mdoc = (try { open $found_manifest } catch { null })
      let z_ok = (($mdoc.zero_nix_elf_verified? | default false) == true)
      $manifest_info = {
        checked: true
        path: $found_manifest
        present: true
        zero_nix_elf_verified: $z_ok
      }
      if not $z_ok {
        $errors = ($errors | append $"relocated store manifest ($found_manifest) does not certify zero_nix_elf_verified=true")
      }
    }

    let roots_candidates = [
      "/var/lib/kiln-mantle/lazy-store-roots.json"
      "/etc/mantle-ca/lazy-store-roots.json"
    ]
    let found_roots = ($roots_candidates | where { |p| $p | path exists } | get -o 0)
    if $found_roots == null {
      $lazy_roots_info = {
        checked: true
        path: null
        present: false
        store_paths_count: 0
        substituters_count: 0
        seeded_ok: false
      }
      $errors = ($errors | append "missing seeded lazy-store-roots.json (checked /var/lib/kiln-mantle/lazy-store-roots.json and /etc/mantle-ca/lazy-store-roots.json)")
    } else {
      let rdoc = (try { open $found_roots } catch { null })
      let sp_cnt = (if $rdoc == null { 0 } else { $rdoc.store_paths? | default [] | length })
      let sub_cnt = (if $rdoc == null { 0 } else { $rdoc.substituters? | default [] | length })
      let seeded = (($sp_cnt > 0) and ($sub_cnt > 0))
      $lazy_roots_info = {
        checked: true
        path: $found_roots
        present: true
        store_paths_count: $sp_cnt
        substituters_count: $sub_cnt
        seeded_ok: $seeded
      }
      if not $seeded {
        $errors = ($errors | append $"lazy-store-roots manifest ($found_roots) is not seeded with non-empty store_paths \(($sp_cnt)\) and substituters \(($sub_cnt)\)")
      }
    }
  }

  let probe_mode = (if $live {
    "live_mantle_store_and_lazy_roots"
  } else if ($pending_items | is-empty) {
    "static_lazy_store_and_mantle_exec"
  } else {
    "pending_merge_lazy_store_and_mantle_exec"
  })
  let ok = ($errors | is-empty)
  {
    layer: "L11_lazy_store_and_mantle_exec"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: true
    onix_core_dir: $onix_core_dir
    mantle_repo_dir: (if ($mantle_repo_dir | is-empty) { null } else { $mantle_repo_dir })
    strict_contracts: $strict_contracts
    contracts: {
      present: $ca_contracts.present
      has_seeded_lazy_store_roots: $ca_contracts.has_seeded_lazy_store_roots
      emits_lazy_store_roots_json: $emits_lazy_store_roots_json
    }
    mantle_default_dest_store: $dest_const
    mantle_store_dir: $DEFAULT_MANTLE_STORE_DIR
    mantle_store_exists: $mantle_store_exists
    relocated_manifest: $manifest_info
    lazy_store_roots: $lazy_roots_info
    lazy_mount_dir: $DEFAULT_LAZY_MOUNT_DIR
    lazy_store_mounted: $lazy_mounted
    pending_items: $pending_items
    errors: $errors
  }
}

def count_char_occurrences [text: string, ch: string]: nothing -> int {
  ($text | split chars | where { |c| $c == $ch } | length)
}

def extract_ncl_service_block [raw: string, unit_name: string]: nothing -> record {
  let unit_re = ('"' + ($unit_name | str replace -a '.' '\.') + '"\s*=\s*\{')
  mut in_unit = false
  mut unit_depth = 0
  mut awaiting_service_brace = false
  mut in_service = false
  mut service_depth = 0
  mut unit_found = false
  mut service_found = false
  mut service_lines = []

  for line in ($raw | lines) {
    if ($line =~ '^\s*tests\s*(\||=)') {
      break
    }
    let trimmed = ($line | str trim)
    if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
      continue
    }
    let opens = (count_char_occurrences $trimmed "{")
    let closes = (count_char_occurrences $trimmed "}")
    let delta = ($opens - $closes)

    if not $in_unit {
      if ($trimmed =~ $unit_re) {
        $in_unit = true
        $unit_found = true
        $unit_depth = $delta
      }
      continue
    }

    if not $in_service {
      if $awaiting_service_brace {
        if $opens > 0 {
          $awaiting_service_brace = false
          $in_service = true
          $service_found = true
          $service_depth = $delta
          $service_lines = ($service_lines | append $trimmed)
          if $service_depth <= 0 {
            $in_service = false
          }
        }
      } else if ($trimmed =~ '^Service\s*=\s*\{') {
        $in_service = true
        $service_found = true
        $service_depth = $delta
        $service_lines = ($service_lines | append $trimmed)
        if $service_depth <= 0 {
          $in_service = false
        }
      } else if ($trimmed =~ '^Service\s*=$') {
        $awaiting_service_brace = true
      }
    } else {
      $service_lines = ($service_lines | append $trimmed)
      $service_depth = ($service_depth + $delta)
      if $service_depth <= 0 {
        $in_service = false
      }
    }

    $unit_depth = ($unit_depth + $delta)
    if $unit_depth <= 0 {
      $in_unit = false
      break
    }
  }

  {
    unit_found: $unit_found
    service_found: $service_found
    service_lines: $service_lines
  }
}

def service_exec_start_wires_exec_mantle [
  service_lines: list<string>
  file_has_exec_mantle_path: bool
]: nothing -> bool {
  mut in_exec_start = false
  mut exec_buf = []
  for l in $service_lines {
    if not $in_exec_start {
      if ($l =~ '^ExecStart\s*=') {
        $in_exec_start = true
        $exec_buf = ($exec_buf | append $l)
        if ($l | str ends-with ",") {
          break
        }
      }
    } else {
      if ($l =~ '^[A-Z][A-Za-z0-9_]*\s*=') {
        break
      }
      $exec_buf = ($exec_buf | append $l)
      if ($l | str ends-with ",") {
        break
      }
    }
  }
  if ($exec_buf | is-empty) {
    return false
  }
  let joined = ($exec_buf | str join " ")
  if ($joined | str contains $DEFAULT_EXEC_MANTLE_SCRIPT) {
    return true
  }
  if $file_has_exec_mantle_path and ($joined =~ 'exec_mantle') {
    return true
  }
  false
}

def inspect_host_fuse_mount [mount_path: string]: nothing -> record {
  if not ("/proc/mounts" | path exists) {
    return {
      mount_path: $mount_path
      proc_mounts_present: false
      host_mount_visible: false
      fs_type: null
      device: null
    }
  }
  let raw = (try { open --raw "/proc/mounts" } catch { "" })
  let matched_line = (
    $raw
    | lines
    | where { |line|
      let cols = ($line | split row " ")
      (($cols | length) >= 3) and (($cols | get 1) == $mount_path)
    }
    | get -o 0
  )
  if $matched_line == null {
    return {
      mount_path: $mount_path
      proc_mounts_present: true
      host_mount_visible: false
      fs_type: null
      device: null
    }
  }
  let cols = ($matched_line | split row " ")
  {
    mount_path: $mount_path
    proc_mounts_present: true
    host_mount_visible: true
    fs_type: ($cols | get -o 2)
    device: ($cols | get -o 0)
  }
}

def count_relocated_store_entries [store_dir: string]: nothing -> int {
  if not ($store_dir | path exists) {
    return 0
  }
  let entries = (try { ls --short-names $store_dir } catch { [] })
  $entries
  | where { |e| ($e.name != "mantle-store-manifest.json") and (($e.type == "dir") or ($e.type == "symlink")) }
  | length
}

def scan_mantle_store_processes [store_prefix: string]: nothing -> record {
  let prefix_slash = $"($store_prefix | str trim --right --char '/')/"
  let cmdline_files = (try { glob "/proc/[0-9]*/cmdline" } catch { [] })
  mut scanned = 0
  mut running_count = 0
  mut samples = []

  for f in $cmdline_files {
    $scanned = ($scanned + 1)
    let raw = (try { open --raw $f } catch { null })
    if $raw == null {
      continue
    }
    let argv0 = (try {
      let b = ($raw | into binary)
      if ($b | is-empty) {
        ""
      } else {
        let nul_idx = ($b | bytes index-of 0x[00])
        if $nul_idx == 0 {
          ""
        } else if $nul_idx > 0 {
          $b | bytes at 0..<$nul_idx | decode utf-8
        } else {
          $b | decode utf-8
        }
      }
    } catch { "" })
    if ($argv0 | is-empty) {
      continue
    }
    if ($argv0 | str starts-with $prefix_slash) {
      $running_count = ($running_count + 1)
      if (($samples | length) < 10) and (not ($argv0 in $samples)) {
        $samples = ($samples | append $argv0)
      }
    }
  }

  {
    store_prefix: $prefix_slash
    scanned_proc_entries: $scanned
    running_from_mantle_store: $running_count
    sample_argv0: $samples
  }
}

def check_l12_host_visible_fuse_and_mantle_exec [
  onix_core_dir: string
  ca_contracts: record
  live: bool
  strict_contracts: bool
]: nothing -> record {
  mut errors = []
  mut pending_items = []
  let onix_exists = ($onix_core_dir | path exists)
  let enforce_static = (
    $strict_contracts
    or $live
    or $ca_contracts.has_assert_host_visible_fuse_mount
    or $ca_contracts.has_validate_host_visible_fuse_mount
  )

  mut ca_plane_present = false
  mut lazy_unit_found = false
  mut lazy_mount_flags_shared = false
  mut lazy_forbidden_directives = []
  mut emits_exec_mantle_nu = false

  mut fleet_present = false
  mut fleet_defines_exec_mantle = false
  mut cas_http_wires_exec_mantle = false
  mut rust_cache_wires_exec_mantle = false

  let ca_plane_rel = "onixos/services/mantle-ca-plane.ncl"
  let fleet_rel = "onixos/services/mantle-fleet.ncl"

  if not $onix_exists {
    $errors = ($errors | append $"onix-core directory does not exist: ($onix_core_dir)")
  } else {
    # 1. ca-store-contracts.ncl: assert_host_visible_fuse_mount + validate_host_visible_fuse_mount
    if $ca_contracts.present {
      if not $ca_contracts.has_assert_host_visible_fuse_mount {
        if $enforce_static {
          $errors = ($errors | append $"($ca_contracts.path) missing required `assert_host_visible_fuse_mount` contract")
        } else {
          $pending_items = ($pending_items | append "ca-store-contracts.ncl:assert_host_visible_fuse_mount")
        }
      }
      if not $ca_contracts.has_validate_host_visible_fuse_mount {
        if $enforce_static {
          $errors = ($errors | append $"($ca_contracts.path) missing required `validate_host_visible_fuse_mount` validator")
        } else {
          $pending_items = ($pending_items | append "ca-store-contracts.ncl:validate_host_visible_fuse_mount")
        }
      }
    } else if $strict_contracts or $live {
      $errors = ($errors | append $"missing required OnixOS contracts file ($ca_contracts.path)")
    } else {
      $pending_items = ($pending_items | append "ca-store-contracts.ncl:pending_merge")
    }

    # 2. mantle-ca-plane.ncl: MountFlags = "shared", zero mount-ns isolation directives on mantle-lazy-store.service, and emits exec-mantle.nu
    let ca_plane_full = ($onix_core_dir | path join $ca_plane_rel)
    if ($ca_plane_full | path exists) {
      $ca_plane_present = true
      let raw = (open --raw $ca_plane_full)
      let lazy_svc = (extract_ncl_service_block $raw "mantle-lazy-store.service")
      $lazy_unit_found = ($lazy_svc.unit_found and $lazy_svc.service_found)

      if not $lazy_unit_found {
        if $enforce_static {
          $errors = ($errors | append $"($ca_plane_rel) missing `mantle-lazy-store.service` sections.Service block")
        } else {
          $pending_items = ($pending_items | append "mantle-ca-plane.ncl:mantle-lazy-store.service")
        }
      } else {
        $lazy_mount_flags_shared = ($lazy_svc.service_lines | any { |l| $l =~ '^MountFlags\s*=\s*"shared"' })
        for dir_name in $FORBIDDEN_LAZY_MOUNT_NS_DIRECTIVES {
          let dir_re = ('^' + $dir_name + '\s*=')
          if ($lazy_svc.service_lines | any { |l| $l =~ $dir_re }) {
            $lazy_forbidden_directives = ($lazy_forbidden_directives | append $dir_name)
          }
        }
        if not $lazy_mount_flags_shared {
          if $enforce_static {
            $errors = ($errors | append $"($ca_plane_rel) `mantle-lazy-store.service` missing `MountFlags = \"shared\"`")
          } else {
            $pending_items = ($pending_items | append "mantle-ca-plane.ncl:MountFlags=shared")
          }
        }
        if not ($lazy_forbidden_directives | is-empty) {
          let found_str = ($lazy_forbidden_directives | str join ", ")
          if $enforce_static {
            $errors = ($errors | append $"($ca_plane_rel) `mantle-lazy-store.service` has forbidden mount-namespace isolation directive\(s\): ($found_str)")
          } else {
            $pending_items = ($pending_items | append $"mantle-ca-plane.ncl:forbidden_mount_ns_directives=($found_str)")
          }
        }
      }

      for line in ($raw | lines) {
        if ($line =~ '^\s*tests\s*(\||=)') {
          break
        }
        let trimmed = ($line | str trim)
        if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
          continue
        }
        if ($trimmed | str contains "mantle-ca/exec-mantle.nu") or ($trimmed | str contains $DEFAULT_EXEC_MANTLE_SCRIPT) {
          $emits_exec_mantle_nu = true
          break
        }
      }
      if not $emits_exec_mantle_nu {
        if $enforce_static {
          $errors = ($errors | append $"($ca_plane_rel) does not emit ($DEFAULT_EXEC_MANTLE_SCRIPT)")
        } else {
          $pending_items = ($pending_items | append "mantle-ca-plane.ncl:exec-mantle.nu")
        }
      }
    } else if $strict_contracts or $live {
      $errors = ($errors | append $"missing OnixOS service module ($ca_plane_rel) in ($onix_core_dir)")
    } else {
      $pending_items = ($pending_items | append "mantle-ca-plane.ncl:pending_merge")
    }

    # 3. mantle-fleet.ncl: mantle-cas-http.service & mantle-rust-cache.service wire /etc/mantle-ca/exec-mantle.nu in ExecStart
    let fleet_full = ($onix_core_dir | path join $fleet_rel)
    if ($fleet_full | path exists) {
      $fleet_present = true
      let raw = (open --raw $fleet_full)
      for line in ($raw | lines) {
        if ($line =~ '^\s*tests\s*(\||=)') {
          break
        }
        let trimmed = ($line | str trim)
        if ($trimmed | is-empty) or ($trimmed | str starts-with "#") {
          continue
        }
        if ($trimmed | str contains $DEFAULT_EXEC_MANTLE_SCRIPT) {
          $fleet_defines_exec_mantle = true
          break
        }
      }
      let cas_svc = (extract_ncl_service_block $raw "mantle-cas-http.service")
      let rust_svc = (extract_ncl_service_block $raw "mantle-rust-cache.service")
      $cas_http_wires_exec_mantle = (service_exec_start_wires_exec_mantle $cas_svc.service_lines $fleet_defines_exec_mantle)
      $rust_cache_wires_exec_mantle = (service_exec_start_wires_exec_mantle $rust_svc.service_lines $fleet_defines_exec_mantle)

      if not $cas_http_wires_exec_mantle {
        if $enforce_static {
          $errors = ($errors | append $"($fleet_rel) `mantle-cas-http.service` ExecStart does not invoke ($DEFAULT_EXEC_MANTLE_SCRIPT)")
        } else {
          $pending_items = ($pending_items | append "mantle-fleet.ncl:mantle-cas-http:exec-mantle.nu")
        }
      }
      if not $rust_cache_wires_exec_mantle {
        if $enforce_static {
          $errors = ($errors | append $"($fleet_rel) `mantle-rust-cache.service` ExecStart does not invoke ($DEFAULT_EXEC_MANTLE_SCRIPT)")
        } else {
          $pending_items = ($pending_items | append "mantle-fleet.ncl:mantle-rust-cache:exec-mantle.nu")
        }
      }
    } else if $strict_contracts or $live {
      $errors = ($errors | append $"missing OnixOS service module ($fleet_rel) in ($onix_core_dir)")
    } else {
      $pending_items = ($pending_items | append "mantle-fleet.ncl:pending_merge")
    }
  }

  # 4. Pure-Nushell host /proc/mounts and /proc/[0-9]*/cmdline probes (required in --live)
  let fuse_mount = (inspect_host_fuse_mount $DEFAULT_LAZY_MOUNT_DIR)
  let relocated_count = (count_relocated_store_entries $DEFAULT_MANTLE_STORE_DIR)
  let proc_scan = (if $live {
    scan_mantle_store_processes $DEFAULT_MANTLE_STORE_DIR
  } else {
    {
      store_prefix: $"($DEFAULT_MANTLE_STORE_DIR)/"
      scanned_proc_entries: 0
      running_from_mantle_store: 0
      sample_argv0: []
    }
  })

  if $live {
    if not $fuse_mount.host_mount_visible {
      $errors = ($errors | append $"host mount namespace /proc/mounts does not show ($DEFAULT_LAZY_MOUNT_DIR) mounted \(host_mount_visible=false\)")
    }
    if ($relocated_count > 0) and ($proc_scan.running_from_mantle_store < 1) {
      $errors = ($errors | append $"($DEFAULT_MANTLE_STORE_DIR) has ($relocated_count) relocated store entry\(ies\) but running_from_mantle_store=($proc_scan.running_from_mantle_store) \(expected >= 1\)")
    }
  }

  let probe_mode = (if $live {
    "live_host_visible_fuse_and_mantle_exec"
  } else if ($pending_items | is-empty) {
    "static_host_visible_fuse_and_mantle_exec"
  } else {
    "pending_merge_host_visible_fuse_and_mantle_exec"
  })
  let ok = ($errors | is-empty)
  {
    layer: "L12_host_visible_fuse_and_mantle_exec"
    ok: $ok
    verdict: (if $ok { "PASS" } else { "FAIL" })
    mode: $probe_mode
    cli_subcommand_available: true
    onix_core_dir: $onix_core_dir
    strict_contracts: $strict_contracts
    contracts: {
      present: $ca_contracts.present
      has_assert_host_visible_fuse_mount: $ca_contracts.has_assert_host_visible_fuse_mount
      has_validate_host_visible_fuse_mount: $ca_contracts.has_validate_host_visible_fuse_mount
    }
    mantle_ca_plane: {
      present: $ca_plane_present
      path: $ca_plane_rel
      lazy_store_unit_found: $lazy_unit_found
      mount_flags_shared: $lazy_mount_flags_shared
      forbidden_mount_ns_directives: $lazy_forbidden_directives
      emits_exec_mantle_nu: $emits_exec_mantle_nu
    }
    mantle_fleet: {
      present: $fleet_present
      path: $fleet_rel
      references_exec_mantle_script: $fleet_defines_exec_mantle
      cas_http_wires_exec_mantle: $cas_http_wires_exec_mantle
      rust_cache_wires_exec_mantle: $rust_cache_wires_exec_mantle
    }
    host_fuse_mount: $fuse_mount
    host_mount_visible: $fuse_mount.host_mount_visible
    relocated_count: $relocated_count
    running_from_mantle_store: $proc_scan.running_from_mantle_store
    proc_scan: $proc_scan
    pending_items: $pending_items
    errors: $errors
  }
}

def main [
  --json                          # Emit structured JSON scorecard
  --cas-url: string = ""          # Aspen CAS HTTP URL (default: $env.MANTLE_CAS_URL or http://127.0.0.1:7780)
  --peers-file: string = ""       # Aspen CAS peers manifest (default: /etc/kiln/mantle-cas-peers.json)
  --mantle-bin: string = ""       # Mantle binary path (default: mantle or /run/current-system/sw/bin/mantle)
  --onix-core: string = ""        # onix-core checkout directory (preferred alias for --onix-core-dir)
  --onix-core-dir: string = ""    # onix-core checkout directory (default: $ONIX_CORE_REPO_DIR or $ONIX_GIT_ROOT/onix-core)
  --mantle-repo: string = ""      # OnixResearch/mantle checkout directory (default: $MANTLE_REPO_DIR or $ONIX_GIT_ROOT/OnixResearch/mantle)
  --state-dir: string = "/var/lib/kiln-mantle/state" # Unified host state directory
  --cas-dir: string = "/var/lib/kiln-mantle/cas"     # Unified Aspen CAS directory
  --ucan-token-file: string = ""  # UCAN token file for live CAS PUTs (default: /run/mantle-ca/cas-put.ucan if present)
  --require-ucan                  # Probe unauthenticated PUT to <cas-url>/v1/cas/objects/<probe> and assert 401 Unauthorized
  --live                          # Run live CAS round-trip probes against --cas-url
  --strict-contracts              # Fail if pending OnixOS/Mantle contracts/inventories are not yet merged
] {
  let kiln_repo_root = ($env.CURRENT_FILE | path expand | path dirname | path dirname)
  let resolved_cas_url = (
    if ($cas_url | is-empty) {
      $env.MANTLE_CAS_URL? | default "http://127.0.0.1:7780"
    } else {
      $cas_url
    }
  )
  let resolved_peers = (
    if ($peers_file | is-empty) {
      $env.MANTLE_CAS_PEERS_FILE? | default ($env.MANTLE_CAS_PEERS? | default "/etc/kiln/mantle-cas-peers.json")
    } else {
      $peers_file
    }
  )
  let default_onix_core = (
    $env.ONIX_CORE_REPO_DIR? | default $"($env.ONIX_GIT_ROOT? | default '/home/brittonr/git')/onix-core"
  )
  let resolved_onix_core = (
    if not ($onix_core | is-empty) {
      $onix_core | path expand
    } else if not ($onix_core_dir | is-empty) {
      $onix_core_dir | path expand
    } else {
      $default_onix_core | path expand
    }
  )
  let default_mantle_repo = (
    $env.MANTLE_REPO_DIR? | default $"($env.ONIX_GIT_ROOT? | default '/home/brittonr/git')/OnixResearch/mantle"
  )
  let resolved_mantle_repo = (
    if not ($mantle_repo | is-empty) {
      $mantle_repo | path expand
    } else {
      $default_mantle_repo | path expand
    }
  )
  let ucan_token = (resolve_ucan_token_file $ucan_token_file)

  let run_id = (random uuid | str replace -a '-' '' | str substring 0..16)
  let tmp_dir = $"/tmp/kiln-ca-ratchet-($run_id)"
  mkdir $tmp_dir

  let run_checks = { ||
    let mantle = (resolve_mantle_bin $mantle_bin)
    let cli = (inspect_mantle_cli $mantle)
    let peers_check = (validate_peers_manifest $resolved_peers)
    let nickel = (resolve_nickel_bin)
    let ca_contracts = (inspect_ca_store_contracts $resolved_onix_core $nickel)

    let l1 = (check_l1_store_overlay $mantle $cli $resolved_cas_url $peers_check $state_dir $ca_contracts $live $strict_contracts)
    let l2 = (check_l2_tree_snapshots $mantle $cli $resolved_cas_url $tmp_dir $live)
    let l3 = (check_l3_hyperstore $mantle $cli $resolved_cas_url $tmp_dir $live)
    let l4 = (check_l4_merkle_receipts $mantle $cli $resolved_cas_url $tmp_dir $live)
    let l5 = (check_l5_ca_roots $mantle $cli $resolved_cas_url $peers_check $ca_contracts $live $strict_contracts)
    let l6 = (check_l6_ucan_vault $mantle $cli $resolved_cas_url $resolved_onix_core $tmp_dir $ucan_token $nickel $live $require_ucan $strict_contracts)
    let l7 = (check_l7_app_silo_budget $resolved_onix_core $ca_contracts $nickel $strict_contracts)
    let l8 = (check_l8_fleet_5host_convergence $resolved_onix_core $strict_contracts)
    let l9 = (check_l9_unified_cas_blobs $mantle $cli $resolved_onix_core $resolved_mantle_repo $ca_contracts $state_dir $cas_dir $live $strict_contracts)
    let l10 = (check_l10_chunked_model_assets $mantle $cli $resolved_cas_url $kiln_repo_root $resolved_onix_core $ca_contracts $ucan_token $tmp_dir $live $strict_contracts)
    let l11 = (check_l11_lazy_store_and_mantle_exec $resolved_onix_core $resolved_mantle_repo $ca_contracts $live $strict_contracts)
    let l12 = (check_l12_host_visible_fuse_and_mantle_exec $resolved_onix_core $ca_contracts $live $strict_contracts)

    let layer_list = [$l1 $l2 $l3 $l4 $l5 $l6 $l7 $l8 $l9 $l10 $l11 $l12]
    let passed = ($layer_list | where ok == true | length)
    let total = ($layer_list | length)
    let all_ok = ($passed == $total)
    let verdict = (if $all_ok { "PASS" } else { "FAIL" })

    let body = {
      schema: $SCHEMA
      mode: (if $live { "live" } else { "offline" })
      ok: $all_ok
      verdict: $verdict
      verdict_line: $"CA_PLANE_VERDICT=($verdict)"
      nix_invocations: $NIX_INVOCATIONS
      layers_passed: $passed
      layers_total: $total
      cas_url: $resolved_cas_url
      peers_file: $resolved_peers
      mantle_bin: $mantle.path
      mantle_version: $cli.version
      onix_core_dir: $resolved_onix_core
      mantle_repo_dir: $resolved_mantle_repo
      state_dir: $state_dir
      cas_dir: $cas_dir
      ucan_token_file: $ucan_token.path
      ucan_token_file_present: $ucan_token.present
      require_ucan: $require_ucan
      strict_contracts: $strict_contracts
      layers: {
        L1_store_overlay: $l1
        L2_tree_snapshots: $l2
        L3_hyperstore: $l3
        L4_merkle_receipts: $l4
        L5_ca_roots: $l5
        L6_ucan_vault: $l6
        L7_app_silo_budget: $l7
        L8_fleet_5host_convergence: $l8
        L9_unified_cas_blobs: $l9
        L10_chunked_model_assets: $l10
        L11_lazy_store_and_mantle_exec: $l11
        L12_host_visible_fuse_and_mantle_exec: $l12
      }
    }
    let digest = (compute_digest ($body | to json --raw))
    let receipt = ($body | insert digest_algorithm $digest.algorithm | insert blake3_digest $digest.digest)
    { ok: true, receipt: $receipt, error: null }
  }

  let outcome = (try {
    if $ucan_token.present and ($ucan_token.path != null) {
      with-env { MANTLE_CAS_UCAN_TOKEN_FILE: $ucan_token.path } {
        do $run_checks
      }
    } else {
      do $run_checks
    }
  } catch { |err|
    { ok: false, receipt: null, error: $err.msg }
  })

  # Unconditional cleanup of temporary ratchet workspace before exit.
  if ($tmp_dir | path exists) {
    try { rm -rf $tmp_dir } catch { }
  }

  if not $outcome.ok {
    print -e $"ERROR: distributed_ca_plane_ratchet.nu aborted unexpectedly: ($outcome.error)"
    exit 1
  }

  let receipt = $outcome.receipt
  if $json {
    print ($receipt | to json --indent 2)
  } else {
    print $"Distributed CA Store Plane Ratchet \(($receipt.mode), ($receipt.layers_passed)/($receipt.layers_total) layers passed, nix_invocations=($receipt.nix_invocations)\):"
    for entry in [
      $receipt.layers.L1_store_overlay
      $receipt.layers.L2_tree_snapshots
      $receipt.layers.L3_hyperstore
      $receipt.layers.L4_merkle_receipts
      $receipt.layers.L5_ca_roots
      $receipt.layers.L6_ucan_vault
      $receipt.layers.L7_app_silo_budget
      $receipt.layers.L8_fleet_5host_convergence
      $receipt.layers.L9_unified_cas_blobs
      $receipt.layers.L10_chunked_model_assets
      $receipt.layers.L11_lazy_store_and_mantle_exec
      $receipt.layers.L12_host_visible_fuse_and_mantle_exec
    ] {
      print $"  [($entry.verdict)] ($entry.layer) \(mode=($entry.mode), cli=($entry.cli_subcommand_available)\)"
      for err in $entry.errors {
        print -e $"    ERROR: ($err)"
      }
    }
    print $"CA_PLANE_VERDICT=($receipt.verdict)"
    print $"blake3_digest=($receipt.blake3_digest)"
  }

  if not $receipt.ok {
    exit 1
  }
}
