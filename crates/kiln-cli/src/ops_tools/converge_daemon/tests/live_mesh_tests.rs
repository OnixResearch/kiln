use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::Duration;

use iroh::SecretKey;
use kiln_adapter_iroh::{
    DEFAULT_MIN_FREE_BYTES, FleetStateError, FleetStateMesh, FleetStateMeshConfig,
    LIVE_HOST_TELEMETRY_SCHEMA, LiveHostTelemetry, default_fleet_state_topic_id,
    ed25519_public_key_hex_from_seed,
};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use super::super::*;
use super::support::{
    CURRENT_GEN_PATH, FixedClock, MockConvergeHostPort, TARGET_GEN_PATH, TestStaticReadiness,
    build_valid_qemu_receipt, daemon_config_for_test, hash_of, make_desired_envelope,
    make_desired_envelope_with_issued,
};
use crate::ops_tools::common::test_helpers::ScopedTempDir;

#[tokio::test]
async fn live_loopback_daemon_rejects_mismatched_key_untrusted_authority_replay_and_failed_activation()
-> Result<(), ConvergeDaemonError> {
    let dir = ScopedTempDir::new("kiln-converged-replay", "loopback").map_err(|detail| {
        ConvergeDaemonError::Io {
            path: "tempdir".to_owned(),
            detail,
        }
    })?;
    let auth_seed = [41u8; 32];
    let rogue_auth_seed = [42u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let mut trusted = BTreeSet::new();
    let _ins = trusted.insert(auth_pub.clone());

    // A. Startup key mismatch fails closed in run_convergence_daemon.
    let expected_key = SecretKey::generate();
    let wrong_key = SecretKey::generate();
    let wrong_key_path = dir.path.join("wrong.key");
    fs::write(&wrong_key_path, wrong_key.to_bytes()).map_err(|err| ConvergeDaemonError::Io {
        path: wrong_key_path.display().to_string(),
        detail: err.to_string(),
    })?;
    let fleet_path = dir.path.join("fleet.json");
    let fleet_json = serde_json::json!({
        "schema": "onix.iroh-fleet.v1",
        "host": "aspen1",
        "trusted_authority_keys": [auth_pub],
        "peers": [
            {
                "host": "aspen1",
                "endpoint_id": expected_key.public().to_string(),
                "raft_voter": true,
                "rollout_wave": 0
            }
        ]
    })
    .to_string();
    fs::write(&fleet_path, fleet_json).map_err(|err| ConvergeDaemonError::Io {
        path: fleet_path.display().to_string(),
        detail: err.to_string(),
    })?;
    let mut mismatch_cfg = ConvergeDaemonConfig::with_defaults("aspen1".to_owned(), fleet_path);
    mismatch_cfg.iroh_secret_key_path = Some(wrong_key_path);
    mismatch_cfg.max_ticks = Some(1);
    let dummy_port = MockConvergeHostPort::new(
        "aspen1",
        &expected_key.public().to_string(),
        hash_of("g0"),
        50 * DEFAULT_MIN_FREE_BYTES,
        100 * DEFAULT_MIN_FREE_BYTES,
        1_760_000_600_000,
    );
    let (_tx0, mut rx0) = watch::channel(false);
    assert!(matches!(
        run_convergence_daemon(
            &mismatch_cfg,
            &dummy_port,
            &FixedClock {
                now_ms: 1_760_000_600_000,
            },
            &TestStaticReadiness::default(),
            &mut rx0,
        )
        .await,
        Err(ConvergeDaemonError::FleetState(
            FleetStateError::SignerEndpointMismatch { .. }
        ))
    ));

    // B. Untrusted authority, activation failure (watermark NOT advanced), and persisted replay rejection.
    let coord_key = SecretKey::generate();
    let host_key = SecretKey::generate();
    let mut allowed = BTreeSet::new();
    let _ins = allowed.insert(coord_key.public());
    let _ins = allowed.insert(host_key.public());
    let topic = default_fleet_state_topic_id();

    let coord_mesh = FleetStateMesh::bind_with_secret_key(
        coord_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
        &[],
    )
    .await?;
    let host_mesh = FleetStateMesh::bind_with_secret_key(
        host_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
        &[coord_mesh.endpoint_addr()],
    )
    .await?;

    let now_ms = 1_760_000_600_000u64;
    let host_id = host_mesh.endpoint_id_hex();
    let target_gen = hash_of("wm-target-gen");
    let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen, true)?;

    // Untrusted authority desired generation is rejected by publish_desired_generation.
    let rogue_desired = make_desired_envelope(
        &host_id,
        &target_gen,
        &valid_receipt.receipt_blake3,
        &rogue_auth_seed,
        now_ms,
    )?;
    assert!(matches!(
        coord_mesh
            .publish_desired_generation(&rogue_desired, now_ms)
            .await,
        Err(FleetStateError::UntrustedAuthority { .. })
    ));

    // Publish valid desired generation with issued_ms = now_ms - 5000.
    let issued_v1 = now_ms.saturating_sub(5_000);
    let desired_v1 = make_desired_envelope_with_issued(
        &host_id,
        &target_gen,
        &valid_receipt.receipt_blake3,
        &auth_seed,
        issued_v1,
        now_ms.saturating_add(120_000),
    )?;
    coord_mesh
        .publish_desired_generation(&desired_v1, now_ms)
        .await?;
    timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(m) = host_mesh.verified_desired_generations_at(now_ms).await
                && m.contains_key(&host_id)
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| ConvergeDaemonError::Timeout {
        operation: "wait_desired_wm".to_owned(),
        timeout_ms: 5_000,
    })?;

    let wm_path = dir.path.join("daemon-watermark.json");
    let mut cfg = daemon_config_for_test(3);
    cfg.watermark_path = Some(wm_path.clone());

    // Activation failure must NOT advance applied_count or persist watermark,
    // AND must quarantine (issued_ms, gen) so ticks 2 & 3 do NOT retry-storm!
    let port = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen"),
        50 * DEFAULT_MIN_FREE_BYTES,
        100 * DEFAULT_MIN_FREE_BYTES,
        now_ms,
    );
    port.insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt.clone())
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    port.set_fail_activate(true)
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;

    let (_tx1, mut rx1) = watch::channel(false);
    let fail_report = run_convergence_daemon_on_mesh(
        &host_mesh,
        &cfg,
        &trusted,
        &port,
        &FixedClock { now_ms },
        &TestStaticReadiness::default(),
        &mut rx1,
    )
    .await?;
    assert_eq!(fail_report.applied_count, 0);
    assert_eq!(fail_report.rejected_tick_count, 1);
    assert_eq!(fail_report.quarantined_count, 2);
    assert_eq!(port.counts().ok(), Some((1, 0)));
    assert_eq!(load_persisted_watermark(&wm_path)?, None);

    // Now persist a newer watermark (issued_v1 + 1000) simulating a restarted daemon
    // receiving an older unexpired envelope -> replay/downgrade must be rejected!
    cfg.max_ticks = Some(1);
    save_persisted_watermark(&wm_path, issued_v1.saturating_add(1_000))?;
    port.set_fail_activate(false)
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    let (_tx2, mut rx2) = watch::channel(false);
    let replay_report = run_convergence_daemon_on_mesh(
        &host_mesh,
        &cfg,
        &trusted,
        &port,
        &FixedClock { now_ms },
        &TestStaticReadiness::default(),
        &mut rx2,
    )
    .await?;
    assert_eq!(replay_report.applied_count, 0);
    assert_eq!(replay_report.rejected_tick_count, 1);
    assert!(
        replay_report
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("watermark"))
    );

    host_mesh.shutdown().await?;
    coord_mesh.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn live_loopback_two_node_iroh_happy_path_convergence_and_receipt_verification()
-> Result<(), ConvergeDaemonError> {
    let auth_seed = [51u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let mut trusted = BTreeSet::new();
    let _ins = trusted.insert(auth_pub);

    let coord_key = SecretKey::generate();
    let host_key = SecretKey::generate();
    let mut allowed = BTreeSet::new();
    let _ins = allowed.insert(coord_key.public());
    let _ins = allowed.insert(host_key.public());

    let topic = default_fleet_state_topic_id();
    let coord_mesh = FleetStateMesh::bind_with_secret_key(
        coord_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
        &[],
    )
    .await?;
    let host_mesh = FleetStateMesh::bind_with_secret_key(
        host_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
        &[coord_mesh.endpoint_addr()],
    )
    .await?;

    let now_ms = 1_760_000_100_000u64;
    let host_id = host_mesh.endpoint_id_hex();
    let target_gen_b3 = hash_of("loopback-target-gen");
    let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
    let desired = make_desired_envelope(
        &host_id,
        &target_gen_b3,
        &valid_receipt.receipt_blake3,
        &auth_seed,
        now_ms,
    )?;
    coord_mesh
        .publish_desired_generation(&desired, now_ms)
        .await?;

    let gib = DEFAULT_MIN_FREE_BYTES;
    let port = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("loopback-old-gen"),
        50 * gib,
        100 * gib,
        now_ms,
    );
    port.insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt)
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;

    let clock = FixedClock { now_ms };
    let readiness = TestStaticReadiness::default();
    let config = daemon_config_for_test(40);
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let daemon_handle = tokio::spawn({
        let coord_ref_host_id = host_id.clone();
        async move {
            let wait_outcome = timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(live_map) = coord_mesh.verified_live_telemetry().await
                        && let Some(env) = live_map.get(&coord_ref_host_id)
                        && env.payload.current_gen_blake3 == target_gen_b3
                    {
                        if shutdown_tx.send(true).is_err() {
                            return false;
                        }
                        return true;
                    }
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await;
            (coord_mesh, wait_outcome.is_ok())
        }
    });

    let report = run_convergence_daemon_on_mesh(
        &host_mesh,
        &config,
        &trusted,
        &port,
        &clock,
        &readiness,
        &mut shutdown_rx,
    )
    .await?;

    let (coord_mesh, observed_convergence) =
        daemon_handle
            .await
            .map_err(|err| ConvergeDaemonError::Mesh {
                detail: format!("coordinator task failed: {err}"),
            })?;
    assert!(observed_convergence);
    let replicated_live = coord_mesh.verified_live_telemetry().await?;

    assert_eq!(report.applied_count, 1);
    assert_eq!(report.rejected_tick_count, 0);
    assert_eq!(port.counts().ok(), Some((1, 1)));
    assert!(replicated_live.contains_key(&host_id));

    host_mesh.shutdown().await?;
    coord_mesh.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn live_loopback_two_node_iroh_fail_closed_on_missing_and_spoofed_receipt()
-> Result<(), ConvergeDaemonError> {
    let auth_seed = [61u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let mut trusted = BTreeSet::new();
    let _ins = trusted.insert(auth_pub);

    let coord_key = SecretKey::generate();
    let host_key = SecretKey::generate();
    let mut allowed = BTreeSet::new();
    let _ins = allowed.insert(coord_key.public());
    let _ins = allowed.insert(host_key.public());

    let topic = default_fleet_state_topic_id();
    let coord_mesh = FleetStateMesh::bind_with_secret_key(
        coord_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
        &[],
    )
    .await?;
    let host_mesh = FleetStateMesh::bind_with_secret_key(
        host_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
        &[coord_mesh.endpoint_addr()],
    )
    .await?;

    let now_ms = 1_760_000_200_000u64;
    let host_id = host_mesh.endpoint_id_hex();
    let target_gen_b3 = hash_of("spoof-target-gen");
    let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
    let desired = make_desired_envelope(
        &host_id,
        &target_gen_b3,
        &valid_receipt.receipt_blake3,
        &auth_seed,
        now_ms,
    )?;
    coord_mesh
        .publish_desired_generation(&desired, now_ms)
        .await?;

    timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(map) = host_mesh.verified_desired_generations_at(now_ms).await
                && map.contains_key(&host_id)
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| ConvergeDaemonError::Timeout {
        operation: "wait_for_desired_replication".to_owned(),
        timeout_ms: 5_000,
    })?;

    let gib = DEFAULT_MIN_FREE_BYTES;
    let clock = FixedClock { now_ms };
    let readiness = TestStaticReadiness::default();
    let config = daemon_config_for_test(2);

    // Case A: Missing receipt fails closed.
    let port_missing = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen"),
        50 * gib,
        100 * gib,
        now_ms,
    );
    let (_tx1, mut rx1) = watch::channel(false);
    let report_missing = run_convergence_daemon_on_mesh(
        &host_mesh,
        &config,
        &trusted,
        &port_missing,
        &clock,
        &readiness,
        &mut rx1,
    )
    .await?;
    assert_eq!(report_missing.applied_count, 0);
    assert_eq!(report_missing.rejected_tick_count, 2);
    assert_eq!(port_missing.counts().ok(), Some((0, 0)));

    // Case B: Spoofed receipt JSON fails closed.
    let port_spoofed = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen"),
        50 * gib,
        100 * gib,
        now_ms,
    );
    let mut spoofed = valid_receipt.clone();
    spoofed.receipt_json = spoofed.receipt_json.replace("aspen1", "spoofed-host");
    port_spoofed
        .insert_receipt(valid_receipt.receipt_blake3.clone(), spoofed)
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    let (_tx2, mut rx2) = watch::channel(false);
    let report_spoofed = run_convergence_daemon_on_mesh(
        &host_mesh,
        &config,
        &trusted,
        &port_spoofed,
        &clock,
        &readiness,
        &mut rx2,
    )
    .await?;
    assert_eq!(report_spoofed.applied_count, 0);
    assert_eq!(report_spoofed.rejected_tick_count, 2);
    assert_eq!(port_spoofed.counts().ok(), Some((0, 0)));

    host_mesh.shutdown().await?;
    coord_mesh.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn live_loopback_two_node_iroh_fail_closed_on_enospc_and_unallowlisted_peer()
-> Result<(), ConvergeDaemonError> {
    let auth_seed = [71u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let mut trusted = BTreeSet::new();
    let _ins = trusted.insert(auth_pub);

    let coord_key = SecretKey::generate();
    let host_key = SecretKey::generate();
    let rogue_key = SecretKey::generate();

    let mut allowed_ab = BTreeSet::new();
    let _ins = allowed_ab.insert(coord_key.public());
    let _ins = allowed_ab.insert(host_key.public());

    let topic = default_fleet_state_topic_id();
    let coord_mesh = FleetStateMesh::bind_with_secret_key(
        coord_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_ab.clone()),
        &[],
    )
    .await?;
    let host_mesh = FleetStateMesh::bind_with_secret_key(
        host_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_ab),
        &[coord_mesh.endpoint_addr()],
    )
    .await?;

    // Rogue peer bootstraps directly to host_mesh (host_mesh does NOT allow rogue_key).
    let mut allowed_rogue = BTreeSet::new();
    let _ins = allowed_rogue.insert(host_mesh.endpoint_id());
    let _ins = allowed_rogue.insert(rogue_key.public());
    let rogue_mesh = FleetStateMesh::bind_with_secret_key(
        rogue_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed_rogue),
        &[host_mesh.endpoint_addr()],
    )
    .await?;

    // Host mesh explicitly rejects joining unallowlisted peer.
    assert!(matches!(
        host_mesh.join_peer(rogue_mesh.endpoint_addr()).await,
        Err(FleetStateError::PeerNotAllowlisted { .. })
    ));

    let now_ms = 1_760_000_300_000u64;
    let host_id = host_mesh.endpoint_id_hex();
    let rogue_id = rogue_mesh.endpoint_id_hex();
    let target_gen_b3 = hash_of("enospc-target-gen");
    let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen_b3, true)?;
    let desired = make_desired_envelope(
        &host_id,
        &target_gen_b3,
        &valid_receipt.receipt_blake3,
        &auth_seed,
        now_ms,
    )?;
    coord_mesh
        .publish_desired_generation(&desired, now_ms)
        .await?;

    let gib = DEFAULT_MIN_FREE_BYTES;
    let _rogue_env = rogue_mesh
        .publish_live_telemetry(LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "rogue".to_owned(),
            endpoint_id: rogue_id.clone(),
            current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
            current_gen_blake3: hash_of("rogue-gen"),
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes: 50 * gib,
            disk_total_bytes: 100 * gib,
            failed_units: Vec::new(),
            raft_commit_index: None,
            reported_ms: now_ms,
        })
        .await?;

    timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(map) = host_mesh.verified_desired_generations_at(now_ms).await
                && map.contains_key(&host_id)
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| ConvergeDaemonError::Timeout {
        operation: "wait_for_enospc_desired".to_owned(),
        timeout_ms: 5_000,
    })?;

    let port_enospc = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen"),
        7 * gib,
        100 * gib,
        now_ms,
    );
    port_enospc
        .insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt)
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;

    let clock = FixedClock { now_ms };
    let readiness = TestStaticReadiness::default();
    let config = daemon_config_for_test(2);
    let (_tx, mut rx) = watch::channel(false);

    let report = run_convergence_daemon_on_mesh(
        &host_mesh,
        &config,
        &trusted,
        &port_enospc,
        &clock,
        &readiness,
        &mut rx,
    )
    .await?;

    assert_eq!(report.applied_count, 0);
    assert_eq!(report.blocked_count, 2);
    assert_eq!(port_enospc.counts().ok(), Some((0, 0)));

    let host_live_view = host_mesh.verified_live_telemetry().await?;
    let coord_live_view = coord_mesh.verified_live_telemetry().await?;
    assert!(!host_live_view.contains_key(&rogue_id));
    assert!(!coord_live_view.contains_key(&rogue_id));

    rogue_mesh.shutdown().await?;
    host_mesh.shutdown().await?;
    coord_mesh.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn live_loopback_post_restart_pending_switch_disarms_and_persists_watermark()
-> Result<(), ConvergeDaemonError> {
    let dir = ScopedTempDir::new("kiln-converged-pending", "loopback").map_err(|detail| {
        ConvergeDaemonError::Io {
            path: "tempdir".to_owned(),
            detail,
        }
    })?;
    let auth_seed = [88u8; 32];
    let auth_pub = ed25519_public_key_hex_from_seed(&auth_seed);
    let mut trusted = BTreeSet::new();
    let _ins = trusted.insert(auth_pub);

    let coord_key = SecretKey::generate();
    let host_key = SecretKey::generate();
    let mut allowed = BTreeSet::new();
    let _ins = allowed.insert(coord_key.public());
    let _ins = allowed.insert(host_key.public());

    let topic = default_fleet_state_topic_id();
    let coord_mesh = FleetStateMesh::bind_with_secret_key(
        coord_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed.clone()),
        &[],
    )
    .await?;
    let host_mesh = FleetStateMesh::bind_with_secret_key(
        host_key,
        FleetStateMeshConfig::loopback_test(topic, trusted.clone(), allowed),
        &[coord_mesh.endpoint_addr()],
    )
    .await?;

    let now_ms = 1_760_000_700_000u64;
    let issued_v1 = now_ms.saturating_sub(2_000);
    let host_id = host_mesh.endpoint_id_hex();
    let target_gen = hash_of("self-restart-target-gen");
    let valid_receipt = build_valid_qemu_receipt("aspen1", &target_gen, true)?;
    let desired = make_desired_envelope_with_issued(
        &host_id,
        &target_gen,
        &valid_receipt.receipt_blake3,
        &auth_seed,
        issued_v1,
        now_ms.saturating_add(120_000),
    )?;
    coord_mesh
        .publish_desired_generation(&desired, now_ms)
        .await?;
    timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(m) = host_mesh.verified_desired_generations_at(now_ms).await
                && m.contains_key(&host_id)
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .map_err(|_| ConvergeDaemonError::Timeout {
        operation: "wait_desired_pending".to_owned(),
        timeout_ms: 5_000,
    })?;

    let marker = PendingSwitchMarker {
        target_gen_store_path: TARGET_GEN_PATH.to_owned(),
        generation_blake3: target_gen.clone(),
        prev_gen_store_path: CURRENT_GEN_PATH.to_owned(),
        switch_unit: "onixos-converged-switch-selfrestart".to_owned(),
        issued_ms: issued_v1,
    };
    let gib = DEFAULT_MIN_FREE_BYTES;
    let clock = FixedClock { now_ms };
    let readiness = TestStaticReadiness::default();

    // Case 1: StillSwitching -> defers tick without disarming or re-applying.
    let wm_still = dir.path.join("wm-still.json");
    let mut cfg_still = daemon_config_for_test(1);
    cfg_still.watermark_path = Some(wm_still.clone());
    let port_still = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen"),
        50 * gib,
        100 * gib,
        now_ms,
    );
    port_still
        .set_pending_outcome(Some(PendingSwitchOutcome::StillSwitching {
            marker: marker.clone(),
        }))
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    let (_tx1, mut rx1) = watch::channel(false);
    let still_report = run_convergence_daemon_on_mesh(
        &host_mesh,
        &cfg_still,
        &trusted,
        &port_still,
        &clock,
        &readiness,
        &mut rx1,
    )
    .await?;
    assert_eq!(still_report.deferred_count, 1);
    assert_eq!(still_report.applied_count, 0);
    assert_eq!(port_still.counts().ok(), Some((0, 0)));
    assert_eq!(port_still.finalize_calls().ok(), Some(1));
    assert_eq!(load_persisted_watermark(&wm_still)?, None);

    // Case 2: ConfirmedHealthy after mid-switch self-restart -> finalizes pending switch
    // (disarming dead-man timer), persists watermark, and converges cleanly without re-switch.
    let wm_ok = dir.path.join("wm-ok.json");
    let mut cfg_ok = daemon_config_for_test(1);
    cfg_ok.watermark_path = Some(wm_ok.clone());
    let port_ok = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        target_gen.clone(),
        50 * gib,
        100 * gib,
        now_ms,
    );
    port_ok
        .set_current_gen_path(TARGET_GEN_PATH.to_owned())
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    port_ok
        .insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt.clone())
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    port_ok
        .set_pending_outcome(Some(PendingSwitchOutcome::ConfirmedHealthy {
            marker: marker.clone(),
        }))
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    let (_tx2, mut rx2) = watch::channel(false);
    let ok_report = run_convergence_daemon_on_mesh(
        &host_mesh, &cfg_ok, &trusted, &port_ok, &clock, &readiness, &mut rx2,
    )
    .await?;
    assert_eq!(ok_report.already_converged_count, 1);
    assert_eq!(ok_report.applied_count, 0);
    assert_eq!(ok_report.rejected_tick_count, 0);
    assert_eq!(port_ok.counts().ok(), Some((0, 0)));
    assert_eq!(port_ok.finalize_calls().ok(), Some(1));
    assert_eq!(load_persisted_watermark(&wm_ok)?, Some(issued_v1));

    // Case 3: FailedOrRolledBack after restart -> quarantines (issued_ms, gen) so daemon
    // does not retry-storm and does not advance watermark.
    let wm_fail = dir.path.join("wm-fail.json");
    let mut cfg_fail = daemon_config_for_test(2);
    cfg_fail.watermark_path = Some(wm_fail.clone());
    let port_fail = MockConvergeHostPort::new(
        "aspen1",
        &host_id,
        hash_of("old-gen"),
        50 * gib,
        100 * gib,
        now_ms,
    );
    port_fail
        .insert_receipt(valid_receipt.receipt_blake3.clone(), valid_receipt)
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    port_fail
        .set_pending_outcome(Some(PendingSwitchOutcome::FailedOrRolledBack {
            marker,
            reason: "post-restart failed units detected".to_owned(),
        }))
        .map_err(|detail| ConvergeDaemonError::HostPort {
            stage: "test_setup".to_owned(),
            detail,
        })?;
    let (_tx3, mut rx3) = watch::channel(false);
    let fail_report = run_convergence_daemon_on_mesh(
        &host_mesh, &cfg_fail, &trusted, &port_fail, &clock, &readiness, &mut rx3,
    )
    .await?;
    assert_eq!(fail_report.quarantined_count, 2);
    assert_eq!(fail_report.applied_count, 0);
    assert_eq!(port_fail.counts().ok(), Some((0, 0)));
    assert_eq!(load_persisted_watermark(&wm_fail)?, None);

    host_mesh.shutdown().await?;
    coord_mesh.shutdown().await?;
    Ok(())
}
