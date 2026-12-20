//! Unit and CLI-dispatch tests for `kiln-fleet mantle-plan --local --input PATH`.

const EID_X86: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const EID_ARM: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const REPLAY_DIGEST: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn write_json(dir: &std::path::Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap_or_else(|error| unreachable!("{error}"));
    path.to_string_lossy().into_owned()
}

#[test]
fn mantle_plan_local_evaluates_all_four_planners_and_flake_replay_deterministically() {
    let flake_replay_raw = serde_json::json!({
        "schema": "mantle.flake-replay.v1",
        "target": "//crates/kiln-fleet:test",
        "test_name": "rollout_loop::tick_reconcile",
        "bundle_blake3": REPLAY_DIGEST,
        "replay_bundle_path": "/var/lib/mantle/replays/flake-42.tar.zst",
        "attempts": 2,
        "flaked_then_passed": true,
        "exit_code": 101,
        "seed": 777,
        "failure_summary": "transient timeout on shard 0"
    })
    .to_string();

    let payload = serde_json::json!({
        "host_facts": {
            "rust_cache_socket_present": true,
            "rustc_wrapper_path": "/nix/store/mantle/bin/mantle-rustc-wrapper",
            "state_dir": "/var/lib/mantle",
            "cas_peers_path": "/etc/kiln/mantle-cas-peers.json",
            "store_prefix": "/nix/store"
        },
        "blast_radius": {
            "changed_paths": ["crates/kiln-fleet/src/lib.rs"],
            "rdeps_targets": ["//crates/kiln-fleet:test", "//crates/kiln-cli:test"]
        },
        "test_cached": {
            "targets": ["//crates/kiln-fleet:test"],
            "shard_count": 4,
            "shard_index": 0,
            "flake_retries": 2,
            "flake_replay_output_path": "/var/lib/kiln/replays/run-1.json",
            "state_dir": "/var/lib/mantle"
        },
        "remote_route": {
            "target_arch": "aarch64-linux",
            "builders": [
                {
                    "machine": "aspen1",
                    "arch": "x86_64-linux",
                    "direct_lan_iroh_uri": format!("iroh://{EID_X86}@192.168.1.50:7781"),
                    "healthy": true,
                    "active_jobs": 0,
                    "max_jobs": 4
                },
                {
                    "machine": "mac-pro-arm",
                    "arch": "aarch64-linux",
                    "direct_lan_iroh_uri": format!("iroh://{EID_ARM}@10.10.0.22:7781"),
                    "healthy": true,
                    "active_jobs": 0,
                    "max_jobs": 2
                }
            ]
        },
        "flake_replay_json": flake_replay_raw
    })
    .to_string();

    let result = super::super::decode::mantle_plan::evaluate_mantle_plan_local(&payload)
        .unwrap_or_else(|error| unreachable!("expected valid mantle plan, got {error}"));

    assert_eq!(
        result.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.fleet-mantle-plan-local.v1")
    );
    assert_eq!(
        result.pointer("/attempt_env/rust_cache_enabled"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        result.pointer("/attempt_env/env/RUSTC_WRAPPER"),
        Some(&serde_json::json!(
            "/nix/store/mantle/bin/mantle-rustc-wrapper"
        ))
    );
    assert_eq!(
        result.pointer("/attempt_env/env/ONIX_MANTLE_STATE_DIR"),
        Some(&serde_json::json!("/var/lib/mantle"))
    );
    assert_eq!(
        result.pointer("/blast_radius/mode"),
        Some(&serde_json::json!("narrowed_by_rdeps"))
    );
    assert_eq!(
        result.pointer("/test_cached/flake_replay_schema"),
        Some(&serde_json::json!("mantle.flake-replay.v1"))
    );
    assert_eq!(
        result.pointer("/remote_route/selected_machine"),
        Some(&serde_json::json!("mac-pro-arm"))
    );
    assert_eq!(
        result.pointer("/remote_route/direct_lan_ipv4"),
        Some(&serde_json::json!("10.10.0.22"))
    );
    assert!(
        result
            .pointer("/flake_replay/cockpit_index_key")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|key| key.starts_with("blake3:"))
    );
    assert_eq!(result.get("non_claims"), Some(&serde_json::json!([])));

    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let input_path = write_json(dir.path(), "mantle-plan.json", &payload);
    assert_eq!(
        super::super::main_with(&super::args(&[
            "mantle-plan",
            "--local",
            "--input",
            &input_path,
        ])),
        super::super::EXIT_OK
    );
}

#[test]
fn mantle_plan_local_propagates_honest_blast_radius_non_claim_and_fail_open_env() {
    let payload = serde_json::json!({
        "host_facts": {
            "rust_cache_socket_present": false,
            "rustc_wrapper_path": "/nix/store/mantle/bin/mantle-rustc-wrapper",
            "state_dir": "/var/lib/mantle"
        },
        "blast_radius": {
            "changed_paths": ["crates/kiln-fleet/src/lib.rs"]
        }
    })
    .to_string();

    let result = super::super::decode::mantle_plan::evaluate_mantle_plan_local(&payload)
        .unwrap_or_else(|error| unreachable!("expected fallback plan, got {error}"));

    assert_eq!(
        result.pointer("/attempt_env/rust_cache_enabled"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(result.pointer("/attempt_env/env/RUSTC_WRAPPER"), None);
    assert_eq!(
        result.pointer("/blast_radius/mode"),
        Some(&serde_json::json!("full_workspace_fallback"))
    );
    assert_eq!(
        result.get("non_claims"),
        Some(&serde_json::json!([
            "mantle-query-unavailable-full-workspace-fallback"
        ]))
    );
}

#[test]
fn mantle_plan_local_rejects_cgnat_unspecified_unsafe_paths_empty_and_cli_usage_errors() {
    // 1. Tailscale CGNAT rejected fail-closed.
    let cgnat = serde_json::json!({
        "remote_route": {
            "target_arch": "x86_64-linux",
            "builders": [
                {
                    "machine": "ts-node",
                    "arch": "x86_64-linux",
                    "direct_lan_iroh_uri": format!("iroh://{EID_X86}@100.64.0.10:7781"),
                    "healthy": true,
                    "active_jobs": 0,
                    "max_jobs": 4
                }
            ]
        }
    })
    .to_string();
    let cgnat_err = super::super::decode::mantle_plan::evaluate_mantle_plan_local(&cgnat);
    assert!(matches!(
        cgnat_err,
        Err(ref val)
            if val.get("code").and_then(serde_json::Value::as_str) == Some("fleet_mantle_invalid")
                && val.pointer("/detail/tailscale_cgnat_disallowed/ip")
                    == Some(&serde_json::json!("100.64.0.10"))
    ));

    // 2. 0.0.0.0 rejected fail-closed.
    let zero = serde_json::json!({
        "remote_route": {
            "target_arch": "x86_64-linux",
            "builders": [
                {
                    "machine": "zero-node",
                    "arch": "x86_64-linux",
                    "direct_lan_iroh_uri": format!("iroh://{EID_X86}@0.0.0.0:7781"),
                    "healthy": true,
                    "active_jobs": 0,
                    "max_jobs": 4
                }
            ]
        }
    })
    .to_string();
    assert!(matches!(
        super::super::decode::mantle_plan::evaluate_mantle_plan_local(&zero),
        Err(ref val)
            if val.pointer("/detail/unspecified_endpoint/machine")
                == Some(&serde_json::json!("zero-node"))
    ));

    // 3. Empty object and unknown fields rejected fail-closed.
    assert!(matches!(
        super::super::decode::mantle_plan::evaluate_mantle_plan_local("{}"),
        Err(ref val) if val.get("code").and_then(serde_json::Value::as_str) == Some("fleet_mantle_input")
    ));
    assert!(matches!(
        super::super::decode::mantle_plan::evaluate_mantle_plan_local(r#"{"rogue": 1}"#),
        Err(ref val) if val.get("code").and_then(serde_json::Value::as_str) == Some("fleet_mantle_input")
    ));

    // 4. CLI exit codes for refused / usage / missing file.
    let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
    let cgnat_path = write_json(dir.path(), "cgnat.json", &cgnat);
    assert_eq!(
        super::super::main_with(&super::args(&[
            "mantle-plan",
            "--local",
            "--input",
            &cgnat_path,
        ])),
        super::super::EXIT_REFUSED
    );
    assert_eq!(
        super::super::main_with(&super::args(&["mantle-plan", "--input", &cgnat_path])),
        super::super::EXIT_USAGE
    );
    assert_eq!(
        super::super::main_with(&super::args(&[
            "mantle-plan",
            "--local",
            "--input",
            "/nonexistent/mantle-plan.json",
        ])),
        super::super::EXIT_REFUSED
    );
}
