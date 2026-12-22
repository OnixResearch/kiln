//! Authenticated Iroh transport for the existing native Lattice workflow contract.
//! CI consumers use their existing Unix workflow port through a controller-local proxy.
//!
//! Note: The Nix store blob mesh (`/onix/store-blobs/1`, `/onix/store-lookup/1`,
//! `onix.store-have.v1`) and BLAKE3 eval-cache/drvcs mesh (`/onix/eval-cache/1`) are owned
//! by `OnixResearch/mantle` (`crates/mantle-iroh-mesh`).

#![forbid(unsafe_code)]

pub mod aspen_world_bridge;
pub mod fleet_state_sync;
pub(crate) mod framed_wire;
pub mod memo_archive;
pub mod nat_dialer;
pub mod p2p_pool_transport;
mod profile;
mod qlog;
mod rpc;
mod ticket;
mod transport;
pub mod tree_cache;
pub mod verify_dispatch;

pub use aspen_world_bridge::{
    ASPEN_QEMU_ALL_11_GATES_MASK, AspenBridgeError, AspenQemuGateReceiptWire,
    AspenWorldPromotionWireBundle, BOOT_BLESS_POLICY_SCHEMA, CANONICAL_FLEET_NAMESPACES,
    DEFAULT_VAULT_IROH_PORT, EXPECTED_KEXEC_WATCHDOG_SEC, EXPECTED_REBOOT_WATCHDOG_SEC,
    EXPECTED_RUNTIME_WATCHDOG_SEC, FLEET_PROMOTION_PROOF_BUNDLE_SCHEMA,
    FLEET_PROMOTION_PROOF_DOMAIN, FLEET_WORLD_DELTA_REQUEST_DOMAIN,
    FLEET_WORLD_DELTA_REQUEST_SCHEMA, FleetPromotionProofBundle, FleetWorldDeltaRequest,
    FleetWorldEpoch, GENERATION_CONTENT_DIGEST_DOMAIN, GENERATION_PREFLIGHT_PROOF_DOMAIN,
    GENERATION_PREFLIGHT_REPORT_SCHEMA, GENESIS_WORLD_HEAD_BLAKE3, GenerationPreflightReport,
    LOCAL_VAULT_HTTP_ENDPOINT, MAX_CONFIG_FILE_BYTES, MAX_PROOF_BUNDLE_BYTES,
    MAX_SIGNING_KEY_FILE_BYTES, MAX_SYSTEMD_UNIT_BYTES, MAX_SYSTEMD_UNIT_FILES,
    PreflightCheckResult, PreflightOptions, SYSTEMD_DAG_PROOF_DOMAIN, SYSTEMD_DAG_REPORT_SCHEMA,
    SystemdCycle, SystemdDagEdge, SystemdDagReport, VAULT_ALPN, VAULT_FAILOVER_PLAN_DOMAIN,
    VAULT_FAILOVER_PLAN_SCHEMA, VaultEndpointKind, VaultFailoverEndpoint, VaultFailoverPlan,
    VaultQuorumMode, compute_generation_content_blake3, compute_promotion_proof_bundle_blake3,
    load_and_verify_promotion_proof_bundle, load_and_verify_promotion_proof_bundle_integrity_only,
    load_ed25519_signing_key_file, parse_strict_ed25519_public_key_hex,
    sign_promotion_proof_bundle, systemd_escape_device_path, systemd_escape_mount_path,
    validate_direct_lan_ipv4, verify_generation_preflight,
    verify_generation_preflight_with_options, verify_promotion_proof_bundle,
    verify_promotion_proof_bundle_against_generation, verify_promotion_proof_bundle_integrity_only,
    verify_systemd_unit_dag,
};
pub use fleet_state_sync::{
    ConvergenceAction, ConvergenceBlockReason, ConvergenceDeferReason,
    DEFAULT_KV_EXPIRY_CHECK_INTERVAL, DEFAULT_KV_EXPIRY_HORIZON, DEFAULT_MAX_FUTURE_SKEW_MS,
    DEFAULT_MAX_TELEMETRY_AGE_MS, DEFAULT_MIN_FREE_BYTES, DEPLOY_ALPN,
    DESIRED_HOST_GENERATION_SCHEMA, DESIRED_KEY_PREFIX, DISK_CRITICAL_USED_PCT, DISK_WARN_USED_PCT,
    DesiredHostGeneration, DiskHealthReport, DiskHealthStatus, FLEET_STATE_ALPN, FleetStateError,
    FleetStateMesh, FleetStateMeshConfig, HostConvergenceInput, LIVE_HOST_TELEMETRY_SCHEMA,
    LIVE_KEY_PREFIX, LiveHostTelemetry, MAX_SIGNED_ENVELOPE_BYTES, SIGNED_ENVELOPE_DOMAIN_DESIRED,
    SIGNED_ENVELOPE_DOMAIN_LIVE, SignedEnvelope, canonical_json_bytes,
    default_fleet_state_topic_id, desired_state_key, ed25519_public_key_hex_from_seed,
    ed25519_signing_key_from_iroh, encode_hex_lower, evaluate_disk_health, live_telemetry_key,
    parse_ed25519_public_key_hex, parse_endpoint_id, plan_host_convergence,
    sign_desired_generation, sign_desired_generation_from_seed, sign_live_telemetry,
    signing_key_public_hex, validate_nix_store_path, verify_desired_generation,
    verify_live_telemetry,
};

pub use memo_archive::{
    IROH_MEMOIZER_SCHEMA, IrohMemoEntry, IrohMemoizerBridge, MANTLE_CAS_PEERS_SCHEMA,
    MantleCasPeer, MantleCasPeersManifest, MemoArchiveError, MemoLookupVerdict,
    SCOPED_CLAIM_ARCHIVE_SCHEMA, ScopedClaimArchiveIndexEntry, ScopedClaimArchivePack,
    ScopedClaimArchiveStore, ScopedClaimInput, ZeroBloatStats, blake3_hash_hex,
    load_mantle_cas_peers_manifest, parse_mantle_cas_peers_manifest,
};
pub use nat_dialer::{
    DEVICE_LINK_CODE_TTL_SECS, DeviceEnrollmentRegistry, DeviceLinkCode, DialerError,
    LINK_CODE_PREFIX, LIVENESS_CLOSE_CODE, LIVENESS_CLOSE_REASON, LIVENESS_PROBE_TIMEOUT,
    LinkCodeError, MAX_DEVICES_PER_MEMBER, MAX_RESILIENT_POOLED_PEERS, ResilientPeerDialer,
    relay_only_endpoint_addr,
};
pub use p2p_pool_transport::{
    BAO_BUILD_MANIFEST_SCHEMA, BAO_BUILD_RECEIPT_SCHEMA, BAO_CHUNK_BYTES, BaoBuildDispatchManifest,
    BaoBuildOutputManifest, BaoBuildUnitKind, BaoCasEntry, BaoManifestBuildExecutor,
    BaoManifestBuildResult, BuildArtifact, DEFAULT_MAX_CONCURRENT_POOL_STREAMS,
    DEFAULT_MAX_P2P_POOL_FRAME_BYTES, DEFAULT_P2P_POOL_NAME, DEFAULT_P2P_POOL_RPC_TIMEOUT,
    DEFAULT_P2P_POOL_SOCKET, DEFAULT_PEER_PROBE_INTERVAL, DEFAULT_PEER_PROBE_TIMEOUT,
    DaemonBuildDispatchReport, DeterministicBaoManifestExecutor, DeterministicMemoryBuildExecutor,
    ExecutedBaoManifestBuild, ExecutedNarBuild, HybridBuildExecutor, IROH_SECRET_KEY_FILENAME,
    LendingCapSnapshot, MAX_BAO_INLINE_PAYLOAD_BYTES, MAX_BAO_MANIFEST_INPUTS,
    MAX_BAO_MANIFEST_OUTPUTS, MAX_DAEMON_UNIX_RPC_BYTES, MIN_QUORUM_DISTINCT_OWNERS,
    MantleBuildExecutor, NarBuildExecutor, NixStoreBuildExecutor, P2P_BUILDER_POOL_ALPN,
    P2P_POOL_FRAME_HEADER_BYTES, P2pPoolAdmissionMode, P2pPoolClient, P2pPoolDaemonConfig,
    P2pPoolDaemonHandle, P2pPoolError, P2pPoolErrorCode, P2pPoolExecutorKind, P2pPoolLendConfig,
    P2pPoolProtocolHandler, P2pPoolRequest, P2pPoolResponse, P2pPoolState, PeerCliSpec,
    PeerDialTarget, PeerStatusSnapshot, PoolClock, PoolPeer, PoolStatusSnapshot,
    QuorumBuildCoordinator, QuorumBuildResult, RegisteredPeerRecord, compute_bao_cas_entry,
    compute_bao_outboard_blake3, encode_canonical_nar, load_iroh_secret_key_readonly,
    load_or_create_iroh_secret_key, parse_blake3_hex, parse_memory_mib, read_framed_message,
    run_p2p_pool_daemon_blocking, spawn_p2p_pool_router, start_p2p_pool_daemon,
    start_p2p_pool_daemon_with_executor, write_framed_message,
};
pub use profile::{ALPN, IROH_VERSION, PROFILE_SCHEMA, Profile};
pub use qlog::{
    BoundedQlogCapture, BoundedQlogTrace, MAX_QLOG_FILES, MAX_QLOG_TRACE_BYTES, QlogCaptureConfig,
};
pub use rpc::{
    IRPC_ALPN, WorkflowExchangeCall, WorkflowExchangeReply, WorkflowRpcClient, WorkflowRpcHandler,
    WorkflowRpcMessage, WorkflowRpcProtocol, WorkflowStreamCall, WorkflowStreamFrame,
    WorkflowStreamReceiver, WorkflowStreamSender, spawn_in_process_rpc,
};
use serde::{Deserialize, Serialize};
pub use ticket::{
    MAX_TICKET_BYTES, RedactedEndpointTicket, decode_endpoint_ticket, encode_endpoint_ticket,
};
pub use transport::{
    IrohClient, MAX_POOLED_CONNECTIONS, POOL_IDLE_TIMEOUT_MS, TransportReadiness,
    admit_discovered_endpoint, bind_endpoint, bind_endpoint_with_qlog, serve_proxy, serve_worker,
    serve_worker_with_readiness,
};
pub use tree_cache::{
    BLAKE3_HEX_LEN, DERIVATION_GRAPH_SCHEMA, DerivationGraphAnnouncement, DerivationNodeDescriptor,
    InMemoryTreeCacheServer, MAX_ANNOUNCED_DERIVATIONS, MAX_ANNOUNCED_PARENTS, MAX_PEER_ID_BYTES,
    MAX_TREE_CACHE_CHUNK_BYTES, TREE_CACHE_ALPN, TreeCacheError, TreeCacheRequest,
    TreeCacheResponse, TreeCacheResponseStatus, is_canonical_blake3_hex,
};
pub use verify_dispatch::{
    DEFAULT_MAX_CONCURRENT_VERIFY_STREAMS, DEFAULT_MAX_VERIFY_FRAME_BYTES,
    DEFAULT_MAX_VERIFY_LOG_BYTES, DEFAULT_MAX_VERIFY_RECEIPT_BYTES,
    DEFAULT_VERIFY_IDLE_CONNECTION_TIMEOUT, DEFAULT_VERIFY_REQUEST_READ_TIMEOUT,
    DEFAULT_VERIFY_RPC_TIMEOUT, MAX_VERIFY_REQUEST_BYTES, SelectedKvmVerifier, VERIFY_ALPN,
    VERIFY_FRAME_HEADER_BYTES, VerifierPeerCandidate, VerifyDispatchClient, VerifyDispatchError,
    VerifyDispatchOutcome, VerifyDispatchServer, VerifyJobRequest, VerifyJobResult,
    VerifyRunnerFuture, VerifyRunnerPort, VerifyStreamFrame, canonical_python_json_string,
    compute_canonical_receipt_blake3, select_best_kvm_verifier, spawn_verify_dispatch_router,
    validate_verify_result,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Error {
    InvalidProfile,
    PeerDenied,
    InvalidRequest,
    InvalidResponse,
    FrameTooLarge,
    Transport,
    Deadline,
    LocalSocket,
    Provider,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidProfile => "Iroh workflow profile is not admitted",
            Self::PeerDenied => "Iroh workflow peer is not enrolled",
            Self::InvalidRequest => "Iroh workflow request is not admitted",
            Self::InvalidResponse => "Iroh workflow response is not admitted",
            Self::FrameTooLarge => "Iroh workflow frame exceeds its bound",
            Self::Transport => "Iroh workflow transport failed; recover any possible dispatch",
            Self::Deadline => "Iroh workflow deadline expired; recover any possible dispatch",
            Self::LocalSocket => "Iroh workflow local socket failed",
            Self::Provider => "Iroh worker Lattice exchange failed; recover any possible dispatch",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for Error {}
