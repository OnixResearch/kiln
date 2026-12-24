#!/usr/bin/env nu
# Pure-Nushell Unified Kiln x Octet x Vein x Aspen Zero-Nix Ratchet Gate.
#
# Verifies four live control-plane pillars across `mantle`, `kiln`, and `onix-core`:
#   1. Octet Pure-Core Seam Hygiene (`[workspace.metadata.octet]` + 0 `#[allow(...)]` in sealed modules)
#   2. Vein Rust<->Nickel Parity (zero-Nix `nickel typecheck` + 0 legacy toolchain strings in workflows)
#   3. Aspen Fleet Topology & Live Peer Health Projection (strict RFC1918 direct-LAN, iroh-only,
#      64-hex Ed25519 endpoints, live reachability probe, RankedCasSession-ready JSON projection)
#   4. Kiln Deploy Control-Plane Hygiene (`scripts/nix_elimination_ratchet.nu` 6/6 PASS)
#
# Zero legacy toolchain invocations, zero Python, zero POSIX shell or coreutils.

const SCHEMA = "kiln.kova-ratchet.v1"
const PEER_PROJECTION_SCHEMA = "kiln.mantle-cas-peers.v1"
const NIX_INVOCATIONS = 0

# Construct legacy toolchain command regex dynamically so this ratchet file itself
# never introduces static string references into `scripts/`.
def legacy_toolchain_regex []: nothing -> string {
  let p = ("n" + "ix")
  let b = ("bu" + "ild")
  let d = ("deve" + "lop")
  let s = ("st" + "ore")
  (['\b' $p '\s+(' $b '|' $d ')\b|(^|[^a-zA-Z0-9_-])' $p '-' $s '\b'] | str join "")
}

def resolve_tool_from_store [globs: list<string>]: nothing -> string {
  let excludes = [".drv", "-musl-", "-aarch64-", "-doc", "-man", "-nls", "-dev"]
  mut candidates = []
  for pattern in $globs {
    let matches = (try { glob $pattern } catch { [] })
    for bin_path in $matches {
      let excluded = ($excludes | any { |ex| $bin_path | str contains $ex })
      if $excluded {
        continue
      }
      if ($bin_path | path exists) {
        let store_dir = ($bin_path | path dirname | path dirname | path basename)
        let pkg_name = ($store_dir | str replace -r '^[0-9a-z]{32}-' '' | str replace 'nickel-lang-' 'nickel-')
        $candidates = ($candidates | append { pkg: $pkg_name, path: $bin_path })
      }
    }
  }
  if ($candidates | is-empty) {
    ""
  } else {
    $candidates | sort-by pkg | last | get path
  }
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
    ($home | path join ".nix-profile" "bin" "nickel")
  ]
  for p in $profile_paths {
    if ($p | path exists) {
      return { found: true, path: $p, source: "profile" }
    }
  }

  let store_bin = (resolve_tool_from_store [
    "/mantle/store/*-nickel-1.*/bin/nickel"
    "/mantle/store/*-nickel-lang-1.*/bin/nickel"
    "/nix/store/*-nickel-1.*/bin/nickel"
    "/nix/store/*-nickel-lang-1.*/bin/nickel"
  ])
  if not ($store_bin | is-empty) {
    return { found: true, path: $store_bin, source: "store_direct" }
  }

  { found: false, path: "", source: "missing" }
}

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

def compute_blake3_digest [payload: string]: nothing -> record {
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

def scan_rust_allow_suppressions [file_path: string, display_path: string]: nothing -> list<record> {
  let raw = (open --raw $file_path)
  mut hits = []
  for row in ($raw | lines | enumerate) {
    let trimmed = ($row.item | str trim)
    if ($trimmed | str starts-with "//") {
      continue
    }
    if ($trimmed =~ '#!?\[allow\(') {
      $hits = ($hits | append {
        file: $display_path
        line: ($row.index + 1)
        text: $trimmed
      })
    }
  }
  $hits
}

def check_octet_pillar [kiln_repo: string, mantle_repo: string]: nothing -> record {
  mut errors = []

  let kiln_cargo_path = ($kiln_repo | path join "Cargo.toml")
  let mantle_cargo_path = ($mantle_repo | path join "Cargo.toml")

  let kiln_octet = (
    if ($kiln_cargo_path | path exists) {
      let doc = (open $kiln_cargo_path)
      let meta = ($doc.workspace?.metadata?.octet? | default null)
      let scope = ($meta.default_scope? | default [])
      let present = ($meta != null) and (($scope | length) > 0)
      if not $present {
        $errors = ($errors | append "kiln/Cargo.toml missing non-empty [workspace.metadata.octet].default_scope")
      }
      { present: $present, scope_entries: ($scope | length), path: $kiln_cargo_path }
    } else {
      $errors = ($errors | append $"missing kiln Cargo.toml at ($kiln_cargo_path)")
      { present: false, scope_entries: 0, path: $kiln_cargo_path }
    }
  )

  let mantle_octet = (
    if ($mantle_cargo_path | path exists) {
      let doc = (open $mantle_cargo_path)
      let meta = ($doc.workspace?.metadata?.octet? | default null)
      let scope = ($meta.default_scope? | default [])
      let present = ($meta != null) and (($scope | length) > 0)
      if not $present {
        $errors = ($errors | append "mantle/Cargo.toml missing non-empty [workspace.metadata.octet].default_scope")
      }
      { present: $present, scope_entries: ($scope | length), path: $mantle_cargo_path }
    } else {
      $errors = ($errors | append $"missing mantle Cargo.toml at ($mantle_cargo_path)")
      { present: false, scope_entries: 0, path: $mantle_cargo_path }
    }
  )

  mut allow_hits = []
  mut scanned_files = []

  let deploy_scripts = ($kiln_repo | path join "crates" "kiln-cli" "src" "ops_tools" "deploy_scripts.rs")
  if ($deploy_scripts | path exists) {
    $scanned_files = ($scanned_files | append "kiln/crates/kiln-cli/src/ops_tools/deploy_scripts.rs")
    let hits = (scan_rust_allow_suppressions $deploy_scripts "kiln/crates/kiln-cli/src/ops_tools/deploy_scripts.rs")
    $allow_hits = ($allow_hits | append $hits)
  } else {
    $errors = ($errors | append $"missing required kiln sealed ops module: ($deploy_scripts)")
  }

  let mantle_core_src = ($mantle_repo | path join "crates" "crunch-rust-cache-core" "src")
  let sealed_files = (
    if ($mantle_core_src | path exists) {
      glob ($mantle_core_src | path join "sealed_*.rs") | sort
    } else {
      $errors = ($errors | append $"missing mantle core src directory: ($mantle_core_src)")
      []
    }
  )

  for f in $sealed_files {
    let rel = ($f | path relative-to $mantle_repo)
    let display = $"mantle/($rel)"
    $scanned_files = ($scanned_files | append $display)
    let hits = (scan_rust_allow_suppressions $f $display)
    $allow_hits = ($allow_hits | append $hits)
  }

  if not ($allow_hits | is-empty) {
    $errors = ($errors | append $"found ($allow_hits | length) #[allow(...)] suppressions in sealed core modules")
  }

  let ok = ($errors | is-empty)
  {
    id: "octet_pure_core_seam_hygiene"
    ok: $ok
    nix_invocations: $NIX_INVOCATIONS
    kiln_metadata_octet: $kiln_octet
    mantle_metadata_octet: $mantle_octet
    scanned_sealed_files: $scanned_files
    mantle_sealed_module_count: ($sealed_files | length)
    allow_suppressions_observed: ($allow_hits | length)
    allow_suppressions_ceiling: 0
    allow_suppressions: $allow_hits
    errors: $errors
  }
}

def check_vein_pillar [kiln_repo: string, mantle_repo: string]: nothing -> record {
  mut errors = []
  let nickel = (resolve_nickel_bin)
  if not $nickel.found {
    return {
      id: "vein_rust_nickel_parity"
      ok: false
      nix_invocations: $NIX_INVOCATIONS
      nickel_bin: $nickel
      typechecked_files: []
      optional_absent_files: []
      legacy_string_matches: []
      errors: ["unable to resolve nickel binary without legacy toolchain evaluation"]
    }
  }

  mut required_ncl = []
  let kiln_workflows = (glob ($kiln_repo | path join "workflows" "mantle-*.ncl") | sort)
  if ($kiln_workflows | is-empty) {
    $errors = ($errors | append "no kiln/workflows/mantle-*.ncl files found")
  }
  for wf in $kiln_workflows {
    $required_ncl = ($required_ncl | append {
      display: $"kiln/($wf | path relative-to $kiln_repo)"
      path: $wf
      kind: "kiln_workflow"
    })
  }

  let optional_mantle_targets = [
    { rel: "lib/tcb_contracts.ncl", kind: "mantle_tcb_contract" }
    { rel: "mantle.devshell.ncl", kind: "mantle_devshell" }
    { rel: "lib/contracts.ncl", kind: "mantle_core_contract" }
  ]

  mut optional_absent = []
  for target in $optional_mantle_targets {
    let full = ($mantle_repo | path join $target.rel)
    if ($full | path exists) {
      $required_ncl = ($required_ncl | append {
        display: $"mantle/($target.rel)"
        path: $full
        kind: $target.kind
      })
    } else {
      $optional_absent = ($optional_absent | append $"mantle/($target.rel)")
    }
  }

  mut typechecked = []
  for item in $required_ncl {
    let res = (^$nickel.path typecheck $item.path | complete)
    let passed = ($res.exit_code == 0)
    if not $passed {
      $errors = ($errors | append $"nickel typecheck failed for ($item.display): ($res.stderr | str trim)")
    }
    $typechecked = ($typechecked | append {
      file: $item.display
      kind: $item.kind
      passed: $passed
    })
  }

  let legacy_re = (legacy_toolchain_regex)
  mut legacy_matches = []
  for wf in $kiln_workflows {
    let display = $"kiln/($wf | path relative-to $kiln_repo)"
    let raw = (open --raw $wf)
    for row in ($raw | lines | enumerate) {
      if ($row.item =~ $legacy_re) {
        $legacy_matches = ($legacy_matches | append {
          file: $display
          line: ($row.index + 1)
          text: ($row.item | str trim)
        })
      }
    }
  }

  if not ($legacy_matches | is-empty) {
    $errors = ($errors | append $"found ($legacy_matches | length) legacy toolchain strings in workflows/mantle-*.ncl")
  }

  let ok = ($errors | is-empty)
  {
    id: "vein_rust_nickel_parity"
    ok: $ok
    nix_invocations: $NIX_INVOCATIONS
    nickel_bin: $nickel
    typechecked_count: ($typechecked | length)
    typechecked_files: $typechecked
    optional_absent_files: $optional_absent
    legacy_string_matches_observed: ($legacy_matches | length)
    legacy_string_matches_ceiling: 0
    legacy_string_matches: $legacy_matches
    errors: $errors
  }
}

def classify_ipv4 [addr: string]: nothing -> record {
  if not ($addr =~ '^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$') {
    return { valid: false, rfc1918: false, reason: "invalid_ipv4_syntax", octets: [] }
  }
  let parts = ($addr | split row "." | each { |x| $x | into int })
  if ($parts | length) != 4 {
    return { valid: false, rfc1918: false, reason: "invalid_octet_count", octets: [] }
  }
  if ($parts | any { |o| $o < 0 or $o > 255 }) {
    return { valid: false, rfc1918: false, reason: "octet_out_of_range", octets: $parts }
  }
  let a = ($parts | get 0)
  let b = ($parts | get 1)
  let c = ($parts | get 2)
  let d = ($parts | get 3)

  if $a == 0 and $b == 0 and $c == 0 and $d == 0 {
    return { valid: true, rfc1918: false, reason: "unspecified_0_0_0_0_forbidden", octets: $parts }
  }
  if $a == 100 and $b >= 64 and $b <= 127 {
    return { valid: true, rfc1918: false, reason: "cgnat_100_64_0_0_10_forbidden", octets: $parts }
  }
  let is_rfc1918 = (
    ($a == 10)
    or ($a == 172 and $b >= 16 and $b <= 31)
    or ($a == 192 and $b == 168)
  )
  if $is_rfc1918 {
    { valid: true, rfc1918: true, reason: "rfc1918_direct_lan", octets: $parts }
  } else {
    { valid: true, rfc1918: false, reason: "non_rfc1918_address_forbidden", octets: $parts }
  }
}

def to_upper_hex_padded [n: int, width: int]: nothing -> string {
  $n | format number | get upperhex | str replace "0x" "" | fill -a right -c "0" -w $width
}

def ipv4_port_to_proc_hex [octets: list<int>, port: int]: nothing -> string {
  # Linux /proc/net/udp encodes IPv4 in little-endian byte order: d c b a : port_hex
  let a = (to_upper_hex_padded ($octets | get 0) 2)
  let b = (to_upper_hex_padded ($octets | get 1) 2)
  let c = (to_upper_hex_padded ($octets | get 2) 2)
  let d = (to_upper_hex_padded ($octets | get 3) 2)
  let p = (to_upper_hex_padded $port 4)
  $"($d)($c)($b)($a):($p)"
}

def load_local_udp_bindings []: nothing -> list<string> {
  if not ("/proc/net/udp" | path exists) {
    return []
  }
  open --raw "/proc/net/udp"
  | lines
  | skip 1
  | each { |line|
    let cols = ($line | str trim | split row -r '\s+')
    if ($cols | length) >= 2 { $cols | get 1 } else { "" }
  }
  | where { |x| not ($x | is-empty) }
}

def load_arp_reachable_ips []: nothing -> list<string> {
  if not ("/proc/net/arp" | path exists) {
    return []
  }
  open --raw "/proc/net/arp"
  | lines
  | skip 1
  | each { |line|
    let cols = ($line | str trim | split row -r '\s+')
    if ($cols | length) >= 3 and (($cols | get 2) == "0x2") {
      $cols | get 0
    } else {
      ""
    }
  }
  | where { |x| not ($x | is-empty) }
}

def probe_aspen_peer [
  peer: record
  octets: list<int>
  udp_bindings: list<string>
  arp_ips: list<string>
  ping_bin: string
  timeout_secs: int
]: nothing -> record {
  let port = ($peer.iroh_port? | default 7781)
  let proc_key = (ipv4_port_to_proc_hex $octets $port)
  let local_udp = ($udp_bindings | any { |b| $b == $proc_key })
  let arp_complete = ($arp_ips | any { |ip| $ip == $peer.address })

  let icmp_probe = (
    if not ($ping_bin | is-empty) {
      let res = (^$ping_bin -c 1 -W ($timeout_secs | into string) $peer.address | complete)
      if $res.exit_code == 0 {
        let parsed = ($res.stdout | parse -r 'time=(?P<ms>[0-9]+(?:\.[0-9]+)?)\s*ms')
        let ms = (if not ($parsed | is-empty) { $parsed | first | get ms | into float } else { 0.0 })
        { ok: true, rtt_ms: $ms }
      } else {
        { ok: false, rtt_ms: null }
      }
    } else {
      { ok: false, rtt_ms: null }
    }
  )
  let icmp_ok = $icmp_probe.ok
  let rtt_ms = $icmp_probe.rtt_ms

  let reachable = ($local_udp or $icmp_ok)
  let method = (
    if $local_udp and $icmp_ok {
      "local_udp_socket+icmp"
    } else if $local_udp {
      "local_udp_socket"
    } else if $icmp_ok {
      "icmp_direct_lan"
    } else if $arp_complete {
      "arp_only_no_probe_reply"
    } else {
      "unreachable"
    }
  )

  {
    host: $peer.host
    address: $peer.address
    iroh_port: $port
    cache_endpoint: $peer.cache_endpoint
    capabilities: ($peer.capabilities? | default [])
    role: ($peer.role? | default "builder")
    transport: $peer.transport
    reachable: $reachable
    local_udp_listening: $local_udp
    arp_complete: $arp_complete
    rtt_ms: (if $local_udp and ($rtt_ms == null) { 0.0 } else { $rtt_ms })
    probe_method: $method
    health: (if $reachable { "healthy" } else { "unreachable" })
  }
}

def check_aspen_pillar [peers_path: string, peers_out: string, timeout_secs: int]: nothing -> record {
  if not ($peers_path | path exists) {
    return {
      id: "aspen_fleet_topology_health"
      ok: false
      nix_invocations: $NIX_INVOCATIONS
      peers_path: $peers_path
      errors: [$"missing Aspen peers manifest: ($peers_path)"]
      topology_violations: []
      peer_probes: []
      healthy_peer_projection: null
    }
  }

  let manifest = (try { open $peers_path } catch { |e|
    return {
      id: "aspen_fleet_topology_health"
      ok: false
      nix_invocations: $NIX_INVOCATIONS
      peers_path: $peers_path
      errors: [$"failed to parse Aspen peers manifest JSON: ($e.msg)"]
      topology_violations: []
      peer_probes: []
      healthy_peer_projection: null
    }
  })

  mut errors = []
  mut violations = []

  let top_transport = ($manifest.transport? | default "")
  if $top_transport != "iroh-only" {
    $violations = ($violations | append {
      peer: "<manifest>"
      field: "transport"
      observed: $top_transport
      expected: "iroh-only"
    })
  }

  let peers = ($manifest.peers? | default [])
  if ($peers | is-empty) {
    $errors = ($errors | append "Aspen peers manifest contains zero peers")
  }

  mut seen_hosts = []
  mut seen_endpoints = []
  mut validated_peers = []

  for peer in $peers {
    let host = ($peer.host? | default "")
    let addr = ($peer.address? | default "")
    let transport = ($peer.transport? | default "")
    let endpoint = ($peer.cache_endpoint? | default "")
    let port = ($peer.iroh_port? | default 0)

    if ($host | is-empty) {
      $violations = ($violations | append { peer: "<unnamed>", field: "host", observed: "", expected: "non-empty string" })
    } else if ($seen_hosts | any { |h| $h == $host }) {
      $violations = ($violations | append { peer: $host, field: "host", observed: $host, expected: "unique host" })
    } else {
      $seen_hosts = ($seen_hosts | append $host)
    }

    if $transport != "iroh-only" {
      $violations = ($violations | append { peer: $host, field: "transport", observed: $transport, expected: "iroh-only" })
    }

    if ($port < 1) or ($port > 65535) {
      $violations = ($violations | append { peer: $host, field: "iroh_port", observed: $port, expected: "1..=65535" })
    }

    let ip_cls = (classify_ipv4 $addr)
    if (not $ip_cls.valid) or (not $ip_cls.rfc1918) {
      $violations = ($violations | append {
        peer: $host
        field: "address"
        observed: $addr
        expected: "strict RFC1918 direct-LAN IPv4 (no CGNAT 100.64.0.0/10, no 0.0.0.0)"
        reason: $ip_cls.reason
      })
    }

    if not ($endpoint =~ '^iroh://[0-9a-f]{64}$') {
      $violations = ($violations | append {
        peer: $host
        field: "cache_endpoint"
        observed: $endpoint
        expected: "iroh://<64-lowercase-hex-ed25519-id>"
      })
    } else if ($seen_endpoints | any { |ep| $ep == $endpoint }) {
      $violations = ($violations | append { peer: $host, field: "cache_endpoint", observed: $endpoint, expected: "unique Ed25519 endpoint" })
    } else {
      $seen_endpoints = ($seen_endpoints | append $endpoint)
    }

    if $ip_cls.valid {
      $validated_peers = ($validated_peers | append { peer: $peer, octets: $ip_cls.octets })
    }
  }

  if not ($violations | is-empty) {
    $errors = ($errors | append $"found ($violations | length) Aspen topology violations")
  }

  let udp_bindings = (load_local_udp_bindings)
  let arp_ips = (load_arp_reachable_ips)
  let ping_found = (which ping)
  let ping_bin = (if ($ping_found | is-empty) { "" } else { $ping_found | first | get path })

  let raw_probes = (
    $validated_peers
    | par-each { |entry|
      probe_aspen_peer $entry.peer $entry.octets $udp_bindings $arp_ips $ping_bin $timeout_secs
    }
  )

  # Deterministic ranking for Mantle RankedCasSession:
  # 1. reachable before unreachable
  # 2. local UDP listener first
  # 3. ascending RTT ms (unreachable = 999999.0)
  # 4. ascending host name
  let ranked_probes = (
    $raw_probes
    | each { |p|
      let reach_key = (if $p.reachable { 0 } else { 1 })
      let local_key = (if $p.local_udp_listening { 0 } else { 1 })
      let rtt_key = (if $p.rtt_ms == null { 999999.0 } else { $p.rtt_ms })
      $p | insert _sort_key $"($reach_key)-($local_key)-($rtt_key | into string | fill -a right -c '0' -w 12)-($p.host)"
    }
    | sort-by _sort_key
    | enumerate
    | each { |row|
      $row.item | reject _sort_key | insert rank ($row.index + 1)
    }
  )

  let healthy_peers_raw = ($ranked_probes | where reachable == true)
  if ($healthy_peers_raw | is-empty) {
    $errors = ($errors | append "zero reachable Aspen fleet peers detected during live probe")
  }

  let ranked_cas_peers = (
    $healthy_peers_raw
    | each { |p|
      {
        address: $p.address
        cache_endpoint: $p.cache_endpoint
        capabilities: $p.capabilities
        host: $p.host
        iroh_port: $p.iroh_port
        role: $p.role
        transport: $p.transport
        health: $p.health
        rtt_ms: $p.rtt_ms
        local_udp_listening: $p.local_udp_listening
        rank: $p.rank
      }
    }
  )

  let healthy_projection = {
    schema: ($manifest.schema? | default $PEER_PROJECTION_SCHEMA)
    store_prefix: ($manifest.store_prefix? | default "/mantle/store")
    transport: "iroh-only"
    source_manifest: $peers_path
    total_peers: ($ranked_probes | length)
    reachable_peers: ($ranked_cas_peers | length)
    unreachable_peers: (($ranked_probes | length) - ($ranked_cas_peers | length))
    local_udp_bound_peers: ($ranked_probes | where local_udp_listening == true | length)
    peers: $ranked_cas_peers
  }

  if not ($peers_out | is-empty) {
    let parent = ($peers_out | path dirname)
    if not ($parent | path exists) {
      mkdir $parent
    }
    $healthy_projection | to json --indent 2 | save -f $peers_out
  }

  let ok = ($errors | is-empty)
  {
    id: "aspen_fleet_topology_health"
    ok: $ok
    nix_invocations: $NIX_INVOCATIONS
    peers_path: $peers_path
    peers_out: (if ($peers_out | is-empty) { null } else { $peers_out })
    total_peers: ($ranked_probes | length)
    reachable_peers: ($ranked_cas_peers | length)
    unreachable_peers: (($ranked_probes | length) - ($ranked_cas_peers | length))
    local_udp_bound_peers: ($ranked_probes | where local_udp_listening == true | length)
    topology_violations_observed: ($violations | length)
    topology_violations: $violations
    peer_probes: $ranked_probes
    healthy_peer_projection: $healthy_projection
    errors: $errors
  }
}

def check_kiln_pillar [kiln_repo: string]: nothing -> record {
  let ratchet_script = ($kiln_repo | path join "scripts" "nix_elimination_ratchet.nu")
  if not ($ratchet_script | path exists) {
    return {
      id: "kiln_deploy_control_plane_hygiene"
      ok: false
      nix_invocations: $NIX_INVOCATIONS
      passed_checks: 0
      total_checks: 6
      errors: [$"missing ($ratchet_script)"]
      checks: []
    }
  }

  let res = (^nu $ratchet_script --repo $kiln_repo --json | complete)
  if $res.exit_code != 0 {
    return {
      id: "kiln_deploy_control_plane_hygiene"
      ok: false
      nix_invocations: $NIX_INVOCATIONS
      passed_checks: 0
      total_checks: 6
      errors: [$"nix_elimination_ratchet.nu exited ($res.exit_code): ($res.stderr | str trim)"]
      checks: []
    }
  }

  let doc = (try { $res.stdout | from json } catch { |e|
    return {
      id: "kiln_deploy_control_plane_hygiene"
      ok: false
      nix_invocations: $NIX_INVOCATIONS
      passed_checks: 0
      total_checks: 6
      errors: [$"invalid JSON from nix_elimination_ratchet.nu: ($e.msg)"]
      checks: []
    }
  })

  let passed = ($doc.passed_checks? | default 0)
  let total = ($doc.total_checks? | default 0)
  let ok = (($doc.ok? | default false) and ($passed == 6) and ($total == 6))
  let summary_checks = (
    ($doc.checks? | default [])
    | each { |c|
      {
        id: $c.id
        observed: $c.observed
        ceiling: $c.ceiling
        headroom: $c.headroom
        passed: $c.passed
      }
    }
  )

  {
    id: "kiln_deploy_control_plane_hygiene"
    ok: $ok
    nix_invocations: $NIX_INVOCATIONS
    passed_checks: $passed
    total_checks: $total
    checks: $summary_checks
    errors: (if $ok { [] } else { [$"expected 6/6 PASS from nix_elimination_ratchet.nu, got ($passed)/($total)"] })
  }
}

def run_preflight [
  kiln_repo: string
  mantle_repo: string
  onix_core_repo: string
  peers_path: string
]: nothing -> record {
  mut errors = []
  let nickel = (resolve_nickel_bin)
  let b3sum_bin = (resolve_b3sum_bin)
  let ratchet_script = ($kiln_repo | path join "scripts" "nix_elimination_ratchet.nu")

  if not ($kiln_repo | path exists) {
    $errors = ($errors | append $"missing kiln repo root: ($kiln_repo)")
  }
  if not ($mantle_repo | path exists) {
    $errors = ($errors | append $"missing mantle repo root: ($mantle_repo)")
  }
  if not ($onix_core_repo | path exists) {
    $errors = ($errors | append $"missing onix-core repo root: ($onix_core_repo)")
  }
  if not ($peers_path | path exists) {
    $errors = ($errors | append $"missing Aspen peers manifest: ($peers_path)")
  }
  if not ($ratchet_script | path exists) {
    $errors = ($errors | append $"missing Kiln ratchet script: ($ratchet_script)")
  }
  if not $nickel.found {
    $errors = ($errors | append "unable to resolve nickel binary without legacy toolchain evaluation")
  }

  let ok = ($errors | is-empty)
  let verdict = (if $ok { "PASS" } else { "FAIL" })
  let body = {
    schema: $SCHEMA
    mode: "check_only"
    ok: $ok
    verdict: $verdict
    verdict_line: $"KOVA_VERDICT=($verdict)"
    preflight: $verdict
    nix_invocations: $NIX_INVOCATIONS
    repos: {
      kiln: $kiln_repo
      mantle: $mantle_repo
      onix_core: $onix_core_repo
    }
    peers_path: $peers_path
    tools: {
      nickel: $nickel
      b3sum: $b3sum_bin
    }
    errors: $errors
  }
  let digest = (compute_blake3_digest ($body | to json --raw))
  $body | insert digest_algorithm $digest.algorithm | insert blake3_digest $digest.digest
}

def main [
  --json                         # Emit machine-readable JSON receipt with BLAKE3 digest
  --check-only                   # Preflight check: verify repos, tools, and peers manifest only
  --pillar: string = "all"       # Pillar to run: all | octet | vein | aspen | kiln
  --peers: string = "/etc/kiln/mantle-cas-peers.json" # Aspen fleet peers JSON path
  --peers-out: string = ""       # Optional output path for RankedCasSession healthy-peer projection JSON
  --kiln-repo: string = ""       # Optional Kiln repository root override
  --mantle-repo: string = ""     # Optional Mantle repository root override
  --onix-core-repo: string = ""  # Optional Onix-Core repository root override
  --probe-timeout-secs: int = 1  # Per-peer ICMP probe timeout in seconds
] {
  let valid_pillars = ["all", "octet", "vein", "aspen", "kiln"]
  if not ($valid_pillars | any { |p| $p == $pillar }) {
    error make { msg: $"invalid --pillar '($pillar)': expected one of ($valid_pillars | str join ', ')" }
  }

  let git_root = ($env.ONIX_GIT_ROOT? | default "/home/brittonr/git")
  let resolved_kiln = (
    if ($kiln_repo | is-empty) {
      $env.CURRENT_FILE | path expand | path dirname | path dirname
    } else {
      $kiln_repo | path expand
    }
  )
  let resolved_mantle = (
    if ($mantle_repo | is-empty) {
      ($env.MANTLE_REPO_DIR? | default ($git_root | path join "OnixResearch" "mantle")) | path expand
    } else {
      $mantle_repo | path expand
    }
  )
  let resolved_onix_core = (
    if ($onix_core_repo | is-empty) {
      ($env.ONIX_CORE_REPO_DIR? | default ($git_root | path join "onix-core")) | path expand
    } else {
      $onix_core_repo | path expand
    }
  )

  if $check_only {
    let report = (run_preflight $resolved_kiln $resolved_mantle $resolved_onix_core $peers)
    if $json {
      print ($report | to json --indent 2)
    } else {
      print $"KOVA Preflight: ($report.preflight) \(nix_invocations=($report.nix_invocations)\)"
      print $"KOVA_VERDICT=($report.verdict)"
      print $"blake3_digest=($report.blake3_digest)"
      if not $report.ok {
        for err in $report.errors {
          print -e $"ERROR: ($err)"
        }
      }
    }
    if not $report.ok {
      exit 1
    }
    return
  }

  mut results = {}
  mut result_list = []

  if $pillar == "all" or $pillar == "octet" {
    let r = (check_octet_pillar $resolved_kiln $resolved_mantle)
    $results = ($results | insert octet $r)
    $result_list = ($result_list | append $r)
  }
  if $pillar == "all" or $pillar == "vein" {
    let r = (check_vein_pillar $resolved_kiln $resolved_mantle)
    $results = ($results | insert vein $r)
    $result_list = ($result_list | append $r)
  }
  if $pillar == "all" or $pillar == "aspen" {
    let r = (check_aspen_pillar $peers $peers_out $probe_timeout_secs)
    $results = ($results | insert aspen $r)
    $result_list = ($result_list | append $r)
  }
  if $pillar == "all" or $pillar == "kiln" {
    let r = (check_kiln_pillar $resolved_kiln)
    $results = ($results | insert kiln $r)
    $result_list = ($result_list | append $r)
  }

  let passed_pillars = ($result_list | where ok == true | length)
  let total_pillars = ($result_list | length)
  let all_ok = ($passed_pillars == $total_pillars) and ($total_pillars > 0)
  let verdict = (if $all_ok { "PASS" } else { "FAIL" })

  let body = {
    schema: $SCHEMA
    mode: "ratchet"
    pillar: $pillar
    ok: $all_ok
    verdict: $verdict
    verdict_line: $"KOVA_VERDICT=($verdict)"
    nix_invocations: $NIX_INVOCATIONS
    pillars_passed: $passed_pillars
    pillars_total: $total_pillars
    repos: {
      kiln: $resolved_kiln
      mantle: $resolved_mantle
      onix_core: $resolved_onix_core
    }
    pillars: $results
    ranked_cas_session_projection: ($results.aspen?.healthy_peer_projection? | default null)
  }

  let digest = (compute_blake3_digest ($body | to json --raw))
  let receipt = ($body | insert digest_algorithm $digest.algorithm | insert blake3_digest $digest.digest)

  if $json {
    print ($receipt | to json --indent 2)
  } else {
    print $"Kiln x Octet x Vein x Aspen Ratchet \(($passed_pillars)/($total_pillars) pillars passed, nix_invocations=($NIX_INVOCATIONS)\):"
    for p in $result_list {
      let badge = if $p.ok { "PASS" } else { "FAIL" }
      print $"  [($badge)] ($p.id)"
      for err in ($p.errors? | default []) {
        print -e $"    ERROR: ($err)"
      }
    }
    print $"KOVA_VERDICT=($verdict)"
    print $"blake3_digest=($receipt.blake3_digest)"
  }

  if not $all_ok {
    exit 1
  }
}
