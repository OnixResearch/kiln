#![cfg(target_os = "linux")]

use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
use kiln_adapter_iroh::{
    BAO_BUILD_MANIFEST_SCHEMA, BAO_BUILD_RECEIPT_SCHEMA, BaoBuildDispatchManifest,
    BaoBuildUnitKind, DEVICE_LINK_CODE_TTL_SECS, DeterministicBaoManifestExecutor,
    DeterministicMemoryBuildExecutor, IROH_SECRET_KEY_FILENAME, LINK_CODE_PREFIX, LinkCodeError,
    P2P_BUILDER_POOL_ALPN, P2pPoolAdmissionMode, P2pPoolClient, P2pPoolDaemonConfig, P2pPoolError,
    P2pPoolErrorCode, P2pPoolExecutorKind, P2pPoolLendConfig, P2pPoolProtocolHandler, P2pPoolState,
    PeerCliSpec, PeerDialTarget, PoolClock, PoolPeer, QuorumBuildCoordinator, RegisteredPeerRecord,
    blake3_hash_hex, compute_bao_cas_entry, load_or_create_iroh_secret_key, spawn_p2p_pool_router,
    start_p2p_pool_daemon, start_p2p_pool_daemon_with_executor,
};
use kiln_fleet_core::p2p_builder_pool::LendingCapSpec;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

async fn bind_loopback_endpoint(
    seed: u8,
    alpns: Vec<Vec<u8>>,
) -> Result<Endpoint, Box<dyn std::error::Error>> {
    let secret = SecretKey::from_bytes(&[seed; 32]);
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
    if !alpns.is_empty() {
        builder = builder.alpns(alpns);
    }
    let endpoint = builder.bind().await?;
    Ok(endpoint)
}

fn loopback_addr(endpoint: &Endpoint) -> EndpointAddr {
    let mut addr = EndpointAddr::new(endpoint.id());
    for sock in endpoint.bound_sockets() {
        addr = addr.with_ip_addr(sock);
    }
    addr
}

fn default_cap() -> LendingCapSpec {
    LendingCapSpec {
        cpus: 8,
        memory_mib: 16_384,
        max_jobs: 4,
    }
}

#[tokio::test]
async fn iroh_loopback_device_link_code_enrollment_replay_rejection_and_revocation()
-> Result<(), Box<dyn std::error::Error>> {
    let server_ep = bind_loopback_endpoint(11, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let client_ep = bind_loopback_endpoint(12, Vec::new()).await?;
    let server_addr = loopback_addr(&server_ep);
    let target = PeerDialTarget::DirectAddr(server_addr);

    let clock_now = Arc::new(AtomicU64::new(10_000));
    let clock_reader = Arc::clone(&clock_now);
    let clock = PoolClock::from_fn(move || clock_reader.load(Ordering::SeqCst));

    let mut initial_state = P2pPoolState::new("britton-desktop", "britton", default_cap())?;
    initial_state.enroll_bootstrap_device("britton", "ed25519:britton-desktop")?;
    initial_state.register_peer(RegisteredPeerRecord {
        builder_id: "aspen3".to_owned(),
        owner_id: "britton".to_owned(),
        endpoint_id: client_ep.id(),
    });
    initial_state.record_completed_build("alice", "britton", 10, 1_000);
    let code_one =
        initial_state.issue_link_code("britton", "ed25519:britton-desktop", &[0x11; 32], 10_000)?;
    assert!(code_one.token.starts_with(LINK_CODE_PREFIX));
    assert_eq!(code_one.expires_at_secs, 10_000 + DEVICE_LINK_CODE_TTL_SECS);

    let state = Arc::new(Mutex::new(initial_state));
    let executor = Arc::new(DeterministicMemoryBuildExecutor::honest());
    let handler = P2pPoolProtocolHandler::new(Arc::clone(&state), executor).with_clock(clock);
    let router = spawn_p2p_pool_router(server_ep.clone(), handler);

    let client = P2pPoolClient::new(client_ep.clone()).with_rpc_timeout(Duration::from_secs(10));

    // 1. Single-use redemption within 10m TTL succeeds over real Iroh QUIC.
    clock_now.store(10_599, Ordering::SeqCst);
    let redeemed_member = client
        .enroll_redeem(&target, &code_one.token, "ed25519:aspen3")
        .await?;
    assert_eq!(redeemed_member, "britton");
    assert!(
        state
            .lock()
            .await
            .enrollment()
            .is_device_authorized("britton", "ed25519:aspen3")
    );

    // 2. Replay of the same code fails closed over Iroh QUIC.
    let replay_err = client
        .enroll_redeem(&target, &code_one.token, "ed25519:leviathan")
        .await;
    assert_eq!(
        replay_err,
        Err(P2pPoolError::LinkCode(LinkCodeError::AlreadyRedeemed))
    );

    // 3. Expired link code (>600s) fails closed.
    let code_expired = {
        let mut guard = state.lock().await;
        guard.issue_link_code("britton", "ed25519:aspen3", &[0x22; 32], 10_600)?
    };
    clock_now.store(10_600 + DEVICE_LINK_CODE_TTL_SECS + 1, Ordering::SeqCst);
    let expired_err = client
        .enroll_redeem(&target, &code_expired.token, "ed25519:leviathan")
        .await;
    assert_eq!(
        expired_err,
        Err(P2pPoolError::LinkCode(LinkCodeError::Expired))
    );

    // 4. Revoking the issuing device invalidates unredeemed codes from that device,
    //    without revoking the member's other devices.
    let code_revoked_issuer = {
        let mut guard = state.lock().await;
        let code = guard.issue_link_code("britton", "ed25519:aspen3", &[0x33; 32], 12_000)?;
        guard.revoke_device("britton", "ed25519:aspen3");
        code
    };
    clock_now.store(12_010, Ordering::SeqCst);
    let revoked_err = client
        .enroll_redeem(&target, &code_revoked_issuer.token, "ed25519:spark")
        .await;
    assert_eq!(
        revoked_err,
        Err(P2pPoolError::LinkCode(LinkCodeError::MemberRevoked))
    );
    {
        let guard = state.lock().await;
        assert!(
            !guard
                .enrollment()
                .is_device_authorized("britton", "ed25519:aspen3")
        );
        assert!(
            guard
                .enrollment()
                .is_device_authorized("britton", "ed25519:britton-desktop")
        );
    }

    // 5. PoolStatus RPC over real Iroh QUIC returns peers, lending caps, quarantine & ledger.
    let status = client.pool_status(&target).await?;
    assert_eq!(status.builder_id, "britton-desktop");
    assert_eq!(status.owner_id, "britton");
    assert_eq!(status.lending_cap.cpus, 8);
    assert_eq!(status.lending_cap.memory_mib, 16_384);
    assert_eq!(status.lending_cap.max_jobs, 4);
    assert_eq!(status.lending_cap.systemd_cpu_quota_percent, Some(800));
    assert_eq!(status.active_peers.len(), 1);
    assert_eq!(status.credit_ledger.get("britton"), Some(&10_000));
    assert_eq!(status.credit_ledger.get("alice"), Some(&-10_000));

    // 6. Revoking member blocks bootstrap device too.
    state.lock().await.revoke_member("britton");
    assert!(
        !state
            .lock()
            .await
            .enrollment()
            .is_device_authorized("britton", "ed25519:britton-desktop")
    );

    router.shutdown().await?;
    client_ep.close().await;
    Ok(())
}

#[tokio::test]
async fn iroh_loopback_quorum_nar_build_dispatch_verifies_bit_for_bit_agreement()
-> Result<(), Box<dyn std::error::Error>> {
    let builder_a_ep = bind_loopback_endpoint(21, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let builder_b_ep = bind_loopback_endpoint(22, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let coord_ep = bind_loopback_endpoint(23, Vec::new()).await?;

    let exec_a = Arc::new(DeterministicMemoryBuildExecutor::honest());
    let exec_b = Arc::new(DeterministicMemoryBuildExecutor::honest());

    let mut initial_state_a = P2pPoolState::new("aspen3", "alice", default_cap())?;
    initial_state_a.authorize_endpoint(coord_ep.id());
    let state_a = Arc::new(Mutex::new(initial_state_a));
    let mut initial_state_b = P2pPoolState::new("leviathan", "bob", default_cap())?;
    initial_state_b.authorize_endpoint(coord_ep.id());
    let state_b = Arc::new(Mutex::new(initial_state_b));

    let router_a = spawn_p2p_pool_router(
        builder_a_ep.clone(),
        P2pPoolProtocolHandler::new(state_a, Arc::clone(&exec_a) as Arc<_>),
    );
    let router_b = spawn_p2p_pool_router(
        builder_b_ep.clone(),
        P2pPoolProtocolHandler::new(state_b, Arc::clone(&exec_b) as Arc<_>),
    );

    let client = P2pPoolClient::new(coord_ep.clone()).with_rpc_timeout(Duration::from_secs(10));
    let coordinator = QuorumBuildCoordinator::new(client, "requester-carol", 2)?;

    let peer_a = PoolPeer {
        builder_id: "aspen3".to_owned(),
        owner_id: "alice".to_owned(),
        target: PeerDialTarget::DirectAddr(loopback_addr(&builder_a_ep)),
    };
    let peer_b = PoolPeer {
        builder_id: "leviathan".to_owned(),
        owner_id: "bob".to_owned(),
        target: PeerDialTarget::DirectAddr(loopback_addr(&builder_b_ep)),
    };

    // Same-owner candidate pair must fail closed before any network build is accepted.
    let same_owner_peer = PoolPeer {
        builder_id: "aspen3-mirror".to_owned(),
        owner_id: "alice".to_owned(),
        target: PeerDialTarget::DirectAddr(loopback_addr(&builder_b_ep)),
    };
    let same_owner_err = coordinator
        .dispatch_quorum_build(
            &[peer_a.clone(), same_owner_peer],
            "drv-hash-same-owner",
            "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-demo.drv",
            b"input-nar",
        )
        .await;
    assert_eq!(
        same_owner_err,
        Err(P2pPoolError::InsufficientDistinctOwners {
            required: 2,
            available: 1,
        })
    );

    // Distinct-owner quorum build succeeds over real Iroh QUIC and verifies bit-for-bit BLAKE3.
    let result = coordinator
        .dispatch_quorum_build(
            &[peer_a, peer_b],
            "drv-hash-quorum-ok",
            "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-hello.drv",
            b"deterministic-input-closure-nar",
        )
        .await?;

    assert_eq!(
        result.verified_builders,
        vec!["aspen3".to_owned(), "leviathan".to_owned()]
    );
    assert_eq!(
        result.blake3_digest,
        blake3_hash_hex(&result.artifact.nar_bytes)
    );
    assert!(result.artifact.output_path.starts_with("/nix/store/"));
    assert_eq!(exec_a.invocation_count(), 1);
    assert_eq!(exec_b.invocation_count(), 1);
    assert_eq!(coordinator.client().dialer().pooled_peer_count().await, 2);
    assert_eq!(coordinator.credit_balance("alice").await, 1_000);
    assert_eq!(coordinator.credit_balance("bob").await, 1_000);
    assert_eq!(coordinator.credit_balance("requester-carol").await, -2_000);

    router_a.shutdown().await?;
    router_b.shutdown().await?;
    coord_ep.close().await;
    Ok(())
}

#[tokio::test]
async fn iroh_loopback_divergent_builder_triggers_equivocation_quarantine_and_blocks_future_dispatches()
-> Result<(), Box<dyn std::error::Error>> {
    let honest_a_ep = bind_loopback_endpoint(31, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let rogue_b_ep = bind_loopback_endpoint(32, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let honest_c_ep = bind_loopback_endpoint(33, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let honest_d_ep = bind_loopback_endpoint(34, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let coord_ep = bind_loopback_endpoint(35, Vec::new()).await?;

    let exec_a = Arc::new(DeterministicMemoryBuildExecutor::honest());
    let exec_rogue = Arc::new(DeterministicMemoryBuildExecutor::with_divergence_salt(
        b"malicious-backdoor-patch",
    ));
    let exec_c = Arc::new(DeterministicMemoryBuildExecutor::honest());
    let exec_d = Arc::new(DeterministicMemoryBuildExecutor::honest());

    let make_authorized_state =
        |builder: &str,
         owner: &str|
         -> Result<Arc<Mutex<P2pPoolState>>, Box<dyn std::error::Error>> {
            let mut st = P2pPoolState::new(builder, owner, default_cap())?;
            st.authorize_endpoint(coord_ep.id());
            Ok(Arc::new(Mutex::new(st)))
        };

    let router_a = spawn_p2p_pool_router(
        honest_a_ep.clone(),
        P2pPoolProtocolHandler::new(
            make_authorized_state("honest-a", "alice")?,
            Arc::clone(&exec_a) as Arc<_>,
        ),
    );
    let router_rogue = spawn_p2p_pool_router(
        rogue_b_ep.clone(),
        P2pPoolProtocolHandler::new(
            make_authorized_state("rogue-b", "bob")?,
            Arc::clone(&exec_rogue) as Arc<_>,
        ),
    );
    let router_c = spawn_p2p_pool_router(
        honest_c_ep.clone(),
        P2pPoolProtocolHandler::new(
            make_authorized_state("honest-c", "carol")?,
            Arc::clone(&exec_c) as Arc<_>,
        ),
    );
    let router_d = spawn_p2p_pool_router(
        honest_d_ep.clone(),
        P2pPoolProtocolHandler::new(
            make_authorized_state("honest-d", "dave")?,
            Arc::clone(&exec_d) as Arc<_>,
        ),
    );

    let client = P2pPoolClient::new(coord_ep.clone()).with_rpc_timeout(Duration::from_secs(10));
    let coordinator = QuorumBuildCoordinator::new(client, "requester-erin", 2)?;

    let peer_a = PoolPeer {
        builder_id: "honest-a".to_owned(),
        owner_id: "alice".to_owned(),
        target: PeerDialTarget::DirectAddr(loopback_addr(&honest_a_ep)),
    };
    let peer_rogue = PoolPeer {
        builder_id: "rogue-b".to_owned(),
        owner_id: "bob".to_owned(),
        target: PeerDialTarget::DirectAddr(loopback_addr(&rogue_b_ep)),
    };
    let peer_c = PoolPeer {
        builder_id: "honest-c".to_owned(),
        owner_id: "carol".to_owned(),
        target: PeerDialTarget::DirectAddr(loopback_addr(&honest_c_ep)),
    };
    let peer_d = PoolPeer {
        builder_id: "honest-d".to_owned(),
        owner_id: "dave".to_owned(),
        target: PeerDialTarget::DirectAddr(loopback_addr(&honest_d_ep)),
    };

    // 1. Divergent output from rogue-b triggers fail-closed EquivocationQuarantine.
    let err = coordinator
        .dispatch_quorum_build(
            &[peer_a, peer_rogue.clone()],
            "drv-hash-tampered",
            "/nix/store/cccccccccccccccccccccccccccccccc-target.drv",
            b"source-nar",
        )
        .await;
    assert_eq!(
        err,
        Err(P2pPoolError::EquivocationDetected {
            builder_a: "honest-a".to_owned(),
            builder_b: "rogue-b".to_owned(),
        })
    );
    assert!(coordinator.is_quarantined("rogue-b").await);
    assert!(coordinator.is_quarantined("honest-a").await);
    assert_eq!(exec_rogue.invocation_count(), 1);
    assert_eq!(coordinator.client().dialer().pooled_peer_count().await, 0);

    // 2. Subsequent dispatch including quarantined rogue-b with only one healthy peer fails
    //    closed immediately WITHOUT sending any RPC to rogue-b.
    let blocked = coordinator
        .dispatch_quorum_build(
            &[peer_c.clone(), peer_rogue.clone()],
            "drv-hash-followup",
            "/nix/store/dddddddddddddddddddddddddddddddd-followup.drv",
            b"source-nar-2",
        )
        .await;
    assert_eq!(
        blocked,
        Err(P2pPoolError::QuarantinedBuilder {
            builder_id: "rogue-b".to_owned(),
        })
    );
    assert_eq!(exec_rogue.invocation_count(), 1);
    assert_eq!(exec_c.invocation_count(), 0);

    // 3. When healthy unquarantined peers are also present, coordinator skips quarantined
    //    rogue-b completely and reaches bit-for-bit quorum on honest-c + honest-d.
    let recovered = coordinator
        .dispatch_quorum_build(
            &[peer_rogue, peer_c, peer_d],
            "drv-hash-recovered",
            "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-recovered.drv",
            b"source-nar-3",
        )
        .await?;
    assert_eq!(
        recovered.verified_builders,
        vec!["honest-c".to_owned(), "honest-d".to_owned()]
    );
    assert_eq!(exec_rogue.invocation_count(), 1);
    assert_eq!(exec_c.invocation_count(), 1);
    assert_eq!(exec_d.invocation_count(), 1);

    router_a.shutdown().await?;
    router_rogue.shutdown().await?;
    router_c.shutdown().await?;
    router_d.shutdown().await?;
    coord_ep.close().await;
    Ok(())
}

async fn send_unix_json(
    socket_path: &Path,
    request: &serde_json::Value,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let stream = UnixStream::connect(socket_path).await?;
    let (read_half, mut write_half) = stream.into_split();
    let encoded = serde_json::to_string(request)?;
    write_half.write_all(encoded.as_bytes()).await?;
    write_half.write_all(b"\n").await?;
    write_half.flush().await?;

    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let bytes = reader.read_line(&mut line).await?;
    if bytes == 0 {
        return Err("daemon Unix socket returned empty response".into());
    }
    Ok(serde_json::from_str(line.trim())?)
}

fn daemon_test_config(
    socket_path: std::path::PathBuf,
    builder_id: &str,
    owner_id: &str,
) -> P2pPoolDaemonConfig {
    P2pPoolDaemonConfig {
        socket_path,
        builder_id: Some(builder_id.to_owned()),
        owner_id: Some(owner_id.to_owned()),
        admission_mode: P2pPoolAdmissionMode::Quorum,
        quorum_min_builders: 2,
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        listen_port: 0,
        lend: Some(P2pPoolLendConfig {
            cpus: 4,
            memory: "8G".to_owned(),
            jobs: 2,
        }),
        peer_probe_timeout: Duration::from_secs(3),
        rpc_timeout: Duration::from_secs(10),
        ..P2pPoolDaemonConfig::default()
    }
}

#[tokio::test]
async fn live_daemon_peers_file_discovery_status_and_iroh_quorum_build_dispatch()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;

    // Pre-provision coordinator's persisted key so we can authorize it on workers and include
    // self in mantle-cas-peers.json, proving self-skipping + 32-byte key persistence work.
    let coord_state_dir = tmp.path().join("state-coord");
    let expected_coord_id = load_or_create_iroh_secret_key(Some(&coord_state_dir))?.public();
    let key_bytes = std::fs::read(coord_state_dir.join(IROH_SECRET_KEY_FILENAME))?;
    assert_eq!(key_bytes.len(), 32);

    // 1. Start two honest worker daemons with persisted Ed25519 Iroh secret keys.
    let exec_a = Arc::new(DeterministicMemoryBuildExecutor::honest());
    let exec_b = Arc::new(DeterministicMemoryBuildExecutor::honest());

    let mut cfg_a = daemon_test_config(tmp.path().join("worker-a.sock"), "aspen3", "alice");
    cfg_a.state_dir = Some(tmp.path().join("state-a"));
    cfg_a
        .trusted_builder_keys
        .insert(expected_coord_id.to_string());
    let worker_a =
        start_p2p_pool_daemon_with_executor(cfg_a, Arc::clone(&exec_a) as Arc<_>).await?;

    let mut cfg_b = daemon_test_config(tmp.path().join("worker-b.sock"), "aspen2", "bob");
    cfg_b.state_dir = Some(tmp.path().join("state-b"));
    cfg_b
        .trusted_builder_keys
        .insert(expected_coord_id.to_string());
    let worker_b =
        start_p2p_pool_daemon_with_executor(cfg_b, Arc::clone(&exec_b) as Arc<_>).await?;

    let port_a = worker_a
        .bound_sockets()
        .first()
        .ok_or("worker_a missing bound socket")?
        .port();
    let port_b = worker_b
        .bound_sockets()
        .first()
        .ok_or("worker_b missing bound socket")?
        .port();

    let peers_json_path = tmp.path().join("mantle-cas-peers.json");
    let peers_manifest = serde_json::json!({
        "schema": "kiln.mantle-cas-peers.v1",
        "store_prefix": "/mantle/store",
        "transport": "iroh-only",
        "peers": [
            {
                "host": "britton-desktop",
                "address": "127.0.0.1",
                "cache_endpoint": format!("iroh://{}", expected_coord_id),
                "iroh_port": 7781,
                "role": "coordinator+builder",
                "transport": "iroh-only",
                "capabilities": ["x86_64-linux", "mantle-cas", "kvm"]
            },
            {
                "host": "aspen3",
                "address": "127.0.0.1",
                "cache_endpoint": format!("iroh://{}", worker_a.endpoint_id()),
                "iroh_port": port_a,
                "role": "builder",
                "transport": "iroh-only",
                "capabilities": ["x86_64-linux", "mantle-cas", "rust-cache"]
            },
            {
                "host": "aspen2",
                "address": "127.0.0.1",
                "cache_endpoint": format!("iroh://{}", worker_b.endpoint_id()),
                "iroh_port": port_b,
                "role": "builder",
                "transport": "iroh-only",
                "capabilities": ["x86_64-linux", "mantle-cas", "rust-cache"]
            }
        ]
    });
    std::fs::write(
        &peers_json_path,
        serde_json::to_vec_pretty(&peers_manifest)?,
    )?;

    // 2. Start live coordinator daemon reading temp mantle-cas-peers.json.
    let coord_sock = tmp.path().join("coord.sock");
    let mut cfg_coord = daemon_test_config(coord_sock.clone(), "britton-desktop", "carol");
    cfg_coord.state_dir = Some(coord_state_dir);
    cfg_coord.peers_file = Some(peers_json_path);
    let coord = start_p2p_pool_daemon_with_executor(
        cfg_coord,
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .await?;
    assert_eq!(coord.endpoint_id(), expected_coord_id);

    // 3. Query Unix-socket `kiln pool status --json` schema: returns real local endpoint_id
    //    and both discovered & live-probed Iroh peers (with self skipped).
    let kiln_status =
        send_unix_json(&coord_sock, &serde_json::json!({"kind": "pool_status"})).await?;
    assert_eq!(
        kiln_status.get("kind").and_then(|v| v.as_str()),
        Some("pool_status")
    );
    assert_eq!(
        kiln_status.get("endpoint_id").and_then(|v| v.as_str()),
        Some(expected_coord_id.to_string().as_str())
    );
    let active_peers = kiln_status
        .get("active_peers")
        .and_then(|v| v.as_array())
        .ok_or("missing active_peers array")?;
    assert_eq!(
        active_peers.len(),
        2,
        "self must be skipped; 2 fleet peers expected"
    );
    for peer in active_peers {
        assert_eq!(peer.get("reachable").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(
            peer.get("quarantined").and_then(|v| v.as_bool()),
            Some(false)
        );
    }

    // 4. Query Unix-socket `mantle-p2p-hook status --json` schema on the exact same socket.
    let hook_status = send_unix_json(&coord_sock, &serde_json::json!({"op": "status"})).await?;
    assert_eq!(
        hook_status.get("status").and_then(|v| v.as_str()),
        Some("ok")
    );
    let hook_payload = hook_status
        .get("payload")
        .ok_or("missing payload in hook status")?;
    assert_eq!(
        hook_payload.get("endpoint_id").and_then(|v| v.as_str()),
        Some(expected_coord_id.to_string().as_str())
    );
    let reachable_peers = hook_payload
        .get("reachable_peers")
        .and_then(|v| v.as_array())
        .ok_or("missing reachable_peers")?;
    assert_eq!(reachable_peers.len(), 2);

    // 5. End-to-end Unix-socket `hook-route` -> live Iroh QUIC quorum across both workers!
    let drv_path = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-quorum-live.drv";
    let hook_route = send_unix_json(
        &coord_sock,
        &serde_json::json!({
            "op": "hook-route",
            "client_id": "britton-desktop",
            "member": "carol",
            "pool": "default",
            "system": "x86_64-linux",
            "drv_path": drv_path,
            "required_features": [],
            "quorum_required": 2
        }),
    )
    .await?;
    assert_eq!(
        hook_route.get("status").and_then(|v| v.as_str()),
        Some("ok")
    );
    let route_payload = hook_route
        .get("payload")
        .ok_or("missing payload in hook-route")?;
    assert_eq!(
        route_payload.get("verdict").and_then(|v| v.as_str()),
        Some("place")
    );
    let workers = route_payload
        .get("workers")
        .and_then(|v| v.as_array())
        .ok_or("missing workers in hook-route")?;
    assert_eq!(workers.len(), 2);
    let attestations = route_payload
        .get("attestations")
        .and_then(|v| v.as_array())
        .ok_or("missing attestations in hook-route")?;
    assert_eq!(attestations.len(), 2);
    let first_digest = attestations
        .first()
        .and_then(|a| a.get("output_digest_hex"))
        .and_then(|v| v.as_str())
        .ok_or("missing first attestation digest")?;
    let second_digest = attestations
        .get(1)
        .and_then(|a| a.get("output_digest_hex"))
        .and_then(|v| v.as_str())
        .ok_or("missing second attestation digest")?;
    assert_eq!(first_digest, second_digest);
    assert_eq!(first_digest.len(), 64);
    assert_eq!(exec_a.invocation_count(), 1);
    assert_eq!(exec_b.invocation_count(), 1);

    // 6. Direct Unix-socket `build_dispatch` also verifies bit-for-bit quorum and credits.
    let dispatch = send_unix_json(
        &coord_sock,
        &serde_json::json!({
            "kind": "build_dispatch",
            "drv_hash": "drv-live-e2e-2",
            "drv_path": "/nix/store/cccccccccccccccccccccccccccccccc-live-2.drv",
            "nar_input_bytes": [1, 2, 3, 4]
        }),
    )
    .await?;
    assert_eq!(
        dispatch.get("kind").and_then(|v| v.as_str()),
        Some("build_dispatched")
    );
    assert_eq!(exec_a.invocation_count(), 2);
    assert_eq!(exec_b.invocation_count(), 2);

    // Credit ledger reflects both completed quorum builds.
    let post_status =
        send_unix_json(&coord_sock, &serde_json::json!({"kind": "pool_status"})).await?;
    let ledger = post_status
        .get("credit_ledger")
        .and_then(|v| v.as_object())
        .ok_or("missing credit_ledger")?;
    assert_eq!(ledger.get("alice").and_then(|v| v.as_i64()), Some(2_000));
    assert_eq!(ledger.get("bob").and_then(|v| v.as_i64()), Some(2_000));
    assert_eq!(ledger.get("carol").and_then(|v| v.as_i64()), Some(-4_000));

    coord.shutdown().await?;
    worker_a.shutdown().await?;
    worker_b.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn live_daemon_iroh_equivocation_quarantines_peers_and_declines_when_insufficient()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;

    // 1. Start 1 honest worker daemon and 1 rogue worker daemon returning divergent NAR bytes.
    let exec_honest = Arc::new(DeterministicMemoryBuildExecutor::honest());
    let exec_rogue = Arc::new(DeterministicMemoryBuildExecutor::with_divergence_salt(
        b"rogue-backdoor-nar",
    ));

    let (coord_key_path, coord_id) = write_hex_secret_key(tmp.path(), "equiv-coord.key", 0x39)?;

    let mut cfg_honest = daemon_test_config(tmp.path().join("honest.sock"), "honest-a", "alice");
    cfg_honest.trusted_builder_keys.insert(coord_id.to_string());
    let worker_honest =
        start_p2p_pool_daemon_with_executor(cfg_honest, Arc::clone(&exec_honest) as Arc<_>).await?;
    let mut cfg_rogue = daemon_test_config(tmp.path().join("rogue.sock"), "rogue-b", "bob");
    cfg_rogue.trusted_builder_keys.insert(coord_id.to_string());
    let worker_rogue =
        start_p2p_pool_daemon_with_executor(cfg_rogue, Arc::clone(&exec_rogue) as Arc<_>).await?;

    let honest_addr = *worker_honest
        .bound_sockets()
        .first()
        .ok_or("honest worker missing bound socket")?;
    let rogue_addr = *worker_rogue
        .bound_sockets()
        .first()
        .ok_or("rogue worker missing bound socket")?;

    // 2. Start coordinator daemon configured via `--peer=<endpoint_id>@<ip>:<port>`.
    let coord_sock = tmp.path().join("coord.sock");
    let mut cfg_coord = daemon_test_config(coord_sock.clone(), "coord-host", "carol");
    cfg_coord.iroh_secret_key = Some(coord_key_path);
    cfg_coord.peers = vec![
        PeerCliSpec::parse(&format!("{}@{}", worker_honest.endpoint_id(), honest_addr))?,
        PeerCliSpec::parse(&format!("{}@{}", worker_rogue.endpoint_id(), rogue_addr))?,
    ];
    let coord = start_p2p_pool_daemon_with_executor(
        cfg_coord,
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .await?;

    // Live Iroh `PoolStatus` probe updates peer identities from remote snapshots.
    let initial_status =
        send_unix_json(&coord_sock, &serde_json::json!({"kind": "pool_status"})).await?;
    let active_peers = initial_status
        .get("active_peers")
        .and_then(|v| v.as_array())
        .ok_or("missing active_peers")?;
    assert_eq!(active_peers.len(), 2);
    let mut seen_builders = Vec::new();
    for peer in active_peers {
        assert_eq!(peer.get("reachable").and_then(|v| v.as_bool()), Some(true));
        if let Some(id) = peer.get("builder_id").and_then(|v| v.as_str()) {
            seen_builders.push(id.to_owned());
        }
    }
    seen_builders.sort();
    assert_eq!(
        seen_builders,
        vec!["honest-a".to_owned(), "rogue-b".to_owned()]
    );

    // 3. Unix-socket `hook-route` dispatches over live Iroh QUIC, catches bit-for-bit
    //    equivocation, and immediately quarantines both conflicting builders.
    let equiv_resp = send_unix_json(
        &coord_sock,
        &serde_json::json!({
            "op": "hook-route",
            "client_id": "coord-host",
            "member": "carol",
            "pool": "default",
            "system": "x86_64-linux",
            "drv_path": "/nix/store/dddddddddddddddddddddddddddddddd-tampered.drv",
            "required_features": [],
            "quorum_required": 2
        }),
    )
    .await?;
    assert_eq!(
        equiv_resp.get("status").and_then(|v| v.as_str()),
        Some("ok")
    );
    let payload = equiv_resp
        .get("payload")
        .ok_or("missing payload in equivocation response")?;
    assert_eq!(
        payload.get("verdict").and_then(|v| v.as_str()),
        Some("equivocation_quarantined")
    );
    let quarantined = payload
        .get("quarantined")
        .and_then(|v| v.as_array())
        .ok_or("missing quarantined array")?;
    let quarantined_names: Vec<&str> = quarantined.iter().filter_map(|v| v.as_str()).collect();
    assert!(quarantined_names.contains(&"honest-a"));
    assert!(quarantined_names.contains(&"rogue-b"));
    assert_eq!(exec_honest.invocation_count(), 1);
    assert_eq!(exec_rogue.invocation_count(), 1);

    // 4. `quarantine_list` RPC confirms immediate quarantine persistence.
    let q_list =
        send_unix_json(&coord_sock, &serde_json::json!({"kind": "quarantine_list"})).await?;
    assert_eq!(
        q_list.get("kind").and_then(|v| v.as_str()),
        Some("quarantine_list")
    );
    let q_builders: Vec<&str> = q_list
        .get("quarantined_builders")
        .and_then(|v| v.as_array())
        .ok_or("missing quarantined_builders")?
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(q_builders.contains(&"honest-a"));
    assert!(q_builders.contains(&"rogue-b"));

    // 5. Subsequent Unix-socket `build_dispatch` fails closed WITHOUT dialing quarantined peers.
    let blocked = send_unix_json(
        &coord_sock,
        &serde_json::json!({
            "kind": "build_dispatch",
            "drv_hash": "drv-after-quarantine",
            "drv_path": "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-blocked.drv",
            "nar_input_bytes": []
        }),
    )
    .await?;
    assert_eq!(blocked.get("kind").and_then(|v| v.as_str()), Some("error"));
    assert_eq!(
        blocked.get("code").and_then(|v| v.as_str()),
        Some("quarantined_builder")
    );
    assert_eq!(exec_honest.invocation_count(), 1);
    assert_eq!(exec_rogue.invocation_count(), 1);

    // 6. Subsequent `hook-route` cleanly declines (`verdict: "nobody"`) so `nix-daemon`
    //    can fall back to local building without breaking.
    let fallback = send_unix_json(
        &coord_sock,
        &serde_json::json!({
            "op": "hook-route",
            "client_id": "coord-host",
            "member": "carol",
            "pool": "default",
            "system": "x86_64-linux",
            "drv_path": "/nix/store/ffffffffffffffffffffffffffffffff-local-fallback.drv",
            "required_features": [],
            "quorum_required": 2
        }),
    )
    .await?;
    assert_eq!(
        fallback
            .get("payload")
            .and_then(|p| p.get("verdict"))
            .and_then(|v| v.as_str()),
        Some("nobody")
    );

    coord.shutdown().await?;
    worker_honest.shutdown().await?;
    worker_rogue.shutdown().await?;
    Ok(())
}

fn write_hex_secret_key(
    dir: &Path,
    filename: &str,
    seed: u8,
) -> Result<(std::path::PathBuf, iroh::EndpointId), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    let raw = [seed; 32];
    let expected_id = SecretKey::from_bytes(&raw).public();
    let hex_str: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let path = dir.join(filename);
    std::fs::write(&path, format!("{hex_str}\n"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400))?;
    Ok((path, expected_id))
}

#[tokio::test]
async fn live_daemon_hex_secret_key_peer_port_override_self_filter_and_probe_peers_rpc()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let (coord_key_path, coord_id) = write_hex_secret_key(tmp.path(), "coord-hex.key", 0x41)?;
    let (aspen1_key_path, aspen1_id) = write_hex_secret_key(tmp.path(), "aspen1-hex.key", 0x42)?;
    let (aspen2_key_path, aspen2_id) = write_hex_secret_key(tmp.path(), "aspen2-hex.key", 0x43)?;
    let (_, host_self_dummy_id) = write_hex_secret_key(tmp.path(), "dummy-self.key", 0x44)?;

    // Start aspen1 first.
    let mut cfg_aspen1 = daemon_test_config(tmp.path().join("aspen1.sock"), "aspen1", "alice");
    cfg_aspen1.iroh_secret_key = Some(aspen1_key_path.clone());
    cfg_aspen1.trusted_builder_keys.insert(coord_id.to_string());
    let worker_aspen1 = start_p2p_pool_daemon_with_executor(
        cfg_aspen1,
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .await?;
    assert_eq!(worker_aspen1.endpoint_id(), aspen1_id);
    let aspen1_port = worker_aspen1
        .bound_sockets()
        .first()
        .ok_or("aspen1 missing bound socket")?
        .port();

    // Reserve a free UDP port for aspen2 so coordinator can start BEFORE aspen2 comes online,
    // proving `probe_peers` discovers late-joining peers immediately.
    let probe_sock = std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
    let aspen2_port = probe_sock.local_addr()?.port();
    drop(probe_sock);

    // peers-file deliberately puts bogus iroh_port=7781 on every peer:
    // - aspen1 uses per-peer `pool_port`
    // - aspen2 omits `pool_port` and relies on coordinator `--peer-port`
    // - self-by-id (different host name) AND self-by-host (different endpoint id) MUST BOTH be skipped!
    let peers_json_path = tmp.path().join("mantle-cas-peers.json");
    let peers_manifest = serde_json::json!({
        "schema": "kiln.mantle-cas-peers.v1",
        "store_prefix": "/mantle/store",
        "transport": "iroh-only",
        "peers": [
            {
                "host": "coord-alias-same-key",
                "address": "127.0.0.1",
                "cache_endpoint": format!("iroh://{coord_id}"),
                "iroh_port": 7781,
                "role": "coordinator+builder",
                "transport": "iroh-only",
                "capabilities": ["x86_64-linux"]
            },
            {
                "host": "britton-desktop",
                "address": "127.0.0.1",
                "cache_endpoint": format!("iroh://{host_self_dummy_id}"),
                "iroh_port": 7781,
                "role": "coordinator+builder",
                "transport": "iroh-only",
                "capabilities": ["x86_64-linux"]
            },
            {
                "host": "aspen1",
                "address": "127.0.0.1",
                "cache_endpoint": format!("iroh://{aspen1_id}"),
                "iroh_port": 7781,
                "pool_port": aspen1_port,
                "role": "builder",
                "transport": "iroh-only",
                "capabilities": ["x86_64-linux", "mantle-cas"]
            },
            {
                "host": "aspen2",
                "address": "127.0.0.1",
                "cache_endpoint": format!("iroh://{aspen2_id}"),
                "iroh_port": 7781,
                "role": "builder",
                "transport": "iroh-only",
                "capabilities": ["x86_64-linux", "mantle-cas"]
            }
        ]
    });
    std::fs::write(
        &peers_json_path,
        serde_json::to_vec_pretty(&peers_manifest)?,
    )?;

    let coord_sock = tmp.path().join("coord.sock");
    let mut cfg_coord = daemon_test_config(coord_sock.clone(), "britton-desktop", "carol");
    cfg_coord.iroh_secret_key = Some(coord_key_path.clone());
    cfg_coord.peers_file = Some(peers_json_path);
    cfg_coord.peer_port = Some(aspen2_port);
    cfg_coord.peer_probe_timeout = Duration::from_millis(500);
    let coord = start_p2p_pool_daemon_with_executor(
        cfg_coord,
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .await?;
    assert_eq!(coord.endpoint_id(), coord_id);

    // Initial status: 2 fleet peers (both self entries skipped), aspen1 reachable, aspen2 offline.
    let initial = send_unix_json(&coord_sock, &serde_json::json!({"kind": "pool_status"})).await?;
    assert_eq!(
        initial.get("executor").and_then(|v| v.as_str()),
        Some("auto")
    );
    let initial_peers = initial
        .get("active_peers")
        .and_then(|v| v.as_array())
        .ok_or("missing active_peers")?;
    assert_eq!(initial_peers.len(), 2);
    let mut reachable_before = 0usize;
    for peer in initial_peers {
        if peer.get("reachable").and_then(|v| v.as_bool()) == Some(true) {
            reachable_before = reachable_before.saturating_add(1);
        }
    }
    assert_eq!(reachable_before, 1);

    // Bring aspen2 online on `aspen2_port`, then invoke `{"kind": "probe_peers"}`.
    let mut cfg_aspen2 = daemon_test_config(tmp.path().join("aspen2.sock"), "aspen2", "bob");
    cfg_aspen2.iroh_secret_key = Some(aspen2_key_path);
    cfg_aspen2.listen_port = aspen2_port;
    cfg_aspen2.trusted_builder_keys.insert(coord_id.to_string());
    let worker_aspen2 = start_p2p_pool_daemon_with_executor(
        cfg_aspen2,
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .await?;
    assert_eq!(worker_aspen2.endpoint_id(), aspen2_id);

    let probed = send_unix_json(&coord_sock, &serde_json::json!({"kind": "probe_peers"})).await?;
    assert_eq!(
        probed.get("kind").and_then(|v| v.as_str()),
        Some("pool_status")
    );
    let probed_peers = probed
        .get("active_peers")
        .and_then(|v| v.as_array())
        .ok_or("missing probed active_peers")?;
    assert_eq!(probed_peers.len(), 2);
    for peer in probed_peers {
        assert_eq!(peer.get("reachable").and_then(|v| v.as_bool()), Some(true));
    }

    coord.shutdown().await?;
    worker_aspen1.shutdown().await?;
    worker_aspen2.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn live_daemon_two_peer_mantle_quorum_dispatch_zero_nix_store()
-> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir()?;
    let (coord_key, coord_id) = write_hex_secret_key(tmp.path(), "coord.key", 0x51)?;
    let (w1_key, w1_id) = write_hex_secret_key(tmp.path(), "w1.key", 0x52)?;
    let (w2_key, w2_id) = write_hex_secret_key(tmp.path(), "w2.key", 0x53)?;

    // Use real `mantle` binary when available on host; fall back to deterministic fake script.
    let mantle_bin = if std::process::Command::new("mantle")
        .arg("--version")
        .output()
        .is_ok()
    {
        std::path::PathBuf::from("mantle")
    } else {
        let script_path = tmp.path().join("fake-mantle.sh");
        let script = "#!/bin/sh\nset -eu\nstate_dir=\"$2\"\nstore_dir=\"$4\"\nncl_file=\"$7\"\n[ -d \"$state_dir\" ]\n[ -d \"$store_dir\" ]\nout_path=\"$store_dir/177gxi892srzvsxabwhi5c1cgvjh4l6r-p2p-quorum\"\ncat \"$ncl_file\" > \"$out_path\"\nprintf '{\"schema\":\"crunch-build-report-v1\",\"outcomes\":[{\"outputs\":[{\"name\":\"out\",\"path\":\"%s\",\"artifact_attestation\":{\"logical_path\":\"/mantle/store/177gxi892srzvsxabwhi5c1cgvjh4l6r-p2p-quorum\"}}]}]}\\n' \"$out_path\"\n";
        std::fs::write(&script_path, script)?;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))?;
        script_path
    };

    // Start two live worker daemons with ZERO `nix-store` binary (explicit nonexistent path).
    let mut cfg_w1 = daemon_test_config(tmp.path().join("w1.sock"), "aspen1", "alice");
    cfg_w1.iroh_secret_key = Some(w1_key);
    cfg_w1.trusted_builder_keys.insert(coord_id.to_string());
    cfg_w1.executor_kind = P2pPoolExecutorKind::Auto;
    cfg_w1.mantle_bin = mantle_bin.clone();
    cfg_w1.nix_store_bin = std::path::PathBuf::from("/nonexistent/nix-store");
    let worker_1 = start_p2p_pool_daemon(cfg_w1).await?;

    let mut cfg_w2 = daemon_test_config(tmp.path().join("w2.sock"), "aspen2", "bob");
    cfg_w2.iroh_secret_key = Some(w2_key);
    cfg_w2.trusted_builder_keys.insert(coord_id.to_string());
    cfg_w2.executor_kind = P2pPoolExecutorKind::Mantle;
    cfg_w2.mantle_bin = mantle_bin.clone();
    cfg_w2.nix_store_bin = std::path::PathBuf::from("/nonexistent/nix-store");
    let worker_2 = start_p2p_pool_daemon(cfg_w2).await?;

    let w1_addr = *worker_1.bound_sockets().first().ok_or("w1 socket")?;
    let w2_addr = *worker_2.bound_sockets().first().ok_or("w2 socket")?;

    let coord_sock = tmp.path().join("coord.sock");
    let mut cfg_coord = daemon_test_config(coord_sock.clone(), "aspen3", "carol");
    cfg_coord.iroh_secret_key = Some(coord_key);
    cfg_coord.executor_kind = P2pPoolExecutorKind::Auto;
    cfg_coord.mantle_bin = mantle_bin;
    cfg_coord.nix_store_bin = std::path::PathBuf::from("/nonexistent/nix-store");
    cfg_coord.peers = vec![
        PeerCliSpec::parse(&format!("{w1_id}@{w1_addr}"))?,
        PeerCliSpec::parse(&format!("{w2_id}@{w2_addr}"))?,
    ];
    let coord = start_p2p_pool_daemon(cfg_coord).await?;

    let ncl_src = br#"{
  name = "kiln-p2p-iroh-quorum",
  system = "x86_64-linux",
  builder = "/bin/sh",
  args = ["-c", "echo 'zero-nix-quorum-ok' > $out"],
}"#;
    let drv_hash = blake3_hash_hex(ncl_src);
    let dispatch = send_unix_json(
        &coord_sock,
        &serde_json::json!({
            "kind": "build_dispatch",
            "drv_hash": drv_hash,
            "drv_path": "kiln-p2p-iroh-quorum.ncl",
            "nar_input_bytes": ncl_src.to_vec(),
            "include_nar_bytes": true,
        }),
    )
    .await?;

    assert_eq!(
        dispatch.get("kind").and_then(|v| v.as_str()),
        Some("build_dispatched"),
        "dispatch response: {dispatch}"
    );
    let output_path = dispatch
        .get("output_path")
        .and_then(|v| v.as_str())
        .ok_or("missing output_path")?;
    assert!(
        output_path.starts_with("/mantle/store/"),
        "expected /mantle/store/... logical output path, got {output_path}"
    );
    let verified: Vec<&str> = dispatch
        .get("verified_builders")
        .and_then(|v| v.as_array())
        .ok_or("missing verified_builders")?
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(verified.len(), 2);
    assert!(verified.contains(&"aspen1"));
    assert!(verified.contains(&"aspen2"));

    let nar_bytes: Vec<u8> = dispatch
        .get("nar_bytes")
        .and_then(|v| v.as_array())
        .ok_or("missing nar_bytes")?
        .iter()
        .filter_map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
        .collect();
    assert_eq!(
        dispatch.get("nar_bytes_len").and_then(|v| v.as_u64()),
        Some(nar_bytes.len() as u64)
    );
    assert_eq!(
        dispatch.get("blake3_digest").and_then(|v| v.as_str()),
        Some(blake3_hash_hex(&nar_bytes).as_str())
    );
    assert!(
        nar_bytes.starts_with(b"\x0d\x00\x00\x00\x00\x00\x00\x00nix-archive-1"),
        "expected canonical nix-archive-1 NAR bytes"
    );

    coord.shutdown().await?;
    worker_1.shutdown().await?;
    worker_2.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn iroh_unauthenticated_peer_rejected_from_build_dispatch_and_enroll_rate_limited()
-> Result<(), Box<dyn std::error::Error>> {
    use kiln_adapter_iroh::P2pPoolErrorCode;

    let server_ep = bind_loopback_endpoint(61, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    let rogue_ep = bind_loopback_endpoint(62, Vec::new()).await?;
    let enrolling_ep = bind_loopback_endpoint(63, Vec::new()).await?;
    let target = PeerDialTarget::DirectAddr(loopback_addr(&server_ep));

    let clock_now = Arc::new(AtomicU64::new(50_000));
    let clock_reader = Arc::clone(&clock_now);
    let clock = PoolClock::from_fn(move || clock_reader.load(Ordering::SeqCst));

    let mut initial_state = P2pPoolState::new("secure-builder", "britton", default_cap())?;
    initial_state.enroll_bootstrap_device("britton", "ed25519:bootstrap")?;
    let state = Arc::new(Mutex::new(initial_state));
    let executor = Arc::new(DeterministicMemoryBuildExecutor::honest());
    let handler = P2pPoolProtocolHandler::new(Arc::clone(&state), Arc::clone(&executor) as Arc<_>)
        .with_clock(clock);
    let router = spawn_p2p_pool_router(server_ep.clone(), handler);

    // 1. With no pending enrollment and rogue_ep NOT in allowlist, AccessLimit rejects at accept!
    let rogue_client =
        P2pPoolClient::new(rogue_ep.clone()).with_rpc_timeout(Duration::from_secs(3));
    let unauth_build = rogue_client
        .build_dispatch(
            &target,
            "drv-hash-rce",
            "/nix/store/cccccccccccccccccccccccccccccccc-evil.drv",
            b"evil-payload",
        )
        .await;
    assert!(
        unauth_build.is_err(),
        "unauthenticated peer must be rejected from BuildDispatch"
    );
    assert_eq!(
        executor.invocation_count(),
        0,
        "executor must NEVER run for unauthenticated peer"
    );

    // 2. Even while an enrollment link code IS active, unauthenticated peers are STILL rejected
    //    from BuildDispatch and PoolStatus with Unauthorized and 0 executor invocations!
    let code = {
        let mut guard = state.lock().await;
        guard.issue_link_code("britton", "ed25519:bootstrap", &[0x77; 32], 50_000)?
    };

    let unauth_during_enroll = rogue_client
        .build_dispatch(
            &target,
            "drv-hash-rce-2",
            "/nix/store/cccccccccccccccccccccccccccccccc-evil2.drv",
            b"evil-payload-2",
        )
        .await;
    assert!(
        matches!(
            unauth_during_enroll,
            Err(P2pPoolError::RemoteError {
                code: P2pPoolErrorCode::Unauthorized,
                ..
            })
        ),
        "expected Unauthorized during enrollment window, got {unauth_during_enroll:?}"
    );
    assert!(matches!(
        rogue_client.pool_status(&target).await,
        Err(P2pPoolError::RemoteError {
            code: P2pPoolErrorCode::Unauthorized,
            ..
        })
    ));
    assert_eq!(executor.invocation_count(), 0);

    // 3. EnrollRedeem rejects spoofed endpoint key device_id and rate-limits after 5 failures!
    let spoofed_device = format!("ed25519:{}", enrolling_ep.id());
    let spoof_err = rogue_client
        .enroll_redeem(&target, &code.token, &spoofed_device)
        .await;
    assert!(
        matches!(
            spoof_err,
            Err(P2pPoolError::RemoteError {
                code: P2pPoolErrorCode::LinkCodeRejected,
                ..
            })
        ),
        "spoofed device_id must fail closed, got {spoof_err:?}"
    );

    for _ in 0..4 {
        let _ = rogue_client
            .enroll_redeem(&target, "kiln-link-v1-bogus", "rogue-dev")
            .await;
    }
    let rate_limited = rogue_client
        .enroll_redeem(&target, &code.token, "rogue-dev")
        .await;
    assert!(
        matches!(
            rate_limited,
            Err(P2pPoolError::RemoteError {
                code: P2pPoolErrorCode::RateLimited,
                ..
            })
        ),
        "6th failed enrollment attempt must be rate-limited, got {rate_limited:?}"
    );

    // 4. Legitimate enrolling peer redeems the code bound to its own remote_id, becoming authorized!
    let enrolling_client =
        P2pPoolClient::new(enrolling_ep.clone()).with_rpc_timeout(Duration::from_secs(5));
    let member = enrolling_client
        .enroll_redeem(&target, &code.token, &spoofed_device)
        .await?;
    assert_eq!(member, "britton");
    assert_eq!(
        state
            .lock()
            .await
            .enrolled_endpoint_for_device(&spoofed_device),
        Some(enrolling_ep.id())
    );
    let artifact = enrolling_client
        .build_dispatch(
            &target,
            "drv-hash-authorized",
            "/nix/store/cccccccccccccccccccccccccccccccc-ok.drv",
            b"ok",
        )
        .await?;
    assert_eq!(artifact.builder_id, "secure-builder");
    assert_eq!(executor.invocation_count(), 1);

    router.shutdown().await?;
    rogue_ep.close().await;
    enrolling_ep.close().await;
    Ok(())
}

#[tokio::test]
async fn iroh_loopback_bao_manifest_roundtrip_digest_integrity_and_ranked_fallback()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. Honest x86_64-linux builder over live Iroh P2P QUIC (zero SSH nix copy).
    let good_ep = bind_loopback_endpoint(71, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    // 2. Wrong-target aarch64-linux builder (must reject x86_64-linux dispatch fail-closed).
    let arm_ep = bind_loopback_endpoint(72, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    // 3. Tampered builder returning corrupted Bao output blob (must fail closed with DigestMismatch).
    let tampered_ep = bind_loopback_endpoint(73, vec![P2P_BUILDER_POOL_ALPN.to_vec()]).await?;
    // 4. Coordinator client endpoint.
    let client_ep = bind_loopback_endpoint(74, Vec::new()).await?;

    let good_target = PeerDialTarget::DirectAddr(loopback_addr(&good_ep));
    let arm_target = PeerDialTarget::DirectAddr(loopback_addr(&arm_ep));
    let tampered_target = PeerDialTarget::DirectAddr(loopback_addr(&tampered_ep));

    let good_bao_exec = Arc::new(DeterministicBaoManifestExecutor::honest());
    let mut good_state = P2pPoolState::new("aspen2-x86", "britton", default_cap())?;
    good_state.authorize_endpoint(client_ep.id());
    let good_handler = P2pPoolProtocolHandler::new(
        Arc::new(Mutex::new(good_state)),
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .with_bao_executor(
        Arc::clone(&good_bao_exec) as Arc<dyn kiln_adapter_iroh::BaoManifestBuildExecutor>
    )
    .with_supported_targets(["x86_64-linux"]);

    let mut arm_state = P2pPoolState::new("aspen-arm", "britton", default_cap())?;
    arm_state.authorize_endpoint(client_ep.id());
    let arm_handler = P2pPoolProtocolHandler::new(
        Arc::new(Mutex::new(arm_state)),
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .with_bao_executor(Arc::new(DeterministicBaoManifestExecutor::honest()))
    .with_supported_targets(["aarch64-linux"]);

    let mut tampered_state = P2pPoolState::new("rogue-x86", "mallory", default_cap())?;
    tampered_state.authorize_endpoint(client_ep.id());
    let tampered_handler = P2pPoolProtocolHandler::new(
        Arc::new(Mutex::new(tampered_state)),
        Arc::new(DeterministicMemoryBuildExecutor::honest()),
    )
    .with_bao_executor(Arc::new(
        DeterministicBaoManifestExecutor::with_tampered_output_digest(),
    ))
    .with_supported_targets(["x86_64-linux"]);

    let good_router = spawn_p2p_pool_router(good_ep.clone(), good_handler);
    let arm_router = spawn_p2p_pool_router(arm_ep.clone(), arm_handler);
    let tampered_router = spawn_p2p_pool_router(tampered_ep.clone(), tampered_handler);

    let client = P2pPoolClient::new(client_ep.clone()).with_rpc_timeout(Duration::from_secs(10));

    let src_bytes = b"pub fn liquid_kernel() -> u64 { 0xCAFE_BABE }\n".to_vec();
    let warm_entry = compute_bao_cas_entry("crates/liquid/src/lib.rs", &src_bytes)?;
    let cargo_entry = compute_bao_cas_entry("Cargo.toml", b"[package]\nname = \"liquid\"\n")?;
    let unit_id = blake3_hash_hex(b"liquid-cargo-unit-1");
    let manifest = BaoBuildDispatchManifest::new(
        unit_id.clone(),
        BaoBuildUnitKind::Cargo,
        "x86_64-linux",
        "cargo:liquid",
        vec![warm_entry.clone(), cargo_entry],
    )?;
    assert_eq!(manifest.schema, BAO_BUILD_MANIFEST_SCHEMA);

    // Only send the cold-miss blob inline; warm inputs are referenced by digest only!
    let inline_inputs = std::collections::BTreeMap::from([(warm_entry.blake3_digest, src_bytes)]);

    // A. Direct round-trip to honest x86_64-linux builder succeeds and verifies output digests.
    let direct = client
        .dispatch_bao_manifest_build(&good_target, &manifest, &inline_inputs)
        .await?;
    assert_eq!(direct.receipt.schema, BAO_BUILD_RECEIPT_SCHEMA);
    assert_eq!(direct.receipt.builder_id, "aspen2-x86");
    assert_eq!(direct.receipt.unit_id, unit_id);
    assert_eq!(
        direct.receipt.input_manifest_digest,
        manifest.manifest_digest
    );
    assert_eq!(direct.receipt.output_entries.len(), 1);
    let out_entry = direct
        .receipt
        .output_entries
        .first()
        .ok_or("missing output entry")?;
    let out_blob = direct
        .inline_output_blobs
        .get(&out_entry.blake3_digest)
        .ok_or("missing inline output blob")?;
    assert_eq!(blake3_hash_hex(out_blob), out_entry.blake3_digest);

    // B. Wrong-target aarch64-linux builder rejects x86_64-linux build fail-closed.
    let wrong_target_err = client
        .dispatch_bao_manifest_build(&arm_target, &manifest, &inline_inputs)
        .await;
    assert!(matches!(
        wrong_target_err,
        Err(P2pPoolError::RemoteError {
            code: P2pPoolErrorCode::InvalidRequest,
            ..
        })
    ));

    // C. Tampered builder returning corrupted output blob fails closed with DigestMismatch.
    let tamper_err = client
        .dispatch_bao_manifest_build(&tampered_target, &manifest, &inline_inputs)
        .await;
    assert!(matches!(
        tamper_err,
        Err(P2pPoolError::DigestMismatch { .. })
    ));

    // D. Ranked fallback walks [tampered, wrong-arch, impersonating-host-id, honest] over Iroh
    // QUIC, rejecting identity spoofing fail-closed and landing on the verified honest peer!
    let ranked = vec![
        ("rogue-x86".to_owned(), tampered_target),
        ("aspen-arm".to_owned(), arm_target),
        ("expected-other-host".to_owned(), good_target.clone()),
        ("aspen2-x86".to_owned(), good_target.clone()),
    ];
    let (selected_host, fallback_res) = client
        .dispatch_bao_manifest_with_fallback(&ranked, &manifest, &inline_inputs)
        .await?;
    assert_eq!(selected_host, "aspen2-x86");
    assert_eq!(fallback_res.receipt, direct.receipt);
    assert_eq!(good_bao_exec.invocation_count(), 3);

    // E. When only an impersonating peer is in ranked_targets, fallback returns IdentityMismatch.
    let spoof_only = vec![("wrong-expected-host".to_owned(), good_target)];
    let spoof_err = client
        .dispatch_bao_manifest_with_fallback(&spoof_only, &manifest, &inline_inputs)
        .await;
    assert!(matches!(
        spoof_err,
        Err(P2pPoolError::IdentityMismatch {
            expected_builder,
            actual_builder,
            ..
        }) if expected_builder == "wrong-expected-host" && actual_builder == "aspen2-x86"
    ));

    good_router.shutdown().await?;
    arm_router.shutdown().await?;
    tampered_router.shutdown().await?;
    client_ep.close().await;
    Ok(())
}
