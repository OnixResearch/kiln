//! Bounded Iroh QUIC transport for `/onix/rescue/1`.
//!
//! Enforces:
//! - Non-empty Ed25519 peer allowlist checked immediately on `accept` (close code 403).
//! - 4-byte big-endian length-prefixed JSON framing capped at 64 KiB with incremental
//!   8 KiB reads (zero eager OOM pre-allocation from untrusted wire lengths).
//! - Per-stream slowloris read timeout, idle connection close timeout, end-to-end RPC
//!   timeout, and bounded concurrency semaphore.
//! - Blocking host execution isolated onto `tokio::task::spawn_blocking`.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::host::RescueService;
use crate::protocol::{
    DEFAULT_IDLE_CONNECTION_TIMEOUT_SECS, DEFAULT_MAX_CONCURRENT_STREAMS,
    DEFAULT_REQUEST_READ_TIMEOUT_SECS, DEFAULT_RPC_TIMEOUT_SECS, MAX_RESCUE_FRAME_BYTES,
    PEER_DENIED_CLOSE_CODE, RESCUE_ALPN, RescueError, RescueRequest, RescueResponse,
};

const FRAME_LEN_HEADER_BYTES: usize = 4;
const FRAME_READ_CHUNK_BYTES: usize = 8 * 1024;
const INITIAL_FRAME_ALLOC_CAP_BYTES: usize = 16 * 1024;

/// Bounded runtime limits for [`RescueServer`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RescueServerConfig {
    pub max_frame_bytes: u64,
    pub max_concurrent_streams: u64,
    pub request_read_timeout: Duration,
    pub idle_connection_timeout: Duration,
    pub rpc_timeout: Duration,
}

impl RescueServerConfig {
    /// Construct standard production limits explicitly.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            max_frame_bytes: MAX_RESCUE_FRAME_BYTES,
            max_concurrent_streams: DEFAULT_MAX_CONCURRENT_STREAMS,
            request_read_timeout: Duration::from_secs(DEFAULT_REQUEST_READ_TIMEOUT_SECS),
            idle_connection_timeout: Duration::from_secs(DEFAULT_IDLE_CONNECTION_TIMEOUT_SECS),
            rpc_timeout: Duration::from_secs(DEFAULT_RPC_TIMEOUT_SECS),
        }
    }

    /// Validate non-zero bounds and frame ceiling fail-closed.
    ///
    /// # Errors
    /// Returns [`RescueError::InvalidBounds`] if any bound is zero or exceeds protocol caps.
    pub fn validate(&self) -> Result<u64, RescueError> {
        if self.max_frame_bytes == 0 || self.max_frame_bytes > MAX_RESCUE_FRAME_BYTES {
            return Err(RescueError::InvalidBounds {
                reason: format!(
                    "max_frame_bytes ({}) must be in [1, {MAX_RESCUE_FRAME_BYTES}]",
                    self.max_frame_bytes
                ),
            });
        }
        if self.max_concurrent_streams == 0 {
            return Err(RescueError::InvalidBounds {
                reason: "max_concurrent_streams must be >= 1".to_owned(),
            });
        }
        if self.request_read_timeout.is_zero()
            || self.idle_connection_timeout.is_zero()
            || self.rpc_timeout.is_zero()
        {
            return Err(RescueError::InvalidBounds {
                reason: "timeouts must be non-zero".to_owned(),
            });
        }
        let _fits_usize = usize::try_from(self.max_concurrent_streams).map_err(|_| {
            RescueError::InvalidBounds {
                reason: "max_concurrent_streams exceeds platform usize".to_owned(),
            }
        })?;
        Ok(self.max_concurrent_streams)
    }
}

/// Authenticated `/onix/rescue/1` Iroh QUIC protocol handler.
#[derive(Clone)]
pub struct RescueServer {
    allowed_peers: Arc<BTreeSet<EndpointId>>,
    service: Arc<RescueService>,
    config: RescueServerConfig,
    concurrency: Arc<Semaphore>,
}

impl fmt::Debug for RescueServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RescueServer")
            .field("allowed_peer_count", &self.allowed_peers.len())
            .field("service", &self.service)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl RescueServer {
    /// Construct an authenticated [`RescueServer`], rejecting empty allowlists and invalid bounds
    /// fail-closed.
    ///
    /// # Errors
    /// Returns [`RescueError::EmptyAllowlist`] or [`RescueError::InvalidBounds`].
    pub fn new(
        allowed_peers: BTreeSet<EndpointId>,
        service: Arc<RescueService>,
        config: RescueServerConfig,
    ) -> Result<Self, RescueError> {
        if allowed_peers.is_empty() {
            return Err(RescueError::EmptyAllowlist);
        }
        let permits_u64 = config.validate()?;
        let permits = usize::try_from(permits_u64).map_err(|_| RescueError::InvalidBounds {
            reason: "max_concurrent_streams exceeds platform usize".to_owned(),
        })?;
        Ok(Self {
            allowed_peers: Arc::new(allowed_peers),
            service,
            config,
            concurrency: Arc::new(Semaphore::new(permits)),
        })
    }

    async fn handle_bi_stream(
        &self,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<(), RescueError> {
        let read_outcome = timeout(
            self.config.request_read_timeout,
            read_bounded_json_frame::<RescueRequest>(&mut recv, self.config.max_frame_bytes),
        )
        .await;

        let response = match read_outcome {
            Err(_) => RescueResponse::Error {
                code: RescueError::Deadline.code().to_owned(),
                message: RescueError::Deadline.to_string(),
            },
            Ok(Err(err)) => RescueResponse::Error {
                code: err.code().to_owned(),
                message: err.to_string(),
            },
            Ok(Ok(request)) => {
                let service = Arc::clone(&self.service);
                match tokio::task::spawn_blocking(move || service.handle_request(&request)).await {
                    Ok(Ok(resp)) => resp,
                    Ok(Err(err)) => RescueResponse::Error {
                        code: err.code().to_owned(),
                        message: err.to_string(),
                    },
                    Err(join_err) => RescueResponse::Error {
                        code: "internal_join_error".to_owned(),
                        message: format!("rescue worker task failed: {join_err}"),
                    },
                }
            }
        };

        write_framed_json(&mut send, &response, self.config.max_frame_bytes).await?;
        send.finish().map_err(|err| RescueError::Transport {
            detail: format!("failed to finish rescue response stream: {err}"),
        })?;
        Ok(())
    }
}

impl ProtocolHandler for RescueServer {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if !self.allowed_peers.contains(&connection.remote_id()) {
            connection.close(PEER_DENIED_CLOSE_CODE.into(), b"peer not allowlisted");
            return Ok(());
        }

        let mut tasks = JoinSet::new();
        let closed = connection.closed();
        tokio::pin!(closed);

        loop {
            let idle_sleep = tokio::time::sleep(self.config.idle_connection_timeout);
            tokio::pin!(idle_sleep);
            tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                _ = &mut idle_sleep, if tasks.is_empty() => {
                    connection.close(0u32.into(), b"idle timeout");
                    break;
                }
                accepted = connection.accept_bi() => {
                    let Ok((send, recv)) = accepted else {
                        break;
                    };
                    let Ok(permit) = self.concurrency.clone().try_acquire_owned() else {
                        let mut send = send;
                        let mut recv = recv;
                        reset_bidi_stream(&mut send, &mut recv);
                        continue;
                    };
                    let server = self.clone();
                    let _handle = tasks.spawn(async move {
                        let outcome = timeout(
                            server.config.rpc_timeout,
                            server.handle_bi_stream(send, recv),
                        )
                        .await;
                        drop(permit);
                        if let Err(_elapsed) = outcome {}
                    });
                }
            }
        }

        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}

/// Spawn an Iroh [`Router`] serving [`RESCUE_ALPN`] on `endpoint`.
#[must_use]
pub fn spawn_rescue_router(endpoint: Endpoint, server: RescueServer) -> Router {
    Router::builder(endpoint)
        .accept(RESCUE_ALPN, server)
        .spawn()
}

/// Authenticated Iroh QUIC client for `/onix/rescue/1`.
#[derive(Clone)]
pub struct RescueClient {
    endpoint: Endpoint,
    max_frame_bytes: u64,
    rpc_timeout: Duration,
}

impl fmt::Debug for RescueClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RescueClient")
            .field("endpoint_id", &self.endpoint.id().to_string())
            .field("max_frame_bytes", &self.max_frame_bytes)
            .field("rpc_timeout", &self.rpc_timeout)
            .finish()
    }
}

impl RescueClient {
    /// Construct a [`RescueClient`] with default 64 KiB frame cap and RPC timeout.
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            max_frame_bytes: MAX_RESCUE_FRAME_BYTES,
            rpc_timeout: Duration::from_secs(DEFAULT_RPC_TIMEOUT_SECS),
        }
    }

    /// Override frame and timeout bounds fail-closed.
    ///
    /// # Errors
    /// Returns [`RescueError::InvalidBounds`] if zero or above [`MAX_RESCUE_FRAME_BYTES`].
    pub fn with_bounds(
        mut self,
        max_frame_bytes: u64,
        rpc_timeout: Duration,
    ) -> Result<Self, RescueError> {
        if max_frame_bytes == 0 || max_frame_bytes > MAX_RESCUE_FRAME_BYTES || rpc_timeout.is_zero()
        {
            return Err(RescueError::InvalidBounds {
                reason: "invalid client frame cap or timeout".to_owned(),
            });
        }
        self.max_frame_bytes = max_frame_bytes;
        self.rpc_timeout = rpc_timeout;
        Ok(self)
    }

    /// Send one [`RescueRequest`] to `peer_addr` over `/onix/rescue/1` and return the decoded
    /// [`RescueResponse`], always closing the QUIC connection before returning.
    ///
    /// # Errors
    /// Returns [`RescueError`] on local validation failure, peer rejection, framing error,
    /// or timeout.
    pub async fn send_request(
        &self,
        peer_addr: EndpointAddr,
        request: &RescueRequest,
    ) -> Result<RescueResponse, RescueError> {
        request.validate()?;
        self.send_raw_request(peer_addr, request).await
    }

    /// Send a request without client-side pre-validation (useful for testing server-side
    /// fail-closed validation against spoofed wire inputs).
    #[cfg(test)]
    async fn send_raw_request_for_test(
        &self,
        peer_addr: EndpointAddr,
        request: &RescueRequest,
    ) -> Result<RescueResponse, RescueError> {
        self.send_raw_request(peer_addr, request).await
    }

    async fn send_raw_request(
        &self,
        peer_addr: EndpointAddr,
        request: &RescueRequest,
    ) -> Result<RescueResponse, RescueError> {
        timeout(self.rpc_timeout, async {
            let expected_peer_id = peer_addr.id;
            let connection = self
                .endpoint
                .connect(peer_addr, RESCUE_ALPN)
                .await
                .map_err(|err| RescueError::Transport {
                    detail: format!("connect failed: {err}"),
                })?;

            if connection.remote_id() != expected_peer_id {
                connection.close(PEER_DENIED_CLOSE_CODE.into(), b"peer endpoint_id mismatch");
                return Err(RescueError::Transport {
                    detail: format!(
                        "remote endpoint_id mismatch: expected {expected_peer_id}, got {}",
                        connection.remote_id()
                    ),
                });
            }

            let rpc_res = async {
                let (mut send, mut recv) =
                    connection
                        .open_bi()
                        .await
                        .map_err(|err| RescueError::Transport {
                            detail: format!("open_bi failed: {err}"),
                        })?;
                write_framed_json(&mut send, request, self.max_frame_bytes).await?;
                send.finish().map_err(|err| RescueError::Transport {
                    detail: format!("finish request stream failed: {err}"),
                })?;
                read_bounded_json_frame::<RescueResponse>(&mut recv, self.max_frame_bytes).await
            }
            .await;

            let enriched_res = match rpc_res {
                Ok(resp) => Ok(resp),
                Err(RescueError::Transport { detail }) => {
                    let close_suffix = connection
                        .close_reason()
                        .map(|reason| format!(" (close_reason: {reason})"))
                        .unwrap_or_default();
                    Err(RescueError::Transport {
                        detail: format!("{detail}{close_suffix}"),
                    })
                }
                Err(other) => Err(other),
            };

            connection.close(0u32.into(), b"done");
            enriched_res
        })
        .await
        .map_err(|_| RescueError::Deadline)?
    }
}

async fn read_exact_incremental(
    recv: &mut RecvStream,
    expected_len: u64,
    max_frame_bytes: u64,
) -> Result<Vec<u8>, RescueError> {
    let expected = usize::try_from(expected_len).map_err(|_| RescueError::FrameTooLarge {
        len: expected_len,
        max: max_frame_bytes,
    })?;
    let mut out = Vec::with_capacity(expected.min(INITIAL_FRAME_ALLOC_CAP_BYTES));
    let mut chunk = [0u8; FRAME_READ_CHUNK_BYTES];
    while out.len() < expected {
        let remaining = expected.saturating_sub(out.len());
        let to_read = remaining.min(chunk.len());
        let Some(slice) = chunk.get_mut(..to_read) else {
            return Err(RescueError::Transport {
                detail: "internal chunk slice error".to_owned(),
            });
        };
        let Some(n) = recv
            .read(slice)
            .await
            .map_err(|err| RescueError::Transport {
                detail: format!("stream read failed: {err}"),
            })?
        else {
            return Err(RescueError::Transport {
                detail: format!(
                    "unexpected EOF after {} of {expected} frame bytes",
                    out.len()
                ),
            });
        };
        if n == 0 {
            return Err(RescueError::Transport {
                detail: "zero-byte read before frame completion".to_owned(),
            });
        }
        let Some(filled) = slice.get(..n) else {
            return Err(RescueError::Transport {
                detail: "read length exceeded chunk buffer".to_owned(),
            });
        };
        out.extend_from_slice(filled);
    }
    Ok(out)
}

async fn read_bounded_json_frame<T: DeserializeOwned>(
    recv: &mut RecvStream,
    max_frame_bytes: u64,
) -> Result<T, RescueError> {
    let mut header = [0u8; FRAME_LEN_HEADER_BYTES];
    let mut filled = 0usize;
    while filled < FRAME_LEN_HEADER_BYTES {
        let Some(slice) = header.get_mut(filled..) else {
            return Err(RescueError::Transport {
                detail: "internal header slice error".to_owned(),
            });
        };
        match recv.read(slice).await {
            Ok(Some(0)) => {
                return Err(RescueError::Transport {
                    detail: "unexpected zero-byte read in frame header".to_owned(),
                });
            }
            Ok(Some(n)) => {
                filled = filled.saturating_add(n);
            }
            Ok(None) => {
                return Err(RescueError::Transport {
                    detail: "unexpected EOF while reading frame header".to_owned(),
                });
            }
            Err(err) => {
                return Err(RescueError::Transport {
                    detail: format!("frame header read failed: {err}"),
                });
            }
        }
    }

    let payload_len = u64::from(u32::from_be_bytes(header));
    if payload_len == 0 || payload_len > max_frame_bytes {
        return Err(RescueError::FrameTooLarge {
            len: payload_len,
            max: max_frame_bytes,
        });
    }
    let body = read_exact_incremental(recv, payload_len, max_frame_bytes).await?;
    serde_json::from_slice(&body).map_err(|err| RescueError::InvalidRequest {
        reason: format!("invalid JSON frame: {err}"),
    })
}

async fn write_framed_json<T: Serialize>(
    send: &mut SendStream,
    message: &T,
    max_frame_bytes: u64,
) -> Result<(), RescueError> {
    let payload = serde_json::to_vec(message).map_err(|err| RescueError::Transport {
        detail: format!("failed to serialize JSON frame: {err}"),
    })?;
    let payload_len = u64::try_from(payload.len()).map_err(|_| RescueError::FrameTooLarge {
        len: u64::MAX,
        max: max_frame_bytes,
    })?;
    if payload_len == 0 || payload_len > max_frame_bytes {
        return Err(RescueError::FrameTooLarge {
            len: payload_len,
            max: max_frame_bytes,
        });
    }
    let len_u32 = u32::try_from(payload_len).map_err(|_| RescueError::FrameTooLarge {
        len: payload_len,
        max: max_frame_bytes,
    })?;
    send.write_all(&len_u32.to_be_bytes())
        .await
        .map_err(|err| RescueError::Transport {
            detail: format!("write frame header failed: {err}"),
        })?;
    send.write_all(&payload)
        .await
        .map_err(|err| RescueError::Transport {
            detail: format!("write frame body failed: {err}"),
        })?;
    Ok(())
}

fn reset_bidi_stream(send: &mut SendStream, recv: &mut RecvStream) {
    if let Err(_already_closed) = send.reset(0u32.into()) {}
    if let Err(_already_closed) = recv.stop(0u32.into()) {}
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::sync::Mutex;

    use iroh::endpoint::presets;
    use iroh::{RelayMode, SecretKey, Watcher};
    use onix_fleet_wire_core::{DEFAULT_MIN_FREE_BYTES, DiskHealthStatus};

    use crate::host::{
        BootEntryMatch, ExecutionMode, GcExecOutcome, HostStatusSnapshot, RescueHostPort,
    };
    use crate::protocol::{
        BlessedGenerationState, RescueGcPayload, RescueRollbackPayload, RescueStatusPayload,
        RollbackAttemptsState,
    };

    use super::*;

    const CURRENT_GEN: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const BLESSED_GEN: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";
    const UNBLESSED_GEN: &str =
        "/nix/store/11111111111111111111111111111111-nixos-system-aspen1-25.05";

    #[derive(Debug)]
    struct MockRescueHost {
        attempts: Mutex<u32>,
        staged_targets: Mutex<Vec<String>>,
        gc_calls: Mutex<Vec<(ExecutionMode, Option<u64>)>>,
        reboot_count: Mutex<u32>,
        symlink_guard_fault: bool,
    }

    impl MockRescueHost {
        fn new() -> Self {
            Self {
                attempts: Mutex::new(0),
                staged_targets: Mutex::new(Vec::new()),
                gc_calls: Mutex::new(Vec::new()),
                reboot_count: Mutex::new(0),
                symlink_guard_fault: false,
            }
        }
    }

    impl RescueHostPort for MockRescueHost {
        fn inspect_status_state(&self) -> Result<HostStatusSnapshot, RescueError> {
            if self.symlink_guard_fault {
                return Err(RescueError::SymlinkRejected {
                    path: "/var/lib/onixos-boot/rollback-attempts".to_owned(),
                });
            }
            let gib = DEFAULT_MIN_FREE_BYTES;
            let used = self
                .attempts
                .lock()
                .map(|g| *g)
                .map_err(|_| RescueError::StateCorrupt {
                    path: "mock".to_owned(),
                    detail: "poisoned lock".to_owned(),
                })?;
            Ok(HostStatusSnapshot {
                disk_free_bytes: 40 * gib,
                disk_total_bytes: 100 * gib,
                current_system: CURRENT_GEN.to_owned(),
                blessed_generation: Some(BlessedGenerationState {
                    generation: BLESSED_GEN.to_owned(),
                    generation_blake3: None,
                    blessed_at: Some("2026-12-18T00:00:00Z".to_owned()),
                    host: Some("aspen1".to_owned()),
                }),
                rollback_attempts: RollbackAttemptsState {
                    attempts: used,
                    max_attempts: 1,
                    last_target_generation: None,
                    exhausted: used >= 1,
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
            if target_generation == BLESSED_GEN {
                Ok(BootEntryMatch::BootctlEntry {
                    path: "/boot/loader/entries/nixos-generation-42.conf".to_owned(),
                    entry_id: "nixos-generation-42.conf".to_owned(),
                })
            } else {
                Err(RescueError::BootEntryNotFound {
                    target: target_generation.to_owned(),
                })
            }
        }

        fn commit_one_shot_rollback(
            &self,
            target_generation: &str,
            next_attempts: u32,
            _boot_match: &BootEntryMatch,
        ) -> Result<(), RescueError> {
            let mut attempts_guard =
                self.attempts
                    .lock()
                    .map_err(|_| RescueError::StateCorrupt {
                        path: "mock".to_owned(),
                        detail: "poisoned lock".to_owned(),
                    })?;
            *attempts_guard = next_attempts;
            drop(attempts_guard);
            let mut staged_guard =
                self.staged_targets
                    .lock()
                    .map_err(|_| RescueError::StateCorrupt {
                        path: "mock".to_owned(),
                        detail: "poisoned lock".to_owned(),
                    })?;
            staged_guard.push(target_generation.to_owned());
            Ok(())
        }

        fn run_gc(
            &self,
            mode: ExecutionMode,
            min_free_mb: Option<u64>,
        ) -> Result<GcExecOutcome, RescueError> {
            let mut guard = self
                .gc_calls
                .lock()
                .map_err(|_| RescueError::StateCorrupt {
                    path: "mock".to_owned(),
                    detail: "poisoned lock".to_owned(),
                })?;
            guard.push((mode, min_free_mb));
            let gib = DEFAULT_MIN_FREE_BYTES;
            Ok(GcExecOutcome {
                lock_acquired: true,
                exit_code: 0,
                summary: format!("mock gc mode={mode:?}"),
                disk_free_bytes_after: 40 * gib,
                disk_total_bytes_after: 100 * gib,
            })
        }

        fn trigger_reboot(&self) -> Result<(), RescueError> {
            let mut guard = self
                .reboot_count
                .lock()
                .map_err(|_| RescueError::StateCorrupt {
                    path: "mock".to_owned(),
                    detail: "poisoned lock".to_owned(),
                })?;
            *guard = guard.saturating_add(1);
            Ok(())
        }
    }

    async fn bind_loopback_endpoint() -> Result<Endpoint, RescueError> {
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
        timeout(Duration::from_secs(5), async {
            loop {
                if !watcher.get().addrs.is_empty() {
                    return Ok::<(), RescueError>(());
                }
                if watcher.updated().await.is_err() {
                    return Err(RescueError::Transport {
                        detail: "addr watcher closed".to_owned(),
                    });
                }
            }
        })
        .await
        .map_err(|_| RescueError::Deadline)??;
        Ok(endpoint)
    }

    #[test]
    fn server_constructor_rejects_empty_allowlist_fail_closed() {
        let host = Arc::new(MockRescueHost::new());
        let service = Arc::new(RescueService::new(host));
        assert_eq!(
            RescueServer::new(BTreeSet::new(), service, RescueServerConfig::standard()).err(),
            Some(RescueError::EmptyAllowlist)
        );
    }

    #[tokio::test]
    async fn live_two_node_loopback_quic_enforces_allowlist_and_fail_closed_operations()
    -> Result<(), RescueError> {
        let server_ep = bind_loopback_endpoint().await?;
        let allowed_ep = bind_loopback_endpoint().await?;
        let denied_ep = bind_loopback_endpoint().await?;

        let mock_host = Arc::new(MockRescueHost::new());
        let service = Arc::new(RescueService::new(
            Arc::clone(&mock_host) as Arc<dyn RescueHostPort>
        ));

        let mut allowlist = BTreeSet::new();
        let _inserted = allowlist.insert(allowed_ep.id());
        let server = RescueServer::new(allowlist, service, RescueServerConfig::standard())?;
        let router = spawn_rescue_router(server_ep.clone(), server);
        let server_addr = server_ep.addr();

        let allowed_client = RescueClient::new(allowed_ep.clone())
            .with_bounds(MAX_RESCUE_FRAME_BYTES, Duration::from_secs(10))?;
        let denied_client = RescueClient::new(denied_ep.clone())
            .with_bounds(MAX_RESCUE_FRAME_BYTES, Duration::from_secs(10))?;

        // 1. Allowlisted peer succeeds on Status.
        let status_resp = allowed_client
            .send_request(server_addr.clone(), &RescueRequest::Status)
            .await?;
        assert!(matches!(
            status_resp,
            RescueResponse::Status(RescueStatusPayload {
                disk_health: onix_fleet_wire_core::DiskHealthReport {
                    status: DiskHealthStatus::Healthy,
                    ..
                },
                ..
            })
        ));

        // 2. Allowlisted peer succeeds on Gc dry-run.
        let gc_resp = allowed_client
            .send_request(
                server_addr.clone(),
                &RescueRequest::Gc {
                    dry_run: true,
                    min_free_mb: Some(2048),
                },
            )
            .await?;
        assert!(matches!(
            gc_resp,
            RescueResponse::Gc(RescueGcPayload {
                dry_run: true,
                min_free_mb: Some(2048),
                lock_acquired: true,
                exit_code: 0,
                ..
            })
        ));

        // 3. Allowlisted peer succeeds on Rollback dry-run (never mutates attempts or stages).
        let rb_dry = allowed_client
            .send_request(
                server_addr.clone(),
                &RescueRequest::Rollback {
                    target_generation: BLESSED_GEN.to_owned(),
                    dry_run: true,
                },
            )
            .await?;
        assert!(matches!(
            rb_dry,
            RescueResponse::Rollback(RescueRollbackPayload {
                dry_run: true,
                boot_entry_verified: true,
                attempts_used: 0,
                staged: false,
                ..
            })
        ));

        // 4. Spoofed store path sent directly over wire is rejected fail-closed by server.
        let spoofed_resp = allowed_client
            .send_raw_request_for_test(
                server_addr.clone(),
                &RescueRequest::Rollback {
                    target_generation: "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-../evil"
                        .to_owned(),
                    dry_run: true,
                },
            )
            .await?;
        assert!(matches!(
            spoofed_resp,
            RescueResponse::Error { ref code, .. } if code == "invalid_request"
        ));

        // 5. Non-blessed rollback target fails closed.
        let unblessed_resp = allowed_client
            .send_request(
                server_addr.clone(),
                &RescueRequest::Rollback {
                    target_generation: UNBLESSED_GEN.to_owned(),
                    dry_run: true,
                },
            )
            .await?;
        assert!(matches!(
            unblessed_resp,
            RescueResponse::Error { ref code, .. } if code == "rollback_target_not_authorized"
        ));

        // 6. Live rollback consumes the 1-attempt cap; second rollback fails closed.
        let rb_live = allowed_client
            .send_request(
                server_addr.clone(),
                &RescueRequest::Rollback {
                    target_generation: BLESSED_GEN.to_owned(),
                    dry_run: false,
                },
            )
            .await?;
        assert!(matches!(
            rb_live,
            RescueResponse::Rollback(RescueRollbackPayload {
                dry_run: false,
                attempts_used: 1,
                staged: true,
                ..
            })
        ));
        let rb_exceeded = allowed_client
            .send_request(
                server_addr.clone(),
                &RescueRequest::Rollback {
                    target_generation: BLESSED_GEN.to_owned(),
                    dry_run: false,
                },
            )
            .await?;
        assert!(matches!(
            rb_exceeded,
            RescueResponse::Error { ref code, .. } if code == "rollback_attempts_exceeded"
        ));

        // 7. Unallowlisted peer is rejected fail-closed on connect (close code 403).
        let denied_res = denied_client
            .send_request(server_addr.clone(), &RescueRequest::Status)
            .await;
        assert!(matches!(denied_res, Err(RescueError::Transport { .. })));

        // Clean shutdown.
        let _shutdown = timeout(Duration::from_secs(5), router.shutdown()).await;
        allowed_ep.close().await;
        denied_ep.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn live_quic_symlink_guard_fault_fails_closed() -> Result<(), RescueError> {
        let server_ep = bind_loopback_endpoint().await?;
        let allowed_ep = bind_loopback_endpoint().await?;

        let mut fault_host = MockRescueHost::new();
        fault_host.symlink_guard_fault = true;
        let service = Arc::new(RescueService::new(
            Arc::new(fault_host) as Arc<dyn RescueHostPort>
        ));

        let mut allowlist = BTreeSet::new();
        let _inserted = allowlist.insert(allowed_ep.id());
        let server = RescueServer::new(allowlist, service, RescueServerConfig::standard())?;
        let router = spawn_rescue_router(server_ep.clone(), server);
        let server_addr = server_ep.addr();

        let client = RescueClient::new(allowed_ep.clone())
            .with_bounds(MAX_RESCUE_FRAME_BYTES, Duration::from_secs(10))?;
        let resp = client
            .send_request(
                server_addr,
                &RescueRequest::Rollback {
                    target_generation: BLESSED_GEN.to_owned(),
                    dry_run: true,
                },
            )
            .await?;
        assert!(matches!(
            resp,
            RescueResponse::Error { ref code, .. } if code == "symlink_rejected"
        ));

        let _shutdown = timeout(Duration::from_secs(5), router.shutdown()).await;
        allowed_ep.close().await;
        Ok(())
    }
}
