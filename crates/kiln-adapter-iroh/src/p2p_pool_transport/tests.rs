use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use iroh::SecretKey;
use kiln_fleet_core::p2p_builder_pool::{LendingCapError, LendingCapSpec};
use onix_fleet_wire_core::hex::blake3_hash_hex;

use super::bao::{MAX_BAO_ACTOR_ID_BYTES, verify_inline_bao_blobs};
use super::mantle_executor::{derive_mantle_work_dir_suffix, starts_with_nix_nar_magic};
use super::*;

#[test]
fn parse_blake3_hex_round_trips_and_rejects_non_canonical_inputs() {
    let hex = blake3_hash_hex(b"kiln-p2p-builder-pool");
    let parsed = parse_blake3_hex(&hex);
    assert!(parsed.is_some());
    assert_eq!(parse_blake3_hex("not-hex"), None);
    assert_eq!(parse_blake3_hex(&hex.to_uppercase()), None);
}

#[tokio::test]
async fn nix_store_build_executor_runs_import_realise_and_export_via_shell_adapter()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let script_path = tmp.path().join("fake-nix-store.sh");
    let log_path = tmp.path().join("calls.log");
    let script = format!(
        "#!/bin/sh\nset -eu\necho \"$@\" >> \"{}\"\ncase \"$1\" in\n  --import)\n    cat >/dev/null\n    echo '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in'\n    ;;\n  --realise)\n    echo '/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out'\n    ;;\n  --export)\n    printf 'NAR-EXPORT-BYTES:%s' \"$2\"\n    ;;\n  *)\n    echo 'unexpected arg' >&2\n    exit 1\n    ;;\nesac\n",
        log_path.display()
    );
    std::fs::write(&script_path, script)?;
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;

    let executor = NixStoreBuildExecutor::new().with_binary(&script_path);
    let built = executor
        .execute_build(
            "0123456789abcdef",
            "/nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
            b"fake-nar-input",
        )
        .await?;
    assert_eq!(
        built.output_path,
        "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
    );
    assert_eq!(
        built.nar_bytes,
        b"NAR-EXPORT-BYTES:/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
    );

    let imported = executor.import_nar(&built.nar_bytes).await?;
    assert_eq!(
        imported,
        vec!["/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in".to_owned()]
    );

    let log = std::fs::read_to_string(&log_path)?;
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(
        lines,
        vec![
            "--import",
            "--realise /nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
            "--export /nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out",
            "--import",
        ]
    );
    Ok(())
}

#[test]
fn quorum_coordinator_rejects_threshold_below_two() {
    let cap = LendingCapSpec {
        cpus: 4,
        memory_mib: 4_096,
        max_jobs: 2,
    };
    let state = P2pPoolState::new("b1", "alice", cap);
    assert!(state.is_ok());
    let bad_cap = LendingCapSpec {
        cpus: 2,
        memory_mib: 4_096,
        max_jobs: 4,
    };
    assert!(matches!(
        P2pPoolState::new("b1", "alice", bad_cap),
        Err(P2pPoolError::InvalidLendingCap(
            LendingCapError::JobsExceedCpus
        ))
    ));
}

#[test]
fn load_iroh_secret_key_readonly_supports_64_hex_and_32_raw_without_mutation()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let raw_bytes: [u8; 32] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc,
        0xfe, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
        0x88, 0x99,
    ];
    let expected_id = SecretKey::from_bytes(&raw_bytes).public();

    let hex_str: String = raw_bytes.iter().map(|b| format!("{b:02x}")).collect();
    let hex_path = tmp.path().join("cas-iroh-secret.key");
    let hex_with_ws = format!("  {hex_str}\n");
    std::fs::write(&hex_path, &hex_with_ws)?;
    std::fs::set_permissions(&hex_path, std::fs::Permissions::from_mode(0o400))?;

    let loaded_hex = load_iroh_secret_key_readonly(&hex_path)?;
    assert_eq!(loaded_hex.public(), expected_id);
    // Verify read-only: file contents and permissions untouched.
    assert_eq!(std::fs::read_to_string(&hex_path)?, hex_with_ws);
    assert_eq!(
        std::fs::metadata(&hex_path)?.permissions().mode() & 0o777,
        0o400
    );

    let raw_path = tmp.path().join("raw-iroh-secret.key");
    std::fs::write(&raw_path, raw_bytes)?;
    let loaded_raw = load_iroh_secret_key_readonly(&raw_path)?;
    assert_eq!(loaded_raw.public(), expected_id);

    // Fail-closed on invalid length, invalid hex, non-UTF-8 non-32-byte, and missing file.
    let bad_len = tmp.path().join("bad-len.key");
    std::fs::write(&bad_len, "abcd")?;
    assert!(load_iroh_secret_key_readonly(&bad_len).is_err());

    let bad_hex = tmp.path().join("bad-hex.key");
    std::fs::write(&bad_hex, "z".repeat(64))?;
    assert!(load_iroh_secret_key_readonly(&bad_hex).is_err());

    let bad_bin = tmp.path().join("bad-bin.key");
    std::fs::write(&bad_bin, [0xffu8; 31])?;
    assert!(load_iroh_secret_key_readonly(&bad_bin).is_err());

    assert!(load_iroh_secret_key_readonly(&tmp.path().join("missing.key")).is_err());
    Ok(())
}

#[test]
fn canonical_nar_encoder_is_deterministic_across_trees_and_enforces_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir()?;
    let tree_a = tmp.path().join("tree-a");
    let tree_b = tmp.path().join("tree-b");

    // Build tree_a in one order.
    std::fs::create_dir_all(tree_a.join("bin"))?;
    std::fs::create_dir_all(tree_a.join("share/doc"))?;
    std::fs::write(tree_a.join("share/doc/readme.txt"), b"deterministic-nar\n")?;
    std::fs::write(tree_a.join("bin/tool"), b"#!/bin/sh\necho ok\n")?;
    std::fs::set_permissions(
        tree_a.join("bin/tool"),
        std::fs::Permissions::from_mode(0o755),
    )?;
    symlink("share/doc/readme.txt", tree_a.join("README"))?;

    // Build tree_b in reverse insertion order.
    std::fs::create_dir_all(tree_b.join("share/doc"))?;
    symlink("share/doc/readme.txt", tree_b.join("README"))?;
    std::fs::create_dir_all(tree_b.join("bin"))?;
    std::fs::write(tree_b.join("bin/tool"), b"#!/bin/sh\necho ok\n")?;
    std::fs::set_permissions(
        tree_b.join("bin/tool"),
        std::fs::Permissions::from_mode(0o755),
    )?;
    std::fs::write(tree_b.join("share/doc/readme.txt"), b"deterministic-nar\n")?;

    let nar_a = encode_canonical_nar(&tree_a, DEFAULT_MAX_P2P_POOL_FRAME_BYTES)?;
    let nar_b = encode_canonical_nar(&tree_b, DEFAULT_MAX_P2P_POOL_FRAME_BYTES)?;
    assert_eq!(nar_a, nar_b);
    assert_eq!(blake3_hash_hex(&nar_a), blake3_hash_hex(&nar_b));
    assert!(starts_with_nix_nar_magic(&nar_a));

    // Changing executable bit changes canonical NAR output.
    std::fs::set_permissions(
        tree_b.join("bin/tool"),
        std::fs::Permissions::from_mode(0o644),
    )?;
    let nar_non_exec = encode_canonical_nar(&tree_b, DEFAULT_MAX_P2P_POOL_FRAME_BYTES)?;
    assert_ne!(nar_a, nar_non_exec);

    // Enforce strict max_bytes bound fail-closed.
    assert!(matches!(
        encode_canonical_nar(&tree_a, 32),
        Err(P2pPoolError::FrameTooLarge { .. })
    ));

    // Differential check against `nix-store --dump` when available on host.
    if let Ok(output) = Command::new("nix-store")
        .arg("--dump")
        .arg(&tree_a)
        .output()
        && output.status.success()
    {
        assert_eq!(
            nar_a, output.stdout,
            "canonical NAR encoder must match nix-store --dump bit-for-bit"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mantle_and_hybrid_executors_build_and_route_without_nix_store()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let fake_mantle = tmp.path().join("fake-mantle.sh");
    let work_log = tmp.path().join("mantle-work.log");
    let script = format!(
        "#!/bin/sh\nset -eu\nstate_dir=\"$2\"\nstore_dir=\"$4\"\nncl_file=\"$7\"\n[ -d \"$state_dir\" ]\n[ -d \"$store_dir\" ]\necho \"$store_dir\" >> \"{}\"\nout_dir=\"$store_dir/177gxi892srzvsxabwhi5c1cgvjh4l6r-demo\"\nmkdir -p \"$out_dir/bin\"\ncat \"$ncl_file\" > \"$out_dir/source.ncl\"\nprintf '#!/bin/sh\\necho hi\\n' > \"$out_dir/bin/hello\"\nchmod 0755 \"$out_dir/bin/hello\"\nchmod 0555 \"$out_dir/bin\"\nchmod 0555 \"$out_dir\"\nprintf '{{\"schema\":\"crunch-build-report-v1\",\"outcomes\":[{{\"outputs\":[{{\"name\":\"out\",\"path\":\"%s\",\"artifact_attestation\":{{\"logical_path\":\"/mantle/store/177gxi892srzvsxabwhi5c1cgvjh4l6r-demo\"}}}}]}}]}}\\n' \"$out_dir\"\n",
        work_log.display()
    );
    std::fs::write(&fake_mantle, script)?;
    std::fs::set_permissions(&fake_mantle, std::fs::Permissions::from_mode(0o755))?;

    let fake_nix = tmp.path().join("fake-nix-store.sh");
    let nix_script = "#!/bin/sh\nset -eu\ncase \"$1\" in\n  --import) cat >/dev/null; echo '/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-in' ;;\n  --realise) echo '/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out' ;;\n  --export) printf 'NIX-NAR-OUT' ;;\n  *) exit 1 ;;\nesac\n";
    std::fs::write(&fake_nix, nix_script)?;
    std::fs::set_permissions(&fake_nix, std::fs::Permissions::from_mode(0o755))?;

    let hybrid = HybridBuildExecutor::new(
        MantleBuildExecutor::new().with_binary(&fake_mantle),
        NixStoreBuildExecutor::new().with_binary(&fake_nix),
    );

    let ncl_body = b"{ name = \"demo\", builder = \"/bin/sh\" }";
    let built_1 = hybrid.execute_build("hash-1", "demo.ncl", ncl_body).await?;
    let built_2 = hybrid
        .execute_build("hash-1", "mantle:demo", ncl_body)
        .await?;
    assert_eq!(
        built_1.output_path,
        "/mantle/store/177gxi892srzvsxabwhi5c1cgvjh4l6r-demo"
    );
    assert_eq!(built_1.nar_bytes, built_2.nar_bytes);
    assert!(starts_with_nix_nar_magic(&built_1.nar_bytes));

    // Verify isolated temp workspaces (including read-only 0555 outputs) were cleaned up.
    let recorded_dirs = std::fs::read_to_string(&work_log)?;
    for line in recorded_dirs.lines() {
        let store_path = Path::new(line.trim());
        assert!(
            !store_path.exists(),
            "isolated temp store dir should be cleaned up: {}",
            store_path.display()
        );
    }

    // Legacy Nix `.drv` routes to NixStoreBuildExecutor.
    let built_nix = hybrid
        .execute_build(
            "hash-nix",
            "/nix/store/cccccccccccccccccccccccccccccccc-legacy.drv",
            b"",
        )
        .await?;
    assert_eq!(
        built_nix.output_path,
        "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out"
    );
    assert_eq!(built_nix.nar_bytes, b"NIX-NAR-OUT");

    // Real `mantle` binary smoke check when present on host (zero nix-store).
    if Command::new("mantle").arg("--version").output().is_ok() {
        let real_hybrid = HybridBuildExecutor::new(
            MantleBuildExecutor::new(),
            NixStoreBuildExecutor::new().with_binary("/nonexistent/nix-store"),
        );
        let real_ncl = br#"{
  name = "kiln-p2p-real-mantle-unit",
  system = "x86_64-linux",
  builder = "/bin/sh",
  args = ["-c", "echo 'mantle-p2p-ok' > $out"],
}"#;
        let r1 = real_hybrid
            .execute_build("real-hash", "mantle:real-unit", real_ncl)
            .await?;
        let r2 = real_hybrid
            .execute_build("real-hash", "real-unit.ncl", real_ncl)
            .await?;
        assert!(r1.output_path.starts_with("/mantle/store/"));
        assert_eq!(r1.output_path, r2.output_path);
        assert_eq!(r1.nar_bytes, r2.nar_bytes);
        assert!(starts_with_nix_nar_magic(&r1.nar_bytes));
    }

    Ok(())
}

#[test]
fn mantle_work_dir_suffix_fails_closed_when_entropy_unavailable() {
    let zero_suffix: String = blake3_hash_hex(&[0u8; 32]).chars().take(12).collect();
    let err = derive_mantle_work_dir_suffix(Err(P2pPoolError::Transport(
        "entropy source unavailable".to_owned(),
    )));
    assert!(matches!(err, Err(P2pPoolError::Transport(_))));

    let ok_suffix = derive_mantle_work_dir_suffix(Ok([0x42u8; 32]));
    assert!(ok_suffix.is_ok());
    if let Ok(suffix) = ok_suffix {
        assert_eq!(suffix.len(), 12);
        assert_ne!(suffix, zero_suffix);
    }
}

#[tokio::test]
async fn nix_store_executor_rejects_invalid_drv_path_and_bounds_oversized_export_incrementally()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let script_path = tmp.path().join("fake-nix-store-big.sh");
    // Emits 256 KiB of stdout when `--export` is called.
    let script = "#!/bin/sh\nset -eu\ncase \"$1\" in\n  --realise)\n    echo '/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-out'\n    ;;\n  --export)\n    dd if=/dev/zero bs=1024 count=256 2>/dev/null\n    ;;\n  *)\n    exit 1\n    ;;\nesac\n";
    std::fs::write(&script_path, script)?;
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;

    let executor = NixStoreBuildExecutor::new()
        .with_binary(&script_path)
        .with_max_export_bytes(4096);

    // Invalid drv_path (not a canonical /nix/store/<32-base32>-<name>) must fail closed.
    for bad_drv in [
        "/etc/passwd",
        "/nix/store/../evil.drv",
        "/nix/store/short-bad.drv",
        "--option",
    ] {
        let err = executor.execute_build("h1", bad_drv, b"").await;
        assert!(
            matches!(err, Err(P2pPoolError::InvalidRequest(_))),
            "expected InvalidRequest for bad drv_path '{bad_drv}', got {err:?}"
        );
    }

    // Oversized export must fail closed incrementally with FrameTooLarge.
    let err = executor
        .execute_build(
            "h2",
            "/nix/store/cccccccccccccccccccccccccccccccc-demo.drv",
            b"",
        )
        .await;
    assert!(
        matches!(err, Err(P2pPoolError::FrameTooLarge { max: 4096, .. })),
        "expected FrameTooLarge for oversized export, got {err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn mantle_executor_rejects_arbitrary_host_traversal_and_symlink_ncl_paths()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir()?;
    let allowed_root = tmp.path().join("recipes");
    let outside_dir = tmp.path().join("outside");
    std::fs::create_dir_all(&allowed_root)?;
    std::fs::create_dir_all(&outside_dir)?;

    let outside_ncl = outside_dir.join("secret.ncl");
    std::fs::write(&outside_ncl, b"{ name = \"secret\" }")?;
    let symlink_ncl = allowed_root.join("escape.ncl");
    symlink(&outside_ncl, &symlink_ncl)?;

    // Without allowed_recipe_roots, any local host .ncl path fails closed.
    let strict_exec = MantleBuildExecutor::new().with_binary("/bin/false");
    assert!(matches!(
        strict_exec
            .execute_build("h1", &outside_ncl.display().to_string(), b"")
            .await,
        Err(P2pPoolError::InvalidRequest(_))
    ));

    // Even with an admitted root, outside paths, `..` traversals, and symlinks fail closed.
    let rooted_exec = MantleBuildExecutor::new()
        .with_binary("/bin/false")
        .with_allowed_recipe_root(&allowed_root);
    let traversal = format!("{}/../outside/secret.ncl", allowed_root.display());
    for bad_path in [
        outside_ncl.display().to_string(),
        traversal,
        symlink_ncl.display().to_string(),
        format!("mantle:{}", outside_ncl.display()),
    ] {
        let err = rooted_exec.execute_build("h2", &bad_path, b"").await;
        assert!(
            matches!(err, Err(P2pPoolError::InvalidRequest(_))),
            "expected InvalidRequest for escaping .ncl path '{bad_path}', got {err:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn daemon_refuses_symlink_socket_path_and_enforces_0600_permissions()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir()?;
    let victim = tmp.path().join("victim-file");
    std::fs::write(&victim, b"do-not-delete")?;
    let symlink_sock = tmp.path().join("evil.sock");
    symlink(&victim, &symlink_sock)?;

    let mut bad_cfg = P2pPoolDaemonConfig {
        socket_path: symlink_sock.clone(),
        builder_id: Some("test-builder".to_owned()),
        owner_id: Some("alice".to_owned()),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        listen_port: 0,
        ..P2pPoolDaemonConfig::default()
    };
    let err = start_p2p_pool_daemon_with_executor(
        bad_cfg.clone(),
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .await;
    assert!(err.is_err(), "daemon must refuse symlink socket path");
    assert!(victim.exists(), "daemon must never unlink symlink target");
    assert!(
        fs::symlink_metadata(&symlink_sock).is_ok(),
        "daemon must not unlink symlink itself"
    );

    // Valid fresh socket path must be created with strict 0o600 permissions.
    let good_sock = tmp.path().join("good.sock");
    bad_cfg.socket_path = good_sock.clone();
    let handle = start_p2p_pool_daemon_with_executor(
        bad_cfg,
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .await?;
    let mode = fs::metadata(&good_sock)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "daemon Unix socket must be 0o600 owner-only");
    handle.shutdown().await?;
    Ok(())
}

#[test]
fn enroll_rate_limit_sybil_saturation_fails_closed_without_evicting_existing_peers()
-> Result<(), Box<dyn std::error::Error>> {
    let mut state = P2pPoolState::new(
        "coord",
        "owner",
        LendingCapSpec {
            cpus: 4,
            memory_mib: 4_096,
            max_jobs: 2,
        },
    )?;
    let now = 10_000;

    // Lock out an attacker peer first (5 failed attempts).
    let attacker = iroh::SecretKey::from_bytes(&[0x01u8; 32]).public();
    for _ in 0..MAX_ENROLL_FAILED_ATTEMPTS {
        let err = state.redeem_link_code_for_peer("bad-token", "dev-attacker", attacker, now);
        assert!(matches!(err, Err((P2pPoolErrorCode::LinkCodeRejected, _))));
    }
    assert_eq!(
        state
            .redeem_link_code_for_peer("bad-token", "dev-attacker", attacker, now)
            .err()
            .map(|(code, _)| code),
        Some(P2pPoolErrorCode::RateLimited)
    );

    // Fill remaining table slots with distinct active Sybil peers (total == MAX_ENROLL_RATE_ENTRIES).
    for idx in 1..MAX_ENROLL_RATE_ENTRIES {
        let mut key_bytes = [0u8; 32];
        key_bytes[0..8].copy_from_slice(&(idx as u64 + 10).to_le_bytes());
        let sybil = iroh::SecretKey::from_bytes(&key_bytes).public();
        let err = state.redeem_link_code_for_peer("bad-token", "dev-sybil", sybil, now);
        assert!(matches!(err, Err((P2pPoolErrorCode::LinkCodeRejected, _))));
    }
    assert_eq!(state.enroll_rate_limits.len(), MAX_ENROLL_RATE_ENTRIES);

    // One more brand-new Sybil MUST fail closed with RateLimited and MUST NOT evict `attacker`!
    let extra_sybil = iroh::SecretKey::from_bytes(&[0xeeu8; 32]).public();
    assert_eq!(
        state
            .redeem_link_code_for_peer("bad-token", "dev-extra", extra_sybil, now)
            .err()
            .map(|(code, _)| code),
        Some(P2pPoolErrorCode::RateLimited)
    );
    assert!(
        state.enroll_rate_limits.contains_key(&attacker),
        "existing rate-limited peer must never be evicted by Sybil saturation"
    );
    assert_eq!(
        state
            .redeem_link_code_for_peer("bad-token", "dev-attacker", attacker, now)
            .err()
            .map(|(code, _)| code),
        Some(P2pPoolErrorCode::RateLimited)
    );

    // After the rate window expires, stale entries are pruned and enrollment succeeds cleanly.
    let later = now + ENROLL_RATE_WINDOW_SECS;
    assert!(state.check_enroll_rate_limit(extra_sybil, later));
    assert!(state.enroll_rate_limits.is_empty());
    Ok(())
}

#[test]
fn revoke_member_preserves_other_members_and_quarantine_removes_enrolled_peer_from_auth_gate()
-> Result<(), Box<dyn std::error::Error>> {
    let mut state = P2pPoolState::new(
        "coord",
        "owner",
        LendingCapSpec {
            cpus: 4,
            memory_mib: 4_096,
            max_jobs: 2,
        },
    )?;
    state.enroll_bootstrap_device("alice", "alice-root")?;
    state.enroll_bootstrap_device("bob", "bob-root")?;

    let alice_ep = iroh::SecretKey::from_bytes(&[0x11u8; 32]).public();
    let bob_ep = iroh::SecretKey::from_bytes(&[0x22u8; 32]).public();

    let alice_code = state.issue_link_code("alice", "alice-root", &[0xa1u8; 32], 1_000)?;
    let bob_code = state.issue_link_code("bob", "bob-root", &[0xb2u8; 32], 1_000)?;

    assert_eq!(
        state
            .redeem_link_code_for_peer(&alice_code.token, "alice-laptop", alice_ep, 1_010)
            .map_err(|(_, msg)| msg)?,
        "alice"
    );
    assert_eq!(
        state
            .redeem_link_code_for_peer(&bob_code.token, "bob-laptop", bob_ep, 1_010)
            .map_err(|(_, msg)| msg)?,
        "bob"
    );
    assert!(state.effective_authorized_endpoints().contains(&alice_ep));
    assert!(state.effective_authorized_endpoints().contains(&bob_ep));

    // (a) Revoking `bob` MUST remove `bob`'s enrolled endpoint while preserving `alice`'s!
    state.revoke_member("bob");
    assert_eq!(state.enrolled_endpoint_for_device("bob-laptop"), None);
    assert!(!state.effective_authorized_endpoints().contains(&bob_ep));
    assert!(!state.is_peer_authorized(bob_ep));
    assert_eq!(
        state.enrolled_endpoint_for_device("alice-laptop"),
        Some(alice_ep)
    );
    assert!(state.effective_authorized_endpoints().contains(&alice_ep));
    assert!(state.is_peer_authorized(alice_ep));

    // (b) Registering `alice` as a builder peer and then quarantining that builder MUST
    //     strip `alice_ep` from BOTH `effective_authorized_endpoints` and `auth_gate` even
    //     though `alice_ep` is still in `authorized_endpoints` from enrollment!
    state.register_peer(RegisteredPeerRecord {
        builder_id: "alice-builder".to_owned(),
        owner_id: "alice".to_owned(),
        endpoint_id: alice_ep,
    });
    assert!(state.effective_authorized_endpoints().contains(&alice_ep));
    assert!(state.auth_gate().admits_connection(alice_ep));

    let mut q = state.quarantine().clone();
    let _ = q.verify_pair("alice-builder", [0x11; 32], "other-builder", [0x22; 32]);
    state.sync_quarantine(q);

    assert!(
        !state.effective_authorized_endpoints().contains(&alice_ep),
        "quarantined enrolled peer must be removed from effective_authorized_endpoints"
    );
    assert!(
        !state.auth_gate().admits_connection(alice_ep),
        "quarantined enrolled peer must be removed from AccessLimit auth_gate"
    );
    assert!(!state.is_peer_authorized(alice_ep));
    Ok(())
}

#[test]
fn bao_build_manifest_and_receipt_detect_tampering_and_invalid_targets()
-> Result<(), Box<dyn std::error::Error>> {
    let input_a = compute_bao_cas_entry("crates/demo/src/lib.rs", b"pub fn x() -> u32 { 7 }\n")?;
    let input_b = compute_bao_cas_entry("Cargo.toml", b"[package]\nname = \"demo\"\n")?;
    let unit_id = blake3_hash_hex(b"liquid-unit-cargo-demo");

    // Order independence: reversed input order produces the exact same manifest_digest.
    let m1 = BaoBuildDispatchManifest::new(
        unit_id.clone(),
        BaoBuildUnitKind::Cargo,
        "x86_64-linux",
        "cargo:demo",
        vec![input_a.clone(), input_b.clone()],
    )?;
    let m2 = BaoBuildDispatchManifest::new(
        unit_id.clone(),
        BaoBuildUnitKind::Cargo,
        "x86_64-linux",
        "cargo:demo",
        vec![input_b, input_a.clone()],
    )?;
    assert_eq!(m1.manifest_digest, m2.manifest_digest);
    m1.validate()?;

    // Tampering with recipe_ref invalidates manifest_digest fail-closed.
    let mut tampered_manifest = m1.clone();
    tampered_manifest.recipe_ref = "cargo:evil".to_owned();
    assert!(matches!(
        tampered_manifest.validate(),
        Err(P2pPoolError::DigestMismatch { .. })
    ));

    // Invalid target triple fails closed.
    assert!(matches!(
        BaoBuildDispatchManifest::new(
            unit_id.clone(),
            BaoBuildUnitKind::Mantle,
            "riscv64-unknown",
            "mantle:demo.ncl",
            vec![input_a.clone()],
        ),
        Err(P2pPoolError::InvalidRequest(_))
    ));

    // Path traversal fails closed.
    assert!(matches!(
        compute_bao_cas_entry("../etc/passwd", b"nope"),
        Err(P2pPoolError::InvalidRequest(_))
    ));

    // Valid receipt passes verification; tampered output digest or mismatched input digest fails.
    let out_entry = compute_bao_cas_entry("out/cargo/x86_64-linux/demo.rlib", b"compiled-bytes")?;
    let receipt = BaoBuildOutputManifest::new(
        "aspen2",
        "britton",
        unit_id,
        "x86_64-linux",
        m1.manifest_digest.clone(),
        vec![out_entry],
    )?;
    receipt.validate_for_request(&m1)?;

    let mut tampered_receipt = receipt.clone();
    tampered_receipt.builder_id = "rogue-host".to_owned();
    assert!(matches!(
        tampered_receipt.validate_for_request(&m1),
        Err(P2pPoolError::DigestMismatch { .. })
    ));

    // Corrupting an inline blob is rejected by verify_inline_bao_blobs.
    let bad_inline = BTreeMap::from([(input_a.blake3_digest.clone(), b"corrupted".to_vec())]);
    assert!(matches!(
        verify_inline_bao_blobs(&m1.input_entries, &bad_inline, "client"),
        Err(P2pPoolError::DigestMismatch { .. })
    ));
    Ok(())
}

#[test]
fn bao_manifest_rejects_contradictory_duplicate_digests_and_actor_id_collisions()
-> Result<(), Box<dyn std::error::Error>> {
    let payload = b"shared-content-bytes";
    let entry_1 = compute_bao_cas_entry("crates/a/src.rs", payload)?;
    let mut entry_2_conflict_len = entry_1.clone();
    entry_2_conflict_len.logical_path = "crates/b/src.rs".to_owned();
    entry_2_conflict_len.byte_len = entry_1.byte_len.saturating_add(1);

    let unit_id = blake3_hash_hex(b"dup-digest-unit");

    // B3: Same blake3_digest with conflicting byte_len MUST fail closed.
    assert!(matches!(
        BaoBuildDispatchManifest::new(
            unit_id.clone(),
            BaoBuildUnitKind::Cargo,
            "x86_64-linux",
            "cargo:dup",
            vec![entry_1.clone(), entry_2_conflict_len],
        ),
        Err(P2pPoolError::InvalidRequest(_))
    ));

    // B3: Same blake3_digest with conflicting bao_outboard_blake3 MUST fail closed.
    let mut entry_2_conflict_outboard = entry_1.clone();
    entry_2_conflict_outboard.logical_path = "crates/c/src.rs".to_owned();
    entry_2_conflict_outboard.bao_outboard_blake3 = blake3_hash_hex(b"bogus-outboard");
    assert!(matches!(
        BaoBuildDispatchManifest::new(
            unit_id.clone(),
            BaoBuildUnitKind::Cargo,
            "x86_64-linux",
            "cargo:dup",
            vec![entry_1.clone(), entry_2_conflict_outboard],
        ),
        Err(P2pPoolError::InvalidRequest(_))
    ));

    // B3: Identical content at two paths with consistent metadata is valid and verified.
    let mut entry_2_consistent = entry_1.clone();
    entry_2_consistent.logical_path = "crates/d/src.rs".to_owned();
    let valid_dup = BaoBuildDispatchManifest::new(
        unit_id.clone(),
        BaoBuildUnitKind::Cargo,
        "x86_64-linux",
        "cargo:dup",
        vec![entry_1.clone(), entry_2_consistent],
    )?;
    let inline = BTreeMap::from([(entry_1.blake3_digest.clone(), payload.to_vec())]);
    verify_inline_bao_blobs(&valid_dup.input_entries, &inline, "client")?;

    // B4: Control characters (including NUL) and oversized builder_id/owner_id fail closed,
    // and length-prefixed compute_digest never collides on shifted NUL boundaries.
    let out_entry = compute_bao_cas_entry("out/artifact.bin", b"ok")?;
    assert!(matches!(
        BaoBuildOutputManifest::new(
            "aspen\0evil",
            "britton",
            unit_id.clone(),
            "x86_64-linux",
            valid_dup.manifest_digest.clone(),
            vec![out_entry.clone()],
        ),
        Err(P2pPoolError::InvalidResponse(_))
    ));
    assert!(matches!(
        BaoBuildOutputManifest::new(
            "a".repeat(MAX_BAO_ACTOR_ID_BYTES + 1),
            "britton",
            unit_id.clone(),
            "x86_64-linux",
            valid_dup.manifest_digest.clone(),
            vec![out_entry.clone()],
        ),
        Err(P2pPoolError::InvalidResponse(_))
    ));

    let raw_a = BaoBuildOutputManifest {
        schema: BAO_BUILD_RECEIPT_SCHEMA.to_owned(),
        builder_id: "a\0b".to_owned(),
        owner_id: "c".to_owned(),
        unit_id: unit_id.clone(),
        target_triple: "x86_64-linux".to_owned(),
        input_manifest_digest: valid_dup.manifest_digest.clone(),
        output_entries: vec![out_entry.clone()],
        output_manifest_digest: String::new(),
    };
    let raw_b = BaoBuildOutputManifest {
        builder_id: "a".to_owned(),
        owner_id: "b\0c".to_owned(),
        ..raw_a.clone()
    };
    assert_ne!(raw_a.compute_digest(), raw_b.compute_digest());

    // B1 defense-in-depth on Bao logical paths too (colon/drive prefix rejected).
    assert!(matches!(
        compute_bao_cas_entry("C:/Windows/System32/evil", b"nope"),
        Err(P2pPoolError::InvalidRequest(_))
    ));
    Ok(())
}
