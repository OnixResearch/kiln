#![cfg(target_os = "linux")]

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
use kiln_adapter_iroh::{
    DEVICE_LINK_CODE_TTL_SECS, DeterministicMemoryBuildExecutor, LINK_CODE_PREFIX, LinkCodeError,
    P2P_BUILDER_POOL_ALPN, P2pPoolClient, P2pPoolError, P2pPoolProtocolHandler, P2pPoolState,
    PeerDialTarget, PoolClock, PoolPeer, QuorumBuildCoordinator, RegisteredPeerRecord,
    blake3_hash_hex, spawn_p2p_pool_router,
};
use kiln_fleet_core::p2p_builder_pool::LendingCapSpec;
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
        assert!(!guard.enrollment().is_device_authorized("britton", "ed25519:aspen3"));
        assert!(guard.enrollment().is_device_authorized("britton", "ed25519:britton-desktop"));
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

    let state_a = Arc::new(Mutex::new(P2pPoolState::new("aspen3", "alice", default_cap())?));
    let state_b = Arc::new(Mutex::new(P2pPoolState::new("leviathan", "bob", default_cap())?));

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
    assert_eq!(result.blake3_digest, blake3_hash_hex(&result.artifact.nar_bytes));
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

    let router_a = spawn_p2p_pool_router(
        honest_a_ep.clone(),
        P2pPoolProtocolHandler::new(
            Arc::new(Mutex::new(P2pPoolState::new("honest-a", "alice", default_cap())?)),
            Arc::clone(&exec_a) as Arc<_>,
        ),
    );
    let router_rogue = spawn_p2p_pool_router(
        rogue_b_ep.clone(),
        P2pPoolProtocolHandler::new(
            Arc::new(Mutex::new(P2pPoolState::new("rogue-b", "bob", default_cap())?)),
            Arc::clone(&exec_rogue) as Arc<_>,
        ),
    );
    let router_c = spawn_p2p_pool_router(
        honest_c_ep.clone(),
        P2pPoolProtocolHandler::new(
            Arc::new(Mutex::new(P2pPoolState::new("honest-c", "carol", default_cap())?)),
            Arc::clone(&exec_c) as Arc<_>,
        ),
    );
    let router_d = spawn_p2p_pool_router(
        honest_d_ep.clone(),
        P2pPoolProtocolHandler::new(
            Arc::new(Mutex::new(P2pPoolState::new("honest-d", "dave", default_cap())?)),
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
