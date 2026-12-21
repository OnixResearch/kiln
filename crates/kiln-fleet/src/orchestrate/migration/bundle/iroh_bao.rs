//! Real Iroh QUIC + `bao-tree` Merkle-chunk verified memory/disk checkpoint transfer.
//!
//! Streams a [`BaoCheckpointManifest`](super::BaoCheckpointManifest) and per-range
//! `bao-tree` verified chunk frames over an authenticated direct `iroh::Endpoint`
//! QUIC stream (`ALPN = b"kiln/guest-move-bao/1"`), cryptographically verifying
//! every chunk range and final BLAKE3 root before atomic staging publication.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const IROH_BAO_CHECKPOINT_ALPN: &[u8] = b"kiln/guest-move-bao/1";
pub const MAX_IROH_BAO_REQUEST_BYTES: usize = 4 * 1_024;
pub const MAX_IROH_BAO_MANIFEST_BYTES: usize = 16 * 1_024 * 1_024;
pub const MAX_IROH_BAO_FRAME_BYTES: usize = 8 * 1_024 * 1_024;
pub const DEFAULT_IROH_BAO_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

const WIRE_STATUS_OK: u8 = 0x00;
const WIRE_STATUS_ERR: u8 = 0x01;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct IrohBaoPullRequest {
    move_id: String,
    chunk_window_bytes: u64,
}

async fn write_frame<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
) -> Result<(), String> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| "guest_move_iroh_bao: frame exceeds u32 length".to_owned())?;
    writer
        .write_all(&len.to_be_bytes())
        .await
        .map_err(|e| format!("guest_move_iroh_bao: frame len write failed: {e}"))?;
    writer
        .write_all(bytes)
        .await
        .map_err(|e| format!("guest_move_iroh_bao: frame body write failed: {e}"))?;
    Ok(())
}

async fn read_frame<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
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
}

async fn write_error_reply<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    message: &str,
) -> Result<(), String> {
    writer
        .write_all(&[WIRE_STATUS_ERR])
        .await
        .map_err(|e| format!("guest_move_iroh_bao: error status write failed: {e}"))?;
    write_frame(writer, message.as_bytes()).await
}

async fn serve_one_stream(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    snapshot_root: std::path::PathBuf,
    max_files: u64,
    max_bytes: u64,
) -> Result<(), String> {
    let req_bytes = read_frame(&mut recv, MAX_IROH_BAO_REQUEST_BYTES).await?;
    let req: IrohBaoPullRequest = match serde_json::from_slice(&req_bytes) {
        Ok(req) => req,
        Err(err) => {
            let _ = write_error_reply(&mut send, &format!("malformed request: {err}")).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    if req.chunk_window_bytes == 0 || req.chunk_window_bytes > super::MAX_CHECKPOINT_BYTES {
        let _ = write_error_reply(&mut send, "invalid chunk_window_bytes").await;
        let _ = send.finish();
        return Ok(());
    }
    let src_dir = match super::guard::safe_move_subdir(&snapshot_root, &req.move_id) {
        Ok(dir) => dir,
        Err(err) => {
            let _ = write_error_reply(&mut send, &err).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    let move_id = match kiln_types::ContentId::from_blake3_hex(req.move_id.clone()) {
        Ok(id) => id,
        Err(diag) => {
            let _ = write_error_reply(&mut send, &diag.message).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    let manifest = match super::merkle::build_bao_checkpoint_manifest(
        &src_dir, &move_id, max_files, max_bytes,
    ) {
        Ok(manifest) => manifest,
        Err(err) => {
            let _ = write_error_reply(&mut send, &err).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    send.write_all(&[WIRE_STATUS_OK])
        .await
        .map_err(|e| format!("guest_move_iroh_bao: ok status write failed: {e}"))?;
    write_frame(&mut send, &manifest_bytes).await?;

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
            write_frame(&mut send, &encoded).await?;
            offset = end;
        }
    }
    send.finish()
        .map_err(|e| format!("guest_move_iroh_bao: stream finish failed: {e}"))?;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send.stopped()).await;
    Ok(())
}

/// Live direct `iroh::Endpoint` server serving `bao-tree` verified checkpoint
/// snapshots over QUIC for cross-host guest moves.
pub struct IrohBaoCheckpointServer {
    endpoint_addr: iroh::EndpointAddr,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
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
    /// Start a direct `iroh::Endpoint` server bound to `bind_addr` (e.g. `127.0.0.1:0`)
    /// serving verified `bao-tree` snapshots rooted under `snapshot_root`.
    pub fn start(
        bind_addr: std::net::SocketAddr,
        snapshot_root: std::path::PathBuf,
        max_files: u64,
        max_bytes: u64,
    ) -> Result<Self, String> {
        super::guard::validate_clean_root_path(&snapshot_root, "snapshot_root")?;
        let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shutdown_bg = std::sync::Arc::clone(&shutdown);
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
                    let sockets = endpoint.bound_sockets();
                    for sock in sockets {
                        bound_addr = bound_addr.with_ip_addr(sock);
                    }
                }
                if addr_tx.send(Ok(bound_addr)).is_err() {
                    endpoint.close().await;
                    return;
                }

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
                    let Ok(connecting) = incoming.accept() else {
                        continue;
                    };
                    let Ok(conn) = connecting.await else {
                        continue;
                    };
                    let root = snapshot_root.clone();
                    tokio::spawn(async move {
                        if let Ok((send, recv)) = conn.accept_bi().await {
                            let _ = serve_one_stream(send, recv, root, max_files, max_bytes).await;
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
    ) -> Result<Self, String> {
        let addr = std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
            std::net::Ipv4Addr::LOCALHOST,
            0,
        ));
        Self::start(addr, snapshot_root, max_files, max_bytes)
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

async fn pull_checkpoint_async(
    remote_addr: iroh::EndpointAddr,
    dest_root: std::path::PathBuf,
    move_id: kiln_types::ContentId,
    expected_digest: kiln_types::ContentId,
    bounds: super::BaoTransferBounds,
    timeout: std::time::Duration,
) -> Result<super::GuestCheckpointReceipt, String> {
    if bounds.chunk_window_bytes == 0 {
        return Err("guest_move_transfer: chunk_window_bytes must be >= 1".into());
    }
    let effective_max_bytes = bounds.max_bytes.min(super::MAX_CHECKPOINT_BYTES);
    let dst_dir = super::guard::safe_move_subdir(&dest_root, move_id.as_str())?;
    std::fs::create_dir_all(&dest_root).map_err(|e| {
        format!(
            "guest_move_transfer: cannot create destination snapshot root {}: {e}",
            dest_root.display()
        )
    })?;

    let client_bind = std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::LOCALHOST,
        0,
    ));
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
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
        write_frame(&mut send, &req_bytes).await?;
        send.finish()
            .map_err(|e| format!("guest_move_iroh_bao: request finish failed: {e}"))?;

        let mut status = [0u8; 1];
        recv.read_exact(&mut status)
            .await
            .map_err(|e| format!("guest_move_iroh_bao: status read failed: {e}"))?;
        if status[0] != WIRE_STATUS_OK {
            let err_frame = read_frame(&mut recv, MAX_IROH_BAO_REQUEST_BYTES).await?;
            let msg = String::from_utf8_lossy(&err_frame);
            return Err(format!("guest_move_iroh_bao: remote refused transfer: {msg}"));
        }

        let manifest_bytes = read_frame(&mut recv, MAX_IROH_BAO_MANIFEST_BYTES).await?;
        let manifest: super::BaoCheckpointManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("guest_move_iroh_bao: malformed manifest JSON: {e}"))?;
        if manifest.move_id != move_id {
            return Err("guest_move_checkpoint_tampered: manifest move_id mismatch".into());
        }
        if manifest.checkpoint_digest != expected_digest {
            return Err(format!(
                "guest_move_checkpoint_tampered: remote manifest digest mismatch (expected {}, observed {})",
                expected_digest.as_str(),
                manifest.checkpoint_digest.as_str()
            ));
        }
        let max_files_usize = super::max_files_to_usize(bounds.max_files)?;
        if manifest.files.is_empty()
            || manifest.files.len() > max_files_usize
            || manifest.total_bytes > effective_max_bytes
        {
            return Err("guest_move_transfer: remote manifest exceeds configured bounds".into());
        }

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

        let mut stage_result: Result<super::GuestCheckpointReceipt, String> = Ok(
            super::GuestCheckpointReceipt {
                move_id: move_id.clone(),
                digest: expected_digest.clone(),
                total_bytes: 0,
                file_count: 0,
                source_dir: stage_dir.clone(),
            },
        );
        for entry in &manifest.files {
            if let Err(err) = super::merkle::validate_bao_file_entry(entry, effective_max_bytes) {
                stage_result = Err(err);
                break;
            }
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
                let frame = match read_frame(&mut recv, MAX_IROH_BAO_FRAME_BYTES).await {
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
            .and_then(|_| {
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

/// Synchronously transfer a checkpoint snapshot over direct Iroh QUIC using
/// `bao-tree` verified Merkle chunk streaming and atomic staging publication.
pub fn transfer_checkpoint_over_iroh_bao(
    remote_addr: iroh::EndpointAddr,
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
