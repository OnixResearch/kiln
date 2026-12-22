//! Real Iroh QUIC + `bao-tree` Merkle-chunk verified memory/disk checkpoint transfer.
//!
//! Streams a [`BaoCheckpointManifest`](super::BaoCheckpointManifest) and per-range
//! `bao-tree` verified chunk frames over an authenticated direct `iroh::Endpoint`
//! QUIC stream (`ALPN = b"kiln/guest-move-bao/1"`), enforcing peer `EndpointId`
//! allowlisting, bounded concurrency, strict I/O timeouts, pre-receive manifest
//! verification, cumulative byte ceilings, and final BLAKE3 root verification
//! before atomic staging publication.

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

pub const IROH_BAO_CHECKPOINT_ALPN: &[u8] = b"kiln/guest-move-bao/1";
pub const MAX_IROH_BAO_REQUEST_BYTES: usize = 4 * 1_024;
pub const MAX_IROH_BAO_MANIFEST_BYTES: usize = 16 * 1_024 * 1_024;
pub const MAX_IROH_BAO_FRAME_BYTES: usize = 8 * 1_024 * 1_024;
pub const MAX_CONCURRENT_IROH_BAO_CONNS: usize = 16;
pub const DEFAULT_IROH_BAO_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

const WIRE_STATUS_OK: u8 = 0x00;
const WIRE_STATUS_ERR: u8 = 0x01;
const UNAUTHORIZED_PEER_CLOSE_CODE: u32 = 1;
const CAPACITY_EXCEEDED_CLOSE_CODE: u32 = 2;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct IrohBaoPullRequest {
    move_id: String,
    chunk_window_bytes: u64,
}

/// Select a client UDP bind address compatible with `remote`:
/// loopback targets bind loopback (`127.0.0.1:0` / `[::1]:0`), whereas
/// non-loopback cross-host targets bind wildcard (`0.0.0.0:0` / `[::]:0`).
#[must_use]
pub fn select_client_bind_addr(remote: &iroh::EndpointAddr) -> SocketAddr {
    let addrs: Vec<SocketAddr> = remote.ip_addrs().copied().collect();
    if !addrs.is_empty() && addrs.iter().all(|a| a.ip().is_loopback()) {
        if addrs.iter().all(|a| a.is_ipv6()) {
            return SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0));
        }
        return SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    }
    if !addrs.is_empty() && addrs.iter().all(|a| a.is_ipv6()) {
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
    } else {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
    }
}

async fn write_frame_bounded<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    max_bytes: usize,
    timeout: std::time::Duration,
) -> Result<(), String> {
    if bytes.len() > max_bytes {
        return Err(format!(
            "guest_move_iroh_bao: outbound frame length {} exceeds cap {max_bytes}",
            bytes.len()
        ));
    }
    let len = u32::try_from(bytes.len())
        .map_err(|_| "guest_move_iroh_bao: frame exceeds u32 length".to_owned())?;
    tokio::time::timeout(timeout, async {
        writer
            .write_all(&len.to_be_bytes())
            .await
            .map_err(|e| format!("guest_move_iroh_bao: frame len write failed: {e}"))?;
        writer
            .write_all(bytes)
            .await
            .map_err(|e| format!("guest_move_iroh_bao: frame body write failed: {e}"))?;
        Ok(())
    })
    .await
    .map_err(|_| "guest_move_iroh_bao: frame write timed out".to_owned())?
}

async fn read_frame_bounded<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
    timeout: std::time::Duration,
) -> Result<Vec<u8>, String> {
    tokio::time::timeout(timeout, async {
        let mut len_buf = [0u8; 4];
        reader
            .read_exact(&mut len_buf)
            .await
            .map_err(|e| format!("guest_move_iroh_bao: frame len read failed: {e}"))?;
        let len = usize::try_from(u32::from_be_bytes(len_buf))
            .map_err(|_| "guest_move_iroh_bao: frame len overflows usize".to_owned())?;
        if len > max_bytes {
            return Err(format!(
                "guest_move_iroh_bao: frame length {len} exceeds bound {max_bytes}"
            ));
        }
        let mut buf = vec![0u8; len];
        if len > 0 {
            reader
                .read_exact(&mut buf)
                .await
                .map_err(|e| format!("guest_move_iroh_bao: frame body read failed: {e}"))?;
        }
        Ok(buf)
    })
    .await
    .map_err(|_| "guest_move_iroh_bao: frame read timed out".to_owned())?
}

async fn write_error_reply<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    message: &str,
    timeout: std::time::Duration,
) -> Result<(), String> {
    tokio::time::timeout(timeout, writer.write_all(&[WIRE_STATUS_ERR]))
        .await
        .map_err(|_| "guest_move_iroh_bao: error status write timed out".to_owned())?
        .map_err(|e| format!("guest_move_iroh_bao: error status write failed: {e}"))?;
    let bounded_msg: String = message.chars().take(1_024).collect();
    write_frame_bounded(
        writer,
        bounded_msg.as_bytes(),
        MAX_IROH_BAO_REQUEST_BYTES,
        timeout,
    )
    .await
}

async fn serve_one_stream(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    snapshot_root: std::path::PathBuf,
    max_files: u64,
    max_bytes: u64,
    io_timeout: std::time::Duration,
) -> Result<(), String> {
    let req_bytes = read_frame_bounded(&mut recv, MAX_IROH_BAO_REQUEST_BYTES, io_timeout).await?;
    let req: IrohBaoPullRequest = match serde_json::from_slice(&req_bytes) {
        Ok(req) => req,
        Err(err) => {
            let _ = write_error_reply(&mut send, &format!("malformed request: {err}"), io_timeout)
                .await;
            let _ = send.finish();
            return Ok(());
        }
    };
    let max_window = u64::try_from(MAX_IROH_BAO_FRAME_BYTES)
        .map_err(|_| "guest_move_iroh_bao: frame bound overflow".to_owned())?;
    if req.chunk_window_bytes == 0 || req.chunk_window_bytes > max_window {
        let _ = write_error_reply(
            &mut send,
            &format!("chunk_window_bytes must lie in 1..={max_window}"),
            io_timeout,
        )
        .await;
        let _ = send.finish();
        return Ok(());
    }
    let src_dir = match super::guard::safe_move_subdir(&snapshot_root, &req.move_id) {
        Ok(dir) => dir,
        Err(err) => {
            let _ = write_error_reply(&mut send, &err, io_timeout).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    let move_id = match kiln_types::ContentId::from_blake3_hex(req.move_id.clone()) {
        Ok(id) => id,
        Err(diag) => {
            let _ = write_error_reply(&mut send, &diag.message, io_timeout).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    let manifest = match super::merkle::build_bao_checkpoint_manifest(
        &src_dir, &move_id, max_files, max_bytes,
    ) {
        Ok(manifest) => manifest,
        Err(err) => {
            let _ = write_error_reply(&mut send, &err, io_timeout).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    if manifest_bytes.len() > MAX_IROH_BAO_MANIFEST_BYTES {
        let _ = write_error_reply(
            &mut send,
            "manifest exceeds MAX_IROH_BAO_MANIFEST_BYTES",
            io_timeout,
        )
        .await;
        let _ = send.finish();
        return Ok(());
    }
    tokio::time::timeout(io_timeout, send.write_all(&[WIRE_STATUS_OK]))
        .await
        .map_err(|_| "guest_move_iroh_bao: ok status write timed out".to_owned())?
        .map_err(|e| format!("guest_move_iroh_bao: ok status write failed: {e}"))?;
    write_frame_bounded(
        &mut send,
        &manifest_bytes,
        MAX_IROH_BAO_MANIFEST_BYTES,
        io_timeout,
    )
    .await?;

    for entry in &manifest.files {
        if entry.byte_len == 0 {
            continue;
        }
        let mut offset: u64 = 0;
        while offset < entry.byte_len {
            let end = offset
                .saturating_add(req.chunk_window_bytes)
                .min(entry.byte_len);
            let encoded =
                super::chunks::encode_checkpoint_file_range(&src_dir, entry, offset, end)?;
            write_frame_bounded(&mut send, &encoded, MAX_IROH_BAO_FRAME_BYTES, io_timeout).await?;
            offset = end;
        }
    }
    send.finish()
        .map_err(|e| format!("guest_move_iroh_bao: stream finish failed: {e}"))?;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send.stopped()).await;
    Ok(())
}

/// Live direct `iroh::Endpoint` server serving `bao-tree` verified checkpoint
/// snapshots over QUIC to an explicit `EndpointId` allowlist with bounded concurrency.
pub struct IrohBaoCheckpointServer {
    endpoint_addr: iroh::EndpointAddr,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for IrohBaoCheckpointServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IrohBaoCheckpointServer")
            .field("endpoint_id", &self.endpoint_addr.id)
            .finish()
    }
}

impl IrohBaoCheckpointServer {
    /// Start a direct `iroh::Endpoint` server bound to `bind_addr` serving verified
    /// `bao-tree` snapshots rooted under `snapshot_root` exclusively to `allowed_peers`.
    pub fn start(
        bind_addr: SocketAddr,
        snapshot_root: std::path::PathBuf,
        max_files: u64,
        max_bytes: u64,
        allowed_peers: BTreeSet<iroh::EndpointId>,
    ) -> Result<Self, String> {
        super::guard::validate_clean_root_path(&snapshot_root, "snapshot_root")?;
        if allowed_peers.is_empty() {
            return Err(
                "guest_move_iroh_bao: allowed_peers allowlist must be non-empty (fail-closed peer auth)"
                    .to_owned(),
            );
        }
        let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shutdown_bg = Arc::clone(&shutdown);
        let allowed_peers = Arc::new(allowed_peers);
        let io_timeout = DEFAULT_IROH_BAO_IO_TIMEOUT;
        let (addr_tx, addr_rx) = std::sync::mpsc::channel::<Result<iroh::EndpointAddr, String>>();

        let handle = std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = addr_tx.send(Err(format!(
                        "guest_move_iroh_bao: cannot build server runtime: {err}"
                    )));
                    return;
                }
            };
            runtime.block_on(async move {
                let endpoint = match iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                    .alpns(vec![IROH_BAO_CHECKPOINT_ALPN.to_vec()])
                    .relay_mode(iroh::RelayMode::Disabled)
                    .clear_ip_transports()
                    .bind_addr(bind_addr)
                    .map_err(|e| format!("guest_move_iroh_bao: bind_addr failed: {e}"))
                {
                    Ok(builder) => match builder.bind().await {
                        Ok(ep) => ep,
                        Err(err) => {
                            let _ = addr_tx.send(Err(format!(
                                "guest_move_iroh_bao: endpoint bind failed: {err}"
                            )));
                            return;
                        }
                    },
                    Err(err) => {
                        let _ = addr_tx.send(Err(err));
                        return;
                    }
                };
                let mut bound_addr = endpoint.addr();
                if bound_addr.ip_addrs().next().is_none() {
                    for sock in endpoint.bound_sockets() {
                        bound_addr = bound_addr.with_ip_addr(sock);
                    }
                }
                if addr_tx.send(Ok(bound_addr)).is_err() {
                    endpoint.close().await;
                    return;
                }

                let conn_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_IROH_BAO_CONNS));
                loop {
                    if shutdown_bg.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let incoming = tokio::select! {
                        inc = endpoint.accept() => inc,
                        () = tokio::time::sleep(std::time::Duration::from_millis(25)) => continue,
                    };
                    let Some(incoming) = incoming else {
                        break;
                    };
                    let Ok(permit) = Arc::clone(&conn_slots).try_acquire_owned() else {
                        if let Ok(connecting) = incoming.accept()
                            && let Ok(conn) = connecting.await
                        {
                            conn.close(CAPACITY_EXCEEDED_CLOSE_CODE.into(), b"concurrency_limit");
                        }
                        continue;
                    };
                    let Ok(connecting) = incoming.accept() else {
                        drop(permit);
                        continue;
                    };
                    let Ok(Ok(conn)) = tokio::time::timeout(io_timeout, connecting).await else {
                        drop(permit);
                        continue;
                    };
                    let remote_id = conn.remote_id();
                    if !allowed_peers.contains(&remote_id) {
                        conn.close(UNAUTHORIZED_PEER_CLOSE_CODE.into(), b"unauthorized_peer");
                        drop(permit);
                        continue;
                    }
                    let root = snapshot_root.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Ok(Ok((send, recv))) =
                            tokio::time::timeout(io_timeout, conn.accept_bi()).await
                        {
                            let _ = serve_one_stream(
                                send, recv, root, max_files, max_bytes, io_timeout,
                            )
                            .await;
                        }
                    });
                }
                endpoint.close().await;
            });
        });

        let endpoint_addr = addr_rx
            .recv_timeout(DEFAULT_IROH_BAO_IO_TIMEOUT)
            .map_err(|e| format!("guest_move_iroh_bao: server startup channel failed: {e}"))??;
        Ok(Self {
            endpoint_addr,
            shutdown,
            handle: Some(handle),
        })
    }

    /// Start a loopback-only direct Iroh Bao checkpoint server on `127.0.0.1:0`.
    pub fn start_loopback(
        snapshot_root: std::path::PathBuf,
        max_files: u64,
        max_bytes: u64,
        allowed_peers: BTreeSet<iroh::EndpointId>,
    ) -> Result<Self, String> {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        Self::start(addr, snapshot_root, max_files, max_bytes, allowed_peers)
    }

    #[must_use]
    pub fn endpoint_addr(&self) -> &iroh::EndpointAddr {
        &self.endpoint_addr
    }
}

impl Drop for IrohBaoCheckpointServer {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn prevalidate_remote_manifest(
    manifest: &super::BaoCheckpointManifest,
    move_id: &kiln_types::ContentId,
    expected_digest: &kiln_types::ContentId,
    bounds: super::BaoTransferBounds,
    effective_max_bytes: u64,
) -> Result<(), String> {
    if manifest.schema != super::BAO_CHECKPOINT_MANIFEST_SCHEMA {
        return Err(format!(
            "guest_move_checkpoint: invalid remote manifest schema '{}'",
            manifest.schema
        ));
    }
    if &manifest.move_id != move_id {
        return Err("guest_move_checkpoint_tampered: manifest move_id mismatch".into());
    }
    if &manifest.checkpoint_digest != expected_digest {
        return Err(format!(
            "guest_move_checkpoint_tampered: remote manifest digest mismatch (expected {}, observed {})",
            expected_digest.as_str(),
            manifest.checkpoint_digest.as_str()
        ));
    }
    let max_files_usize = super::max_files_to_usize(bounds.max_files)?;
    if manifest.files.is_empty() || manifest.files.len() > max_files_usize {
        return Err(format!(
            "guest_move_transfer: remote manifest file count {} out of bounds (1..={})",
            manifest.files.len(),
            bounds.max_files
        ));
    }
    if manifest.total_bytes > effective_max_bytes {
        return Err(format!(
            "guest_move_transfer: remote manifest total_bytes {} exceeds max {effective_max_bytes}",
            manifest.total_bytes
        ));
    }
    let mut seen_paths = BTreeSet::new();
    let mut declared_sum: u64 = 0;
    for entry in &manifest.files {
        if !seen_paths.insert(entry.rel_path.as_str()) {
            return Err(format!(
                "guest_move_checkpoint_tampered: duplicate file '{}' in remote manifest",
                entry.rel_path
            ));
        }
        let _ = super::merkle::validate_bao_file_entry(entry, effective_max_bytes)?;
        declared_sum = declared_sum
            .checked_add(entry.byte_len)
            .ok_or_else(|| "guest_move_checkpoint: manifest byte sum overflow".to_owned())?;
        if declared_sum > effective_max_bytes {
            return Err(format!(
                "guest_move_transfer: manifest cumulative byte sum {declared_sum} exceeds max {effective_max_bytes}"
            ));
        }
    }
    if declared_sum != manifest.total_bytes {
        return Err(format!(
            "guest_move_checkpoint_tampered: manifest total_bytes ({}) != sum of file lengths ({declared_sum})",
            manifest.total_bytes
        ));
    }
    Ok(())
}

async fn pull_checkpoint_async(
    remote_addr: iroh::EndpointAddr,
    client_secret_key: iroh::SecretKey,
    dest_root: std::path::PathBuf,
    move_id: kiln_types::ContentId,
    expected_digest: kiln_types::ContentId,
    bounds: super::BaoTransferBounds,
    timeout: std::time::Duration,
) -> Result<super::GuestCheckpointReceipt, String> {
    let max_window = u64::try_from(MAX_IROH_BAO_FRAME_BYTES)
        .map_err(|_| "guest_move_iroh_bao: frame bound overflow".to_owned())?;
    if bounds.chunk_window_bytes == 0 || bounds.chunk_window_bytes > max_window {
        return Err(format!(
            "guest_move_transfer: chunk_window_bytes must lie in 1..={max_window}"
        ));
    }
    let effective_max_bytes = bounds.max_bytes.min(super::MAX_CHECKPOINT_BYTES);
    let dst_dir = super::guard::safe_move_subdir(&dest_root, move_id.as_str())?;
    std::fs::create_dir_all(&dest_root).map_err(|e| {
        format!(
            "guest_move_transfer: cannot create destination snapshot root {}: {e}",
            dest_root.display()
        )
    })?;

    let client_bind = select_client_bind_addr(&remote_addr);
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(client_secret_key)
        .relay_mode(iroh::RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr(client_bind)
        .map_err(|e| format!("guest_move_iroh_bao: client bind_addr failed: {e}"))?
        .bind()
        .await
        .map_err(|e| format!("guest_move_iroh_bao: client endpoint bind failed: {e}"))?;

    let result = tokio::time::timeout(timeout, async {
        let conn = endpoint
            .connect(remote_addr, IROH_BAO_CHECKPOINT_ALPN)
            .await
            .map_err(|e| format!("guest_move_iroh_bao: connect failed: {e}"))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("guest_move_iroh_bao: open_bi failed: {e}"))?;

        let req = IrohBaoPullRequest {
            move_id: move_id.as_str().to_owned(),
            chunk_window_bytes: bounds.chunk_window_bytes,
        };
        let req_bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        write_frame_bounded(&mut send, &req_bytes, MAX_IROH_BAO_REQUEST_BYTES, timeout).await?;
        send.finish()
            .map_err(|e| format!("guest_move_iroh_bao: request finish failed: {e}"))?;

        let mut status = [0u8; 1];
        tokio::time::timeout(timeout, recv.read_exact(&mut status))
            .await
            .map_err(|_| "guest_move_iroh_bao: status read timed out".to_owned())?
            .map_err(|e| format!("guest_move_iroh_bao: status read failed: {e}"))?;
        if status[0] != WIRE_STATUS_OK {
            let err_frame =
                read_frame_bounded(&mut recv, MAX_IROH_BAO_REQUEST_BYTES, timeout).await?;
            let msg = String::from_utf8_lossy(&err_frame);
            return Err(format!("guest_move_iroh_bao: remote refused transfer: {msg}"));
        }

        let manifest_bytes =
            read_frame_bounded(&mut recv, MAX_IROH_BAO_MANIFEST_BYTES, timeout).await?;
        let manifest: super::BaoCheckpointManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("guest_move_iroh_bao: malformed manifest JSON: {e}"))?;
        prevalidate_remote_manifest(
            &manifest,
            &move_id,
            &expected_digest,
            bounds,
            effective_max_bytes,
        )?;

        let seq = super::STAGE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stage_dir = dest_root.join(format!(
            ".{}.iroh-stage.{}.{seq}",
            move_id.as_str(),
            std::process::id()
        ));
        std::fs::create_dir_all(&stage_dir).map_err(|e| {
            format!(
                "guest_move_transfer: cannot create iroh staging dir {}: {e}",
                stage_dir.display()
            )
        })?;

        let mut cumulative_written: u64 = 0;
        let mut stage_result: Result<(), String> = Ok(());
        for entry in &manifest.files {
            if entry.byte_len == 0 {
                if let Err(err) = super::chunks::decode_and_verify_checkpoint_file_range(
                    &stage_dir, entry, 0, 0, &[],
                ) {
                    stage_result = Err(err);
                    break;
                }
                continue;
            }
            let mut offset: u64 = 0;
            while offset < entry.byte_len {
                let end = offset
                    .saturating_add(bounds.chunk_window_bytes)
                    .min(entry.byte_len);
                let chunk_span = end.saturating_sub(offset);
                cumulative_written = cumulative_written.saturating_add(chunk_span);
                if cumulative_written > effective_max_bytes {
                    stage_result = Err(format!(
                        "guest_move_transfer: cumulative written bytes {cumulative_written} exceeds max {effective_max_bytes}"
                    ));
                    break;
                }
                let frame =
                    match read_frame_bounded(&mut recv, MAX_IROH_BAO_FRAME_BYTES, timeout).await {
                        Ok(frame) => frame,
                        Err(err) => {
                            stage_result = Err(err);
                            break;
                        }
                    };
                if let Err(err) = super::chunks::decode_and_verify_checkpoint_file_range(
                    &stage_dir, entry, offset, end, &frame,
                ) {
                    stage_result = Err(err);
                    break;
                }
                offset = end;
            }
            if stage_result.is_err() {
                break;
            }
        }

        let published = stage_result
            .and_then(|()| {
                super::merkle::verify_bao_checkpoint_manifest(
                    &stage_dir,
                    &manifest,
                    bounds.max_files,
                    effective_max_bytes,
                )
            })
            .and_then(|mut receipt| {
                if receipt.digest != expected_digest {
                    return Err(format!(
                        "guest_move_checkpoint_tampered: verified root digest mismatch (expected {}, observed {})",
                        expected_digest.as_str(),
                        receipt.digest.as_str()
                    ));
                }
                if let Ok(meta) = std::fs::symlink_metadata(&dst_dir) {
                    if meta.file_type().is_symlink() {
                        return Err(format!(
                            "guest_move_transfer: refusing symlink destination {}",
                            dst_dir.display()
                        ));
                    }
                    std::fs::remove_dir_all(&dst_dir).map_err(|e| e.to_string())?;
                }
                std::fs::rename(&stage_dir, &dst_dir).map_err(|e| {
                    format!(
                        "guest_move_transfer: atomic rename {} -> {} failed: {e}",
                        stage_dir.display(),
                        dst_dir.display()
                    )
                })?;
                receipt.source_dir = dst_dir;
                Ok(receipt)
            });

        if published.is_err() {
            let _ = std::fs::remove_dir_all(&stage_dir);
        }
        published
    })
    .await
    .map_err(|_| "guest_move_iroh_bao: transfer timed out".to_owned())?;

    endpoint.close().await;
    result
}

/// Synchronously transfer a checkpoint snapshot over direct authenticated Iroh QUIC
/// using `bao-tree` verified Merkle chunk streaming and atomic staging publication.
pub fn transfer_checkpoint_over_iroh_bao(
    remote_addr: iroh::EndpointAddr,
    client_secret_key: iroh::SecretKey,
    dest_root: &std::path::Path,
    move_id: &kiln_types::ContentId,
    expected_digest: &kiln_types::ContentId,
    bounds: super::BaoTransferBounds,
    timeout: std::time::Duration,
) -> Result<super::GuestCheckpointReceipt, String> {
    let dest_root_owned = dest_root.to_path_buf();
    let move_id_owned = move_id.clone();
    let expected_owned = expected_digest.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("guest_move_iroh_bao: cannot build client runtime: {e}"))?;
        rt.block_on(pull_checkpoint_async(
            remote_addr,
            client_secret_key,
            dest_root_owned,
            move_id_owned,
            expected_owned,
            bounds,
            timeout,
        ))
    })
    .join()
    .map_err(|_| "guest_move_iroh_bao: client transfer thread panicked".to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_client_bind_addr_handles_loopback_and_cross_host() {
        let key = iroh::SecretKey::from_bytes(&[7u8; 32]);
        let id = key.public();

        let loopback_v4 = iroh::EndpointAddr::new(id)
            .with_ip_addr(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9421)));
        assert_eq!(
            select_client_bind_addr(&loopback_v4),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        );

        let remote_v4 = iroh::EndpointAddr::new(id).with_ip_addr(SocketAddr::V4(
            SocketAddrV4::new(Ipv4Addr::new(100, 110, 43, 12), 9421),
        ));
        assert_eq!(
            select_client_bind_addr(&remote_v4),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
        );

        let remote_v6 = iroh::EndpointAddr::new(id).with_ip_addr(SocketAddr::V6(
            SocketAddrV6::new(Ipv6Addr::new(0xfd6b, 0x696c, 0, 0, 0, 0, 0, 2), 9421, 0, 0),
        ));
        assert_eq!(
            select_client_bind_addr(&remote_v6),
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
        );
    }

    #[test]
    fn iroh_bao_server_rejects_empty_allowlist_and_unauthorized_peer() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        assert!(
            IrohBaoCheckpointServer::start_loopback(
                dir.path().to_path_buf(),
                16,
                1_024 * 1_024,
                BTreeSet::new(),
            )
            .is_err(),
            "empty allowlist must fail closed"
        );

        let allowed_key = iroh::SecretKey::from_bytes(&[1u8; 32]);
        let unauthorized_key = iroh::SecretKey::from_bytes(&[2u8; 32]);
        let mut allowed = BTreeSet::new();
        allowed.insert(allowed_key.public());
        let server = IrohBaoCheckpointServer::start_loopback(
            dir.path().to_path_buf(),
            16,
            1_024 * 1_024,
            allowed,
        )?;
        let move_id =
            kiln_types::ContentId::from_blake3_hex("a".repeat(64)).map_err(|d| d.message)?;
        let res = transfer_checkpoint_over_iroh_bao(
            server.endpoint_addr().clone(),
            unauthorized_key,
            &dir.path().join("dst"),
            &move_id,
            &move_id,
            super::super::BaoTransferBounds {
                chunk_window_bytes: 64 * 1_024,
                max_files: 16,
                max_bytes: 1_024 * 1_024,
            },
            std::time::Duration::from_secs(2),
        );
        assert!(
            res.is_err(),
            "unauthorized Iroh peer must be rejected fail-closed"
        );
        Ok(())
    }
}
