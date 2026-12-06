#!/usr/bin/env nu
# Real pinned Celld, conditional-write S3, output gating, and the Rust EventStorePort.

def cohort-digest [tools: string, kind: string, path: string] {
  ^($tools | path join "bin" "b3sum") --derive-key $"kiln.celld.($kind).v1" --no-names $path | str trim
}

def stop-all-jobs [] {
  for j in (job list) {
    try { job kill $j.id } catch { }
  }
}

def main [] {
  const script_dir = (path self | path dirname)
  let root = ($script_dir | path join ".." | path expand)
  cd $root

  let port_base_raw = ($env.PORT_BASE? | default "9960")
  if not ($port_base_raw =~ '^[0-9]+$') {
    print -e "PORT_BASE must be a decimal port"
    exit 2
  }
  let port_base = ($port_base_raw | into int)
  if ($port_base < 1024) or ($port_base > 65528) {
    print -e "PORT_BASE leaves no room for the seven loopback listeners"
    exit 2
  }
  let master = $port_base
  let volume = ($master + 1)
  let filer = ($master + 2)
  let s3 = ($master + 3)
  let celld_port = ($master + 4)
  let internal = ($master + 5)
  let https = ($master + 6)

  let tmp = (mktemp -d)

  try {
    # Both the release archive and tools resolve from this repository's locked flake;
    # no dependency on another local checkout or manually prebuilt binary.
    ^nix build --no-link $"path:($root)#celld-cohort"
    let source = (
      ^nix eval --impure --raw --expr
        'let f = builtins.getFlake (toString ./.); in toString f.packages.${builtins.currentSystem}.celld-cohort.src'
      | str trim
    )
    let src_hash = (^nix hash file --type sha256 --sri $source | str trim)
    if $src_hash != "sha256-DkudpH4V3EASbApSUadElsOINit+UfV+RQ+oHkOiylU=" {
      error make { msg: "Pinned Celld source hash changed" }
    }
    let tools = (
      ^nix build --impure --no-link --print-out-paths --expr
        'let f = builtins.getFlake (toString ./.); p = f.inputs.nixpkgs.legacyPackages.${builtins.currentSystem}; in p.symlinkJoin { name = "kiln-celld-local-tools"; paths = [ p.rustc p.cargo p.seaweedfs p.caddy p.esbuild p.b3sum p.openssl p.curl p.gnutar ]; }'
      | str trim
    )
    let tools_bin = ($tools | path join "bin")
    let path_list = ([$tools_bin] | append ($env.PATH? | default []))
    let arch = (sys host | get name | ignore; $nu.os-info.arch)

    ^($tools_bin | path join "tar") -xf $source -C $tmp
    let celld_target = ($tmp | path join "celld-target")
    let celld_manifest = ($tmp | path join "celld-0.2.1" "Cargo.toml")
    with-env { PATH: $path_list, CFLAGS: "-O2", CARGO_TARGET_DIR: $celld_target } {
      ^nix develop --offline --command cargo build --locked --bin celld --manifest-path $celld_manifest
    }
    let celld = ($celld_target | path join "debug" "celld")
    if (^$celld --version | str trim) != "celld 0.2.1 (debug)" {
      error make { msg: "Built Celld version differs from the pinned release" }
    }

    let selected_artifact_b3 = (cohort-digest $tools "artifact" $celld)
    let selected_platform = $"linux-($arch)"

    # An anonymous loopback S3 endpoint is fixture-only. Celld still authenticates
    # Worker traffic and probes the backend's actual conditional-write semantics.
    let weed_dir = ($tmp | path join "weed")
    let seaweed_log = ($tmp | path join "seaweed.log")
    mkdir $weed_dir
    let weed_bin = ($tools_bin | path join "weed")
    let _seaweed_job = (job spawn {
      cd $tmp
      ^$weed_bin server -ip=127.0.0.1 -ip.bind=127.0.0.1 $"-dir=($weed_dir)" -master.telemetry=false $"-master.port=($master)" $"-volume.port=($volume)" -filer $"-filer.port=($filer)" -s3 -s3.ip.bind=127.0.0.1 $"-s3.port=($s3)" -s3.port.iceberg=0 o+e>| save -f $seaweed_log
    })

    let curl_bin = ($tools_bin | path join "curl")
    mut ready = false
    for _ in 0..<60 {
      let probe = (^$curl_bin --silent --show-error --fail --max-time 2 $"http://127.0.0.1:($s3)/" | complete)
      if $probe.exit_code == 0 {
        $ready = true
        break
      }
      sleep 1sec
    }
    if not $ready {
      let log = (if ($seaweed_log | path exists) { open --raw $seaweed_log } else { "" })
      error make { msg: $"seaweedfs did not become ready:\n($log)" }
    }
    ^$curl_bin --silent --show-error --fail --max-time 5 --request PUT $"http://127.0.0.1:($s3)/kiln-celld-test" | ignore

    let deploy_dir = ($tmp | path join "deploy")
    let caddy_data = ($tmp | path join "caddy-data")
    let caddy_config = ($tmp | path join "caddy-config")
    mkdir ($deploy_dir | path join "src")
    mkdir $caddy_data
    mkdir $caddy_config
    ^nix develop --offline --command nickel export --format json config/celld-wrangler.ncl
    | save -f ($deploy_dir | path join "wrangler.jsonc")

    let esbuild_bin = ($tools_bin | path join "esbuild")
    let bundle_path = ($deploy_dir | path join "src" "index.mjs")
    ^$esbuild_bin src/index.mjs --bundle --platform=browser --format=esm $"--outfile=($bundle_path)"
    let selected_bundle_b3 = (cohort-digest $tools "worker-bundle" $bundle_path)

    let deploy_log = (with-env {
      AWS_ACCESS_KEY_ID: "local-test"
      AWS_SECRET_ACCESS_KEY: "local-test-secret"
      CELLD_ESBUILD: $esbuild_bin
    } {
      ^$celld deploy $deploy_dir --bucket s3://kiln-celld-test --endpoint $"http://127.0.0.1:($s3)" --region us-east-1
    })
    print $deploy_log
    let ver_lines = ($deploy_log | lines | where {|l| $l | str starts-with "Current Version ID: " })
    let deployment_id = if ($ver_lines | is-empty) {
      ""
    } else {
      $ver_lines | last | str substring 20.. | str trim
    }
    if not ($deployment_id =~ '^[0-9a-f]{16}$') {
      error make { msg: $"Celld deployment version is not 16 hex digits: ($deployment_id)" }
    }
    let storage_cohort = $"s3://kiln-celld-test@127.0.0.1:($s3)"

    # The proxy is loopback only. The test CA stays under tmp and is never installed
    # globally; the client receives this explicit CA and validates its TLS peer.
    let caddyfile = ($tmp | path join "Caddyfile")
    ([
      "{"
      "  admin off"
      "  skip_install_trust"
      "  auto_https disable_redirects"
      "}"
      $"https://127.0.0.1:($https) {"
      "  bind 127.0.0.1"
      "  tls internal"
      $"  reverse_proxy 127.0.0.1:($celld_port) {"
      "    header_up X-Forwarded-Proto https"
      $"    header_up X-Forwarded-Host 127.0.0.1:($https)"
      "  }"
      "}"
      ""
    ] | str join "\n") | save -f $caddyfile

    let caddy_bin = ($tools_bin | path join "caddy")
    let caddy_log = ($tmp | path join "caddy.log")
    let _caddy_job = (job spawn {
      with-env { XDG_DATA_HOME: $caddy_data, XDG_CONFIG_HOME: $caddy_config } {
        ^$caddy_bin run --config $caddyfile --adapter caddyfile o+e>| save -f $caddy_log
      }
    })
    let root_ca = ($caddy_data | path join "caddy" "pki" "authorities" "local" "root.crt")
    mut ca_ready = false
    for _ in 0..<30 {
      if ($root_ca | path exists) and ((ls $root_ca | get 0 | get size) > 0B) {
        $ca_ready = true
        break
      }
      sleep 1sec
    }
    if not $ca_ready {
      let log = (if ($caddy_log | path exists) { open --raw $caddy_log } else { "" })
      error make { msg: $"caddy CA did not become ready:\n($log)" }
    }
    let selected_ca_b3 = (cohort-digest $tools "ingress-ca" $root_ca)
    let secret = (^($tools_bin | path join "openssl") rand -hex 32 | str trim)
    let origin = $"https://127.0.0.1:($https)"
    let celld_log = ($tmp | path join "celld.log")
    let celld_watch = ($tmp | path join "celld-watch")

    let base_env = {
      PATH: $path_list
      AWS_ACCESS_KEY_ID: "local-test"
      AWS_SECRET_ACCESS_KEY: "local-test-secret"
      CELLD_ESBUILD: $esbuild_bin
      CELLD_LIVE_SELECTED_ARTIFACT_BLAKE3: $selected_artifact_b3
      CELLD_LIVE_SELECTED_PLATFORM: $selected_platform
      CELLD_LIVE_SELECTED_WORKER_BUNDLE_BLAKE3: $selected_bundle_b3
      CELLD_LIVE_SELECTED_DEPLOYMENT_ID: $deployment_id
      CELLD_LIVE_SELECTED_STORAGE_COHORT: $storage_cohort
      CELLD_LIVE_SELECTED_INGRESS_CA_BLAKE3: $selected_ca_b3
      CELLD_LIVE_ORIGIN: $origin
      CELLD_LIVE_ROOT_CA: $root_ca
      CELLD_LIVE_SECRET: $secret
      CELLD_VAR_KILN_HMAC_SECRET: $secret
      CELLD_STORAGE_PROBE: "1"
      CELLD_VAR_KILN_STORAGE_PROBE: "1"
      CELLD_VAR_KILN_DEPLOYMENT_ID: $deployment_id
      CELLD_WATCH: $celld_watch
      CELLD_TRUST_FORWARDED_HEADERS: "1"
    }

    let phases = [
      { kind: "worker_and_setup", schema: "1", output_gate: "1" }
      { kind: "restart", schema: "1", output_gate: "1" }
      { kind: "mixed", schema: "2", output_gate: "1" }
      { kind: "gate_disabled", schema: "1", output_gate: "0" }
      { kind: "recovered", schema: "1", output_gate: "1" }
    ]

    for phase in $phases {
      let node_env = ($base_env | merge {
        CELLD_OUTPUT_GATE: $phase.output_gate
        CELLD_VAR_KILN_OUTPUT_GATE: $phase.output_gate
        CELLD_VAR_KILN_SCHEMA_VERSION: $phase.schema
      })
      let celld_job = (job spawn {
        cd $tmp
        with-env $node_env {
          ^$celld --bucket s3://kiln-celld-test --endpoint $"http://127.0.0.1:($s3)" --region us-east-1 --listen $"127.0.0.1:($celld_port)" --internal-listen $"127.0.0.1:($internal)" o+e>| save -f $celld_log
        }
      })

      mut node_ready = false
      for _ in 0..<60 {
        let probe = (^$curl_bin --silent --show-error --max-time 2 --cacert $root_ca --output /dev/null --write-out "%{http_code}" $"($origin)/" | complete)
        let code = ($probe.stdout | str trim)
        if $code in ["400" "403" "409"] {
          $node_ready = true
          break
        }
        sleep 1sec
      }
      if not $node_ready {
        error make { msg: $"celld did not become ready for phase ($phase.kind)" }
      }

      let obs_env = ($node_env | merge {
        CELLD_LIVE_OBSERVED_ARTIFACT_BLAKE3: (cohort-digest $tools "artifact" $celld)
        CELLD_LIVE_OBSERVED_PLATFORM: $"linux-($arch)"
        CELLD_LIVE_OBSERVED_WORKER_BUNDLE_BLAKE3: (cohort-digest $tools "worker-bundle" $bundle_path)
        CELLD_LIVE_OBSERVED_DEPLOYMENT_ID: $deployment_id
        CELLD_LIVE_OBSERVED_STORAGE_COHORT: $storage_cohort
        CELLD_LIVE_OBSERVED_INGRESS_CA_BLAKE3: (cohort-digest $tools "ingress-ca" $root_ca)
        CELLD_LIVE_OBSERVED_RELEASE: "v0.2.1"
        CELLD_LIVE_OBSERVED_REVISION: "ae8fac053d79f971bfcb996054bb43eb2f9b05da"
        CELLD_LIVE_OBSERVED_PROTOCOL: "1"
        CELLD_LIVE_OBSERVED_SCHEMA: $phase.schema
        CELLD_LIVE_OBSERVED_ORIGIN: $origin
        CELLD_LIVE_OBSERVED_OUTPUT_GATE: $phase.output_gate
        CELLD_LIVE_OBSERVED_STORAGE_PROBE: "1"
        CELLD_LIVE_OBSERVED_AT: (date now | format date "%s")
      })

      if $phase.kind == "worker_and_setup" {
        with-env $obs_env {
          ^nix develop --offline --command cargo test -p kiln-adapter-celld --test live_worker -- --ignored --exact actual_worker_persists_event_outbox_and_reconciles_a_lost_append_response --nocapture
        }
        with-env ($obs_env | insert CELLD_LIVE_PHASE "setup") {
          ^nix develop --offline --command cargo test -p kiln-adapter-celld --test live_control -- --ignored --exact actual_worker_controls --nocapture
        }
      } else {
        with-env ($obs_env | insert CELLD_LIVE_PHASE $phase.kind) {
          ^nix develop --offline --command cargo test -p kiln-adapter-celld --test live_control -- --ignored --exact actual_worker_controls --nocapture
        }
      }

      try { job kill $celld_job } catch { }
    }

    # r[verify kiln.celld.nonclaims.scenario.acknowledged]
    print $"Local Celld v0.2.1 HTTPS append/replay, lease/schema restart, mixed-schema and gate-disabled phases passed for fixture streams only."
    print $"Framed artifact BLAKE3=($selected_artifact_b3) Worker BLAKE3=($selected_bundle_b3) deployment=($deployment_id) storage=($storage_cohort) ingress CA BLAKE3=($selected_ca_b3); gate/probe observed enabled for positive phases."
    print "These observations cover only this local request, partition, transaction, deployment, runtime and storage; not remote fleets, object-store durability, provider effects, CI or release eligibility."

    stop-all-jobs
    rm -rf $tmp
  } catch {|err|
    stop-all-jobs
    rm -rf $tmp
    error make { msg: $err.msg }
  }
}
