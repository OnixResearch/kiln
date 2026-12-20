#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{Endpoint, RelayMode, SecretKey, TransportAddr, Watcher};
use onix_fleet_wire_core::DEFAULT_MIN_FREE_BYTES;
use onixos_rescue::{
    BlessedGenerationState, BootEntryMatch, ExecutionMode, GcExecOutcome, HostStatusSnapshot,
    PROBE_TRANSPORT_IROH_QUIC_DIRECT, PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE, RESCUE_ALPN_STR,
    RESCUE_PROBE_REPORT_SCHEMA, RescueError, RescueHostPort, RescueProbeConfig,
    RescueProbeErrorReport, RescueProbeReport, RescueServer, RescueServerConfig, RescueService,
    RollbackAttemptsState, execute_rescue_probe, generate_and_write_secret_key,
    spawn_rescue_router,
};
use tokio::time::timeout;

const CURRENT_SYSTEM: &str =
    "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
const BLESSED_GENERATION: &str =
    "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";
const BLESSED_BLAKE3: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct ScopedDir(PathBuf);

impl ScopedDir {
    fn new(tag: &str) -> Result<Self, RescueError> {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "onixos-rescue-probe-it-{tag}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).map_err(|err| RescueError::Io {
            path: path.display().to_string(),
            detail: err.to_string(),
        })?;
        Ok(Self(path))
    }
}

impl Drop for ScopedDir {
    fn drop(&mut self) {
        let _removed = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct LoopbackRescueHost;

impl RescueHostPort for LoopbackRescueHost {
    fn inspect_status_state(&self) -> Result<HostStatusSnapshot, RescueError> {
        let gib = DEFAULT_MIN_FREE_BYTES;
        Ok(HostStatusSnapshot {
            disk_free_bytes: 48 * gib,
            disk_total_bytes: 100 * gib,
            current_system: CURRENT_SYSTEM.to_owned(),
            blessed_generation: Some(BlessedGenerationState {
                generation: BLESSED_GENERATION.to_owned(),
                generation_blake3: Some(BLESSED_BLAKE3.to_owned()),
                blessed_at: Some("2026-12-20T12:00:00Z".to_owned()),
                host: Some("aspen1".to_owned()),
            }),
            rollback_attempts: RollbackAttemptsState {
                attempts: 0,
                max_attempts: 1,
                last_target_generation: None,
                exhausted: false,
            },
        })
    }

    fn is_allowed_profile_rollback_target(
        &self,
        _target_generation: &str,
    ) -> Result<bool, RescueError> {
        Ok(false)
    }

    fn verify_boot_entry_exists(
        &self,
        target_generation: &str,
    ) -> Result<BootEntryMatch, RescueError> {
        Err(RescueError::BootEntryNotFound {
            target: target_generation.to_owned(),
        })
    }

    fn commit_one_shot_rollback(
        &self,
        _target_generation: &str,
        _next_attempts: u32,
        _boot_match: &BootEntryMatch,
    ) -> Result<(), RescueError> {
        Ok(())
    }

    fn run_gc(
        &self,
        _mode: ExecutionMode,
        _min_free_mb: Option<u64>,
    ) -> Result<GcExecOutcome, RescueError> {
        let gib = DEFAULT_MIN_FREE_BYTES;
        Ok(GcExecOutcome {
            lock_acquired: true,
            exit_code: 0,
            summary: "noop".to_owned(),
            disk_free_bytes_after: 48 * gib,
            disk_total_bytes_after: 100 * gib,
        })
    }

    fn trigger_reboot(&self) -> Result<(), RescueError> {
        Ok(())
    }
}

async fn bind_loopback_server_endpoint() -> Result<(Endpoint, SocketAddr), RescueError> {
    let loopback = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .secret_key(SecretKey::generate())
        .bind_addr(loopback)
        .map_err(|err| RescueError::Transport {
            detail: format!("bind_addr failed: {err}"),
        })?
        .bind()
        .await
        .map_err(|err| RescueError::Transport {
            detail: format!("endpoint bind failed: {err}"),
        })?;

    let mut watcher = endpoint.watch_addr();
    let direct_addr = timeout(Duration::from_secs(5), async {
        loop {
            let addr = watcher.get();
            if let Some(ip_addr) = addr.addrs.iter().find_map(|transport| match transport {
                TransportAddr::Ip(sock) => Some(*sock),
                _ => None,
            }) {
                return Ok::<SocketAddr, RescueError>(ip_addr);
            }
            if watcher.updated().await.is_err() {
                return Err(RescueError::Transport {
                    detail: "endpoint addr watcher closed".to_owned(),
                });
            }
        }
    })
    .await
    .map_err(|_| RescueError::Deadline)??;
    Ok((endpoint, direct_addr))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rescue_serve_and_probe_end_to_end_allows_authorized_peer_and_denies_unauthorized_peer()
-> Result<(), RescueError> {
    let dir = ScopedDir::new("e2e")?;
    let allowed_key_path = dir.0.join("allowed.key");
    let denied_key_path = dir.0.join("denied.key");
    let allowed_id = generate_and_write_secret_key(&allowed_key_path, false)?;
    let _denied_id = generate_and_write_secret_key(&denied_key_path, false)?;

    let (server_ep, server_direct_addr) = bind_loopback_server_endpoint().await?;
    let server_id = server_ep.id();

    let mut allowlist = BTreeSet::new();
    let _inserted = allowlist.insert(allowed_id);
    let service = Arc::new(RescueService::new(
        Arc::new(LoopbackRescueHost) as Arc<dyn RescueHostPort>
    ));
    let server = RescueServer::new(allowlist, service, RescueServerConfig::standard())?;
    let router = spawn_rescue_router(server_ep, server);

    // 1. In-process library execute_rescue_probe: authorized peer -> status: ok.
    let lib_cfg = RescueProbeConfig {
        target_endpoint_id: server_id,
        direct_addr: server_direct_addr,
        key_file: allowed_key_path.clone(),
        alpn: RESCUE_ALPN_STR.to_owned(),
        timeout: Duration::from_secs(10),
    };
    let lib_report = execute_rescue_probe(&lib_cfg).await?;
    assert_eq!(lib_report.schema, RESCUE_PROBE_REPORT_SCHEMA);
    assert_eq!(lib_report.status, "ok");
    assert_eq!(
        lib_report.verification_class,
        PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE
    );
    assert_eq!(lib_report.caller_endpoint_id, allowed_id.to_string());
    assert_eq!(lib_report.target_endpoint_id, server_id.to_string());
    assert_eq!(lib_report.direct_addr, server_direct_addr.to_string());
    assert_eq!(lib_report.current_system, CURRENT_SYSTEM);
    assert_eq!(
        lib_report
            .blessed_generation
            .as_ref()
            .map(|b| b.generation.as_str()),
        Some(BLESSED_GENERATION)
    );
    assert!(!lib_report.non_claims.is_empty());
    assert_eq!(
        lib_report.observation.transport,
        PROBE_TRANSPORT_IROH_QUIC_DIRECT
    );
    assert_eq!(lib_report.observation.non_claims, lib_report.non_claims);

    // 2. Real CLI binary `onixos-rescue probe --json`: authorized peer -> exit 0 + status: ok.
    let bin = env!("CARGO_BIN_EXE_onixos-rescue");
    let server_id_hex = server_id.to_string();
    let direct_addr_str = server_direct_addr.to_string();
    let allowed_key_for_cli = allowed_key_path.clone();
    let server_id_for_cli = server_id_hex.clone();
    let direct_addr_for_cli = direct_addr_str.clone();
    let ok_output = tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .args([
                "probe",
                "--endpoint-id",
                &server_id_for_cli,
                "--direct-addr",
                &direct_addr_for_cli,
                "--key-file",
            ])
            .arg(&allowed_key_for_cli)
            .args(["--alpn", RESCUE_ALPN_STR, "--timeout-secs", "10", "--json"])
            .output()
    })
    .await
    .map_err(|err| RescueError::Transport {
        detail: format!("spawn_blocking join error: {err}"),
    })?
    .map_err(|err| RescueError::Io {
        path: bin.to_owned(),
        detail: err.to_string(),
    })?;
    assert!(
        ok_output.status.success(),
        "authorized probe CLI failed: stderr={}",
        String::from_utf8_lossy(&ok_output.stderr)
    );
    let cli_report: RescueProbeReport =
        serde_json::from_slice(&ok_output.stdout).map_err(|err| RescueError::InvalidRequest {
            reason: format!("invalid probe JSON output: {err}"),
        })?;
    assert_eq!(cli_report.schema, RESCUE_PROBE_REPORT_SCHEMA);
    assert_eq!(cli_report.status, "ok");
    assert_eq!(
        cli_report.verification_class,
        PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE
    );
    assert_eq!(cli_report.target_endpoint_id, server_id_hex);
    assert_eq!(cli_report.direct_addr, direct_addr_str);
    assert_eq!(cli_report.current_system, CURRENT_SYSTEM);
    assert_eq!(
        cli_report
            .blessed_generation
            .as_ref()
            .and_then(|b| b.generation_blake3.as_deref()),
        Some(BLESSED_BLAKE3)
    );
    assert!(!cli_report.non_claims.is_empty());
    assert_eq!(cli_report.observation.target_endpoint_id, server_id_hex);

    // 3. In-process library execute_rescue_probe: unauthorized peer -> fail-closed deny.
    let denied_cfg = RescueProbeConfig {
        target_endpoint_id: server_id,
        direct_addr: server_direct_addr,
        key_file: denied_key_path.clone(),
        alpn: RESCUE_ALPN_STR.to_owned(),
        timeout: Duration::from_secs(10),
    };
    let denied_lib_res = execute_rescue_probe(&denied_cfg).await;
    assert!(matches!(denied_lib_res, Err(RescueError::Transport { .. })));

    // 4. Real CLI binary `onixos-rescue probe --json`: unauthorized peer -> non-zero + status: denied.
    let server_id_for_deny = server_id_hex.clone();
    let direct_addr_for_deny = direct_addr_str.clone();
    let denied_key_for_cli = denied_key_path.clone();
    let denied_output = tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .args([
                "probe",
                "--endpoint-id",
                &server_id_for_deny,
                "--direct-addr",
                &direct_addr_for_deny,
                "--key-file",
            ])
            .arg(&denied_key_for_cli)
            .args(["--alpn", RESCUE_ALPN_STR, "--timeout-secs", "10", "--json"])
            .output()
    })
    .await
    .map_err(|err| RescueError::Transport {
        detail: format!("spawn_blocking join error: {err}"),
    })?
    .map_err(|err| RescueError::Io {
        path: bin.to_owned(),
        detail: err.to_string(),
    })?;
    assert!(
        !denied_output.status.success(),
        "unauthorized probe must fail closed"
    );
    let err_report: RescueProbeErrorReport = serde_json::from_slice(&denied_output.stdout)
        .map_err(|err| RescueError::InvalidRequest {
            reason: format!(
                "invalid denied probe JSON output: {err}; stdout={}",
                String::from_utf8_lossy(&denied_output.stdout)
            ),
        })?;
    assert_eq!(err_report.schema, RESCUE_PROBE_REPORT_SCHEMA);
    assert_eq!(err_report.status, "denied");
    assert_eq!(err_report.target_endpoint_id, server_id_hex);
    assert!(!err_report.non_claims.is_empty());

    // 5. Wrong target --endpoint-id fails closed (Ed25519 identity mismatch).
    let wrong_target_id = SecretKey::from_bytes(&[99u8; 32]).public();
    let mismatch_cfg = RescueProbeConfig {
        target_endpoint_id: wrong_target_id,
        direct_addr: server_direct_addr,
        key_file: allowed_key_path,
        alpn: RESCUE_ALPN_STR.to_owned(),
        timeout: Duration::from_secs(3),
    };
    let mismatch_res = execute_rescue_probe(&mismatch_cfg).await;
    assert!(mismatch_res.is_err());

    let _shutdown = timeout(Duration::from_secs(5), router.shutdown()).await;
    Ok(())
}
