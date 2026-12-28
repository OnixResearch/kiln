use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use iroh::SecretKey;
use kiln_adapter_iroh::{
    ConvergenceBlockReason, ConvergenceDeferReason, DEFAULT_MAX_FUTURE_SKEW_MS,
    DEFAULT_MAX_TELEMETRY_AGE_MS, DEFAULT_MIN_FREE_BYTES, DiskHealthStatus, FleetStateError,
    LIVE_HOST_TELEMETRY_SCHEMA, LiveHostTelemetry, VerifyDispatchError,
    ed25519_public_key_hex_from_seed, ed25519_signing_key_from_iroh, sign_live_telemetry,
};

use super::super::*;
use super::support::{
    CURRENT_GEN_PATH, MockConvergeHostPort, TARGET_GEN_PATH, build_valid_qemu_receipt, hash_of,
    make_desired_envelope, make_signed_live,
};
use crate::ops_tools::common::test_helpers::ScopedTempDir;
use crate::ops_tools::iroh_converge::parse_iroh_fleet_config;

#[test]
fn reconcile_tick_happy_path_and_fail_closed_receipt_and_enospc_gates()
-> Result<(), ConvergeDaemonError> {
    let auth_seed = [31u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let mut trusted = BTreeSet::new();
    let _ins = trusted.insert(auth_pub);

    let host_secret = SecretKey::from_bytes(&[32u8; 32]);
    let host_id = host_secret.public().to_string();
    let now_ms = 1_760_000_000_000u64;
    let gib = DEFAULT_MIN_FREE_BYTES;

    let target_gen_b3 = hash_of("target-gen-v10");
    let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
    let desired = make_desired_envelope(
        &host_id,
        &target_gen_b3,
        &valid_receipt.receipt_blake3,
        &auth_seed,
        now_ms,
    )?;
    let live_ok = make_signed_live(
        &host_secret,
        hash_of("old-gen-v9"),
        40 * gib,
        100 * gib,
        now_ms,
    )?;
    let port = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen-v9"),
        40 * gib,
        100 * gib,
        now_ms,
    );

    // 1. Missing QEMU receipt fails closed (0 fetches, 0 activations).
    let missing_res = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 1,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_ok,
            qemu_receipt: None,
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    );
    assert!(matches!(
        missing_res,
        Err(ConvergeDaemonError::MissingQemuReceipt { .. })
    ));
    assert_eq!(port.counts().ok(), Some((0, 0)));

    // 2. Spoofed / tampered receipt JSON fails closed with ReceiptBlake3Mismatch.
    let mut tampered_receipt = valid_receipt.clone();
    tampered_receipt.receipt_json = tampered_receipt
        .receipt_json
        .replace("gate_1_kernel_boot", "gate_1_tampered");
    let tampered_res = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 2,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_ok,
            qemu_receipt: Some(&tampered_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    );
    assert!(matches!(
        tampered_res,
        Err(ConvergeDaemonError::VerifyReceipt(
            VerifyDispatchError::ReceiptBlake3Mismatch { .. }
        ))
    ));
    assert_eq!(port.counts().ok(), Some((0, 0)));

    // 3. Receipt with passed == false fails closed even when receipt_blake3 matches.
    let failed_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, false)?;
    let desired_failed = make_desired_envelope(
        &host_id,
        &target_gen_b3,
        &failed_receipt.receipt_blake3,
        &auth_seed,
        now_ms,
    )?;
    let failed_res = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 3,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired_failed,
            live: &live_ok,
            qemu_receipt: Some(&failed_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    );
    assert!(matches!(
        failed_res,
        Err(ConvergeDaemonError::ReceiptNotPassed { .. })
    ));
    assert_eq!(port.counts().ok(), Some((0, 0)));

    // 4. ENOSPC disk headroom (92% used) blocks without fetching or activating.
    let live_enospc = make_signed_live(
        &host_secret,
        hash_of("old-gen-v9"),
        8 * gib,
        100 * gib,
        now_ms,
    )?;
    let blocked = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 4,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_enospc,
            qemu_receipt: Some(&valid_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    )?;
    assert_eq!(
        blocked.disk_health.status,
        DiskHealthStatus::CriticalEnospcRisk
    );
    assert!(!blocked.fetched_closure);
    assert!(!blocked.activated_generation);
    assert!(matches!(
        blocked.status,
        ConvergeTickStatus::Blocked {
            reason: ConvergenceBlockReason::DiskHeadroomInsufficient { used_pct: 92, .. }
        }
    ));
    assert_eq!(port.counts().ok(), Some((0, 0)));

    // 5. Same store path is AlreadyConverged even if generation hash differs (no re-switch loop).
    let live_same_path = sign_live_telemetry(
        LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            endpoint_id: host_id.clone(),
            current_gen_store_path: TARGET_GEN_PATH.to_owned(),
            current_gen_blake3: hash_of("different-hash-convention"),
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes: 40 * gib,
            disk_total_bytes: 100 * gib,
            failed_units: Vec::new(),
            raft_commit_index: Some(99),
            reported_ms: now_ms,
        },
        &ed25519_signing_key_from_iroh(&host_secret),
    )?;
    let same_path_outcome = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 5,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_same_path,
            qemu_receipt: Some(&valid_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    )?;
    assert_eq!(
        same_path_outcome.status,
        ConvergeTickStatus::AlreadyConverged
    );
    assert_eq!(port.counts().ok(), Some((0, 0)));

    // 6. Happy path with healthy disk + verified QEMU Gate 1-10 receipt -> Applied!
    let applied = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 6,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_ok,
            qemu_receipt: Some(&valid_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    )?;
    assert!(applied.receipt_verified);
    assert!(applied.fetched_closure);
    assert!(applied.activated_generation);
    assert_eq!(
        applied.status,
        ConvergeTickStatus::Applied {
            generation_store_path: TARGET_GEN_PATH.to_owned(),
            generation_blake3: target_gen_b3,
            receipt_blake3: valid_receipt.receipt_blake3,
        }
    );
    assert_eq!(port.counts().ok(), Some((1, 1)));
    assert_eq!(port.recorded_pending_count().ok(), Some(1));
    Ok(())
}

#[test]
fn manifest_fleet_readiness_enforces_raft_quorum_majority_and_wave_gating()
-> Result<(), ConvergeDaemonError> {
    let k1 = SecretKey::from_bytes(&[91u8; 32]);
    let k2 = SecretKey::from_bytes(&[92u8; 32]);
    let k3 = SecretKey::from_bytes(&[93u8; 32]);
    let e1 = k1.public().to_string();
    let e2 = k2.public().to_string();
    let e3 = k3.public().to_string();
    let auth_seed = [94u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let now_ms = 1_760_000_500_000u64;
    let gib = DEFAULT_MIN_FREE_BYTES;

    let manifest_json = serde_json::json!({
        "schema": "onix.iroh-fleet.v1",
        "host": "aspen2",
        "trusted_authority_keys": [auth_pub],
        "peers": [
            { "host": "aspen1", "endpoint_id": e1, "raft_voter": true, "rollout_wave": 0 },
            { "host": "aspen2", "endpoint_id": e2, "raft_voter": true, "rollout_wave": 1 },
            { "host": "aspen3", "endpoint_id": e3, "raft_voter": true, "rollout_wave": 2 }
        ]
    })
    .to_string();
    let fleet = parse_iroh_fleet_config(&manifest_json).map_err(|err| {
        ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        }
    })?;
    let readiness_strict = ManifestFleetReadiness::from_fleet_config(
        &fleet,
        RaftQuorumPolicy::RequireRaftCommitIndex,
        DEFAULT_MAX_TELEMETRY_AGE_MS,
        DEFAULT_MAX_FUTURE_SKEW_MS,
    )?;
    let readiness_health_only = ManifestFleetReadiness::from_fleet_config(
        &fleet,
        RaftQuorumPolicy::PeerHealthMajorityOnly,
        DEFAULT_MAX_TELEMETRY_AGE_MS,
        DEFAULT_MAX_FUTURE_SKEW_MS,
    )?;

    let mut live_map = BTreeMap::new();
    let desired_empty = BTreeMap::new();
    // 0/3 voters -> Unhealthy.
    assert_eq!(
        readiness_strict.quorum_status(now_ms, &live_map),
        QuorumStatus::Unhealthy
    );
    // Wave 1 blocked because wave-0 peer aspen1 has no live telemetry.
    assert_eq!(
        readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_empty),
        WaveGateStatus::EarlierWavesPending
    );

    let live1 = make_signed_live(&k1, hash_of("g1"), 50 * gib, 100 * gib, now_ms)?;
    let _prev = live_map.insert(e1.clone(), live1);
    // 1/3 voters -> still Unhealthy (not a strict majority).
    assert_eq!(
        readiness_strict.quorum_status(now_ms, &live_map),
        QuorumStatus::Unhealthy
    );

    let live2 = make_signed_live(&k2, hash_of("g1"), 50 * gib, 100 * gib, now_ms)?;
    let _prev = live_map.insert(e2.clone(), live2);
    // 2/3 voters healthy with commit index -> Healthy!
    assert_eq!(
        readiness_strict.quorum_status(now_ms, &live_map),
        QuorumStatus::Healthy
    );
    // Earlier-wave peer aspen1 with NO verified_desired entry fails closed (EarlierWavesPending)!
    assert_eq!(
        readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_empty),
        WaveGateStatus::EarlierWavesPending
    );

    // When wave-0 peer aspen1 has a verified_desired matching its live gen -> Wave 1 Ready!
    let mut desired_converged = BTreeMap::new();
    let d1_same = make_desired_envelope(&e1, &hash_of("g1"), &hash_of("r1"), &auth_seed, now_ms)?;
    let _prev = desired_converged.insert(e1.clone(), d1_same);
    assert_eq!(
        readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_converged),
        WaveGateStatus::Ready
    );

    // If wave-0 peer aspen1 has a newer desired generation not yet converged -> Wave 1 Pending!
    let mut desired_pending = BTreeMap::new();
    let d1 = make_desired_envelope(&e1, &hash_of("g2-new"), &hash_of("r2"), &auth_seed, now_ms)?;
    let _prev = desired_pending.insert(e1.clone(), d1);
    assert_eq!(
        readiness_strict.wave_gate_status(1, now_ms, &live_map, &desired_pending),
        WaveGateStatus::EarlierWavesPending
    );

    // Feed SystemConvergeHostPort-shaped telemetry (raft_commit_index: None and failed_units parsed
    // from systemctl --failed) into both quorum policies!
    let mut no_raft_live = BTreeMap::new();
    let sys_live1 = sign_live_telemetry(
        LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            endpoint_id: e1.clone(),
            current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
            current_gen_blake3: compute_generation_path_blake3(CURRENT_GEN_PATH)?,
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes: 50 * gib,
            disk_total_bytes: 100 * gib,
            failed_units: parse_systemctl_failed_units(""),
            raft_commit_index: None,
            reported_ms: now_ms,
        },
        &ed25519_signing_key_from_iroh(&k1),
    )?;
    let sys_live2 = sign_live_telemetry(
        LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "aspen2".to_owned(),
            endpoint_id: e2.clone(),
            current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
            current_gen_blake3: compute_generation_path_blake3(CURRENT_GEN_PATH)?,
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes: 50 * gib,
            disk_total_bytes: 100 * gib,
            failed_units: parse_systemctl_failed_units(""),
            raft_commit_index: None,
            reported_ms: now_ms,
        },
        &ed25519_signing_key_from_iroh(&k2),
    )?;
    let _p1 = no_raft_live.insert(e1, sys_live1);
    let _p2 = no_raft_live.insert(e2.clone(), sys_live2);
    // RequireRaftCommitIndex blocks when raft_commit_index is None; PeerHealthMajorityOnly passes!
    assert_eq!(
        readiness_strict.quorum_status(now_ms, &no_raft_live),
        QuorumStatus::Unhealthy
    );
    assert_eq!(
        readiness_health_only.quorum_status(now_ms, &no_raft_live),
        QuorumStatus::Healthy
    );

    // If a voter reports a failed unit via systemctl --failed, even PeerHealthMajorityOnly drops quorum!
    let parsed_failed = parse_systemctl_failed_units(
        "onixos-boot-bless.service loaded failed failed OnixOS Boot Blessing\n",
    );
    assert_eq!(parsed_failed, vec!["onixos-boot-bless.service".to_owned()]);
    let unhealthy_live2 = sign_live_telemetry(
        LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "aspen2".to_owned(),
            endpoint_id: e2.clone(),
            current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
            current_gen_blake3: compute_generation_path_blake3(CURRENT_GEN_PATH)?,
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes: 50 * gib,
            disk_total_bytes: 100 * gib,
            failed_units: parsed_failed,
            raft_commit_index: Some(100),
            reported_ms: now_ms,
        },
        &ed25519_signing_key_from_iroh(&k2),
    )?;
    let _p3 = no_raft_live.insert(e2, unhealthy_live2);
    assert_eq!(
        readiness_health_only.quorum_status(now_ms, &no_raft_live),
        QuorumStatus::Unhealthy
    );
    Ok(())
}

#[test]
fn system_port_gc_lock_receipt_loader_watermark_and_cli_validation_fail_closed()
-> Result<(), ConvergeDaemonError> {
    let dir = ScopedTempDir::new("kiln-converged-sysport", "unit").map_err(|detail| {
        ConvergeDaemonError::Io {
            path: "tempdir".to_owned(),
            detail,
        }
    })?;

    // 1. Exclusive GC lock mutual exclusion.
    let lock_path = dir.path.join("onix-gc.lock");
    let guard1 = ConvergenceLockGuard::acquire_exclusive(&lock_path)?;
    assert!(matches!(
        ConvergenceLockGuard::acquire_exclusive(&lock_path),
        Err(ConvergeDaemonError::HostPort { .. })
    ));
    drop(guard1);
    let guard2 = ConvergenceLockGuard::acquire_exclusive(&lock_path)?;
    drop(guard2);

    // 2. Watermark atomic persistence, reload, and corrupt/zero rejection.
    let wm_path = dir.path.join("watermark.json");
    assert_eq!(load_persisted_watermark(&wm_path)?, None);
    save_persisted_watermark(&wm_path, 1_760_000_001_000)?;
    assert_eq!(load_persisted_watermark(&wm_path)?, Some(1_760_000_001_000));
    let bad_wm = dir.path.join("bad-wm.json");
    fs::write(&bad_wm, "{corrupt").map_err(|err| ConvergeDaemonError::Io {
        path: bad_wm.display().to_string(),
        detail: err.to_string(),
    })?;
    assert!(matches!(
        load_persisted_watermark(&bad_wm),
        Err(ConvergeDaemonError::InvalidJson { .. })
    ));

    // 3. SystemConvergeHostPort::load_qemu_receipt (valid, missing, oversized, bad hex).
    let receipt_dir = dir.path.join("receipts");
    fs::create_dir_all(&receipt_dir).map_err(|err| ConvergeDaemonError::Io {
        path: receipt_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    let gen_b3 = hash_of("sysport-gen");
    let receipt = build_valid_qemu_receipt("aspen1", &gen_b3, true)?;
    let receipt_file = receipt_dir.join(format!("{}.json", receipt.receipt_blake3));
    let receipt_json =
        serde_json::to_string(&receipt).map_err(|err| ConvergeDaemonError::InvalidJson {
            context: "receipt".to_owned(),
            detail: err.to_string(),
        })?;
    fs::write(&receipt_file, &receipt_json).map_err(|err| ConvergeDaemonError::Io {
        path: receipt_file.display().to_string(),
        detail: err.to_string(),
    })?;

    let raft_file = dir.path.join("raft-status.json");
    fs::write(&raft_file, r#"{"raft_commit_index": 777}"#).map_err(|err| {
        ConvergeDaemonError::Io {
            path: raft_file.display().to_string(),
            detail: err.to_string(),
        }
    })?;
    assert_eq!(load_local_raft_commit_index(&raft_file)?, Some(777));

    let pending_path = dir.path.join("pending-switch.json");
    assert_eq!(load_pending_switch_marker(&pending_path)?, None);
    let marker = PendingSwitchMarker {
        target_gen_store_path: TARGET_GEN_PATH.to_owned(),
        generation_blake3: gen_b3.clone(),
        prev_gen_store_path: CURRENT_GEN_PATH.to_owned(),
        switch_unit: "onixos-converged-switch-test".to_owned(),
        issued_ms: 1_760_000_002_000,
    };
    save_pending_switch_marker(&pending_path, &marker)?;
    assert_eq!(load_pending_switch_marker(&pending_path)?, Some(marker));
    clear_pending_switch_marker(&pending_path)?;
    assert_eq!(load_pending_switch_marker(&pending_path)?, None);
    let bad_pending = dir.path.join("bad-pending.json");
    fs::write(&bad_pending, "{corrupt").map_err(|err| ConvergeDaemonError::Io {
        path: bad_pending.display().to_string(),
        detail: err.to_string(),
    })?;
    assert!(matches!(
        load_pending_switch_marker(&bad_pending),
        Err(ConvergeDaemonError::InvalidJson { .. })
    ));

    let port = SystemConvergeHostPort {
        host: "aspen1".to_owned(),
        endpoint_id: ed25519_public_key_hex_from_seed(&[1u8; 32]),
        current_system_link: dir.path.join("current-system"),
        store_root: dir.path.join("nix-store"),
        closure_fetch_backend: None,
        profile_switch_backend: ProfileSwitchBackend::NativeAtomicSymlink {
            profile_dir: dir.path.join("profiles"),
            profile_name: "system".to_owned(),
        },
        gc_lock_path: lock_path,
        pending_switch_path: pending_path,
        root_fs_path: dir.path.clone(),
        receipt_dir: Some(receipt_dir.clone()),
        raft_status_file: Some(raft_file),
        max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
        command_timeout_ms: 5_000,
        rollback_timer_secs: DEFAULT_ROLLBACK_TIMER_SECS,
    };
    assert_eq!(
        port.load_qemu_receipt(&gen_b3, &receipt.receipt_blake3)?,
        Some(receipt)
    );
    assert_eq!(port.load_qemu_receipt(&gen_b3, &hash_of("missing"))?, None);
    assert!(matches!(
        port.load_qemu_receipt(&gen_b3, "../escape"),
        Err(ConvergeDaemonError::FleetState(
            FleetStateError::InvalidDigest { .. }
        ))
    ));

    // 4. CLI validation: missing --iroh-secret-key, require-raft-commit without --raft-status-file,
    // and leading '-' --nix-copy-from fail closed.
    assert!(run_daemon_from_args(&["--max-ticks".to_owned(), "1".to_owned()]).is_err());
    assert!(
        run_daemon_from_args(&[
            "--iroh-secret-key".to_owned(),
            dir.path.join("k").display().to_string(),
            "--quorum-policy".to_owned(),
            "require-raft-commit".to_owned(),
        ])
        .is_err()
    );
    assert!(
        run_daemon_from_args(&[
            "--iroh-secret-key".to_owned(),
            dir.path.join("k").display().to_string(),
            "--nix-copy-from".to_owned(),
            "--evil-flag".to_owned(),
        ])
        .is_err()
    );
    assert!(validate_nix_copy_source_uri("-bad").is_err());
    assert!(validate_nix_copy_source_uri("https://cache.nixos.org").is_ok());
    Ok(())
}

#[test]
fn reconcile_tick_rejects_mismatched_receipt_or_gen_and_defers_on_quorum_and_wave()
-> Result<(), ConvergeDaemonError> {
    let auth_seed = [81u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let mut trusted = BTreeSet::new();
    let _ins = trusted.insert(auth_pub);

    let host_secret = SecretKey::from_bytes(&[82u8; 32]);
    let host_id = host_secret.public().to_string();
    let now_ms = 1_760_000_400_000u64;
    let gib = DEFAULT_MIN_FREE_BYTES;

    let target_gen_b3 = hash_of("gen-a");
    let other_gen_b3 = hash_of("gen-b");
    let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
    let other_gen_receipt = build_valid_qemu_receipt("aspen1", &other_gen_b3, true)?;
    let desired = make_desired_envelope(
        &host_id,
        &target_gen_b3,
        &valid_receipt.receipt_blake3,
        &auth_seed,
        now_ms,
    )?;
    let live_ok = make_signed_live(
        &host_secret,
        hash_of("old-gen"),
        40 * gib,
        100 * gib,
        now_ms,
    )?;
    let port = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen"),
        40 * gib,
        100 * gib,
        now_ms,
    );

    let wrong_gen_res = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 1,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_ok,
            qemu_receipt: Some(&other_gen_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    );
    assert!(matches!(
        wrong_gen_res,
        Err(ConvergeDaemonError::VerifyReceipt(
            VerifyDispatchError::GenerationBlake3Mismatch { .. }
        ))
    ));

    let desired_other_receipt = make_desired_envelope(
        &host_id,
        &target_gen_b3,
        &hash_of("some-other-receipt-digest"),
        &auth_seed,
        now_ms,
    )?;
    let wrong_digest_res = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 2,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired_other_receipt,
            live: &live_ok,
            qemu_receipt: Some(&valid_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    );
    assert!(matches!(
        wrong_digest_res,
        Err(ConvergeDaemonError::ReceiptDigestMismatch { .. })
    ));

    let deferred_quorum = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 3,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_ok,
            qemu_receipt: Some(&valid_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Unhealthy,
            wave_gate_status: WaveGateStatus::Ready,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    )?;
    assert_eq!(
        deferred_quorum.status,
        ConvergeTickStatus::Deferred {
            reason: ConvergenceDeferReason::RaftQuorumUnhealthy,
        }
    );
    assert_eq!(port.counts().ok(), Some((0, 0)));

    let deferred_wave = reconcile_convergence_tick(
        &ReconcileTickInput {
            tick: 4,
            self_endpoint_id: &host_id,
            trusted_authority_keys: &trusted,
            desired: &desired,
            live: &live_ok,
            qemu_receipt: Some(&valid_receipt),
            receipt_enforcement: ReceiptEnforcement::Required {
                max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
            },
            quorum_status: QuorumStatus::Healthy,
            wave_gate_status: WaveGateStatus::EarlierWavesPending,
            now_ms,
            min_free_bytes: gib,
            min_issued_ms: None,
            max_future_skew_ms: DEFAULT_MAX_FUTURE_SKEW_MS,
            max_telemetry_age_ms: DEFAULT_MAX_TELEMETRY_AGE_MS,
        },
        &port,
    )?;
    assert_eq!(
        deferred_wave.status,
        ConvergeTickStatus::Deferred {
            reason: ConvergenceDeferReason::EarlierWavesPending { rollout_wave: 1 },
        }
    );
    assert_eq!(port.counts().ok(), Some((0, 0)));

    let help =
        crate::ops_tools::iroh_converge::run_from_args(&["daemon".to_owned(), "--help".to_owned()])
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: err.to_string(),
            })?;
    assert!(help.contains("onixos-converged"));
    assert!(help.contains("--require-qemu-receipt"));
    assert!(help.contains("--watermark-file"));
    assert!(help.contains("--pending-switch-file"));
    assert!(help.contains("--nix-copy-from"));
    Ok(())
}
