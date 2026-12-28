use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId};
use iroh_util::access_limit::AccessLimit;
use onix_fleet_wire_core::hex::blake3_hash_hex;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::bao::{
    BaoBuildOutputManifest, BaoManifestBuildResult, compute_bao_cas_entry, verify_inline_bao_blobs,
};
use super::mantle_executor::{BaoManifestBuildExecutor, ExecutedBaoManifestBuild};
use super::nix_executor::NarBuildExecutor;
use super::protocol::{
    BuildArtifact, P2pPoolError, P2pPoolErrorCode, P2pPoolRequest, P2pPoolResponse,
    read_framed_message, write_framed_message,
};
use super::state::{P2pPoolState, PeerAuthGate, PoolClock};
use super::{
    DEFAULT_MAX_CONCURRENT_POOL_STREAMS, DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
    DEFAULT_P2P_POOL_RPC_TIMEOUT, P2P_BUILDER_POOL_ALPN,
};

/// Iroh [`ProtocolHandler`] serving framed bi-stream RPCs over [`P2P_BUILDER_POOL_ALPN`].
#[derive(Clone, Debug)]
pub struct P2pPoolProtocolHandler {
    state: Arc<Mutex<P2pPoolState>>,
    auth_gate: PeerAuthGate,
    executor: Arc<dyn NarBuildExecutor>,
    bao_executor: Option<Arc<dyn BaoManifestBuildExecutor>>,
    supported_targets: Option<BTreeSet<String>>,
    clock: PoolClock,
    concurrency: Arc<Semaphore>,
    rpc_timeout: Duration,
    max_frame_bytes: usize,
}

impl P2pPoolProtocolHandler {
    pub fn new(state: Arc<Mutex<P2pPoolState>>, executor: Arc<dyn NarBuildExecutor>) -> Self {
        let auth_gate = state
            .try_lock()
            .map(|guard| {
                guard.sync_auth_gate();
                guard.auth_gate()
            })
            .unwrap_or_default();
        Self {
            state,
            auth_gate,
            executor,
            bao_executor: None,
            supported_targets: None,
            clock: PoolClock::system(),
            concurrency: Arc::new(Semaphore::new(DEFAULT_MAX_CONCURRENT_POOL_STREAMS)),
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
        }
    }

    pub fn with_bao_executor(mut self, bao_executor: Arc<dyn BaoManifestBuildExecutor>) -> Self {
        self.bao_executor = Some(bao_executor);
        self
    }

    pub fn with_supported_targets<I, S>(mut self, targets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.supported_targets = Some(targets.into_iter().map(Into::into).collect());
        self
    }

    pub fn with_clock(mut self, clock: PoolClock) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_rpc_timeout(mut self, rpc_timeout: Duration) -> Self {
        self.rpc_timeout = rpc_timeout;
        self
    }

    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    pub fn with_max_concurrent_streams(mut self, limit: usize) -> Self {
        self.concurrency = Arc::new(Semaphore::new(limit.max(1)));
        self
    }

    pub fn state(&self) -> Arc<Mutex<P2pPoolState>> {
        Arc::clone(&self.state)
    }

    async fn handle_request(
        &self,
        remote_id: EndpointId,
        request: P2pPoolRequest,
    ) -> P2pPoolResponse {
        match request {
            P2pPoolRequest::EnrollRedeem { code, device_id } => {
                let now_secs = self.clock.now_secs();
                let mut guard = self.state.lock().await;
                match guard.redeem_link_code_for_peer(&code, &device_id, remote_id, now_secs) {
                    Ok(member_id) => P2pPoolResponse::EnrollRedeemed {
                        member_id,
                        device_id,
                    },
                    Err((code, message)) => P2pPoolResponse::Error { code, message },
                }
            }
            P2pPoolRequest::BuildDispatch {
                drv_hash,
                drv_path,
                nar_input_bytes,
            } => {
                let (authorized, builder_id, owner_id) = {
                    let guard = self.state.lock().await;
                    (
                        guard.is_peer_authorized(remote_id),
                        guard.builder_id().to_owned(),
                        guard.owner_id().to_owned(),
                    )
                };
                if !authorized {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::Unauthorized,
                        message: format!(
                            "peer {remote_id} is not authorized to dispatch builds on {builder_id}"
                        ),
                    };
                }
                if drv_hash.is_empty() || drv_path.is_empty() {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: "drv_hash and drv_path must be non-empty".to_owned(),
                    };
                }
                match self
                    .executor
                    .execute_build(&drv_hash, &drv_path, &nar_input_bytes)
                    .await
                {
                    Ok(executed) => {
                        let blake3_digest = blake3_hash_hex(&executed.nar_bytes);
                        P2pPoolResponse::BuildArtifact(BuildArtifact {
                            builder_id,
                            owner_id,
                            output_path: executed.output_path,
                            nar_bytes: executed.nar_bytes,
                            blake3_digest,
                        })
                    }
                    Err(err) => P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::BuildFailed,
                        message: err.to_string(),
                    },
                }
            }
            P2pPoolRequest::BaoManifestBuildDispatch {
                manifest,
                inline_input_blobs,
            } => {
                let (authorized, builder_id, owner_id) = {
                    let guard = self.state.lock().await;
                    (
                        guard.is_peer_authorized(remote_id),
                        guard.builder_id().to_owned(),
                        guard.owner_id().to_owned(),
                    )
                };
                if !authorized {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::Unauthorized,
                        message: format!(
                            "peer {remote_id} is not authorized to dispatch Bao manifest builds on {builder_id}"
                        ),
                    };
                }
                if let Err(err) = manifest.validate() {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: err.to_string(),
                    };
                }
                if let Some(allowed) = &self.supported_targets
                    && !allowed.contains(&manifest.target_triple)
                {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: format!(
                            "builder does not support target triple `{}`",
                            manifest.target_triple
                        ),
                    };
                }
                if let Err(err) = verify_inline_bao_blobs(
                    &manifest.input_entries,
                    &inline_input_blobs,
                    "client-input",
                ) {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::InvalidRequest,
                        message: err.to_string(),
                    };
                }
                let executed = match &self.bao_executor {
                    Some(bao_exec) => {
                        bao_exec
                            .execute_bao_manifest(&manifest, &inline_input_blobs)
                            .await
                    }
                    None => {
                        let serialized_manifest = serde_json::to_vec(&manifest).unwrap_or_default();
                        match self
                            .executor
                            .execute_build(
                                &manifest.unit_id,
                                &manifest.recipe_ref,
                                &serialized_manifest,
                            )
                            .await
                        {
                            Ok(nar_out) => {
                                let logical = format!(
                                    "out/{}/{}/artifact.nar",
                                    manifest.unit_kind.as_str(),
                                    manifest.target_triple
                                );
                                match compute_bao_cas_entry(logical, &nar_out.nar_bytes) {
                                    Ok(entry) => {
                                        let mut blobs = BTreeMap::new();
                                        blobs
                                            .insert(entry.blake3_digest.clone(), nar_out.nar_bytes);
                                        Ok(ExecutedBaoManifestBuild {
                                            output_entries: vec![entry],
                                            inline_output_blobs: blobs,
                                        })
                                    }
                                    Err(err) => Err(err),
                                }
                            }
                            Err(err) => Err(err),
                        }
                    }
                };
                match executed {
                    Ok(built) => match BaoBuildOutputManifest::new(
                        builder_id,
                        owner_id,
                        manifest.unit_id,
                        manifest.target_triple,
                        manifest.manifest_digest,
                        built.output_entries,
                    ) {
                        Ok(receipt) => {
                            P2pPoolResponse::BaoManifestBuildResult(BaoManifestBuildResult {
                                receipt,
                                inline_output_blobs: built.inline_output_blobs,
                            })
                        }
                        Err(err) => P2pPoolResponse::Error {
                            code: P2pPoolErrorCode::Internal,
                            message: err.to_string(),
                        },
                    },
                    Err(err) => P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::BuildFailed,
                        message: err.to_string(),
                    },
                }
            }
            P2pPoolRequest::PoolStatus => {
                let guard = self.state.lock().await;
                if !guard.is_peer_authorized(remote_id) {
                    return P2pPoolResponse::Error {
                        code: P2pPoolErrorCode::Unauthorized,
                        message: format!("peer {remote_id} is not authorized to query PoolStatus"),
                    };
                }
                P2pPoolResponse::PoolStatus(guard.status_snapshot())
            }
        }
    }
}

impl ProtocolHandler for P2pPoolProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote_id = connection.remote_id();
        let permitted = {
            let guard = self.state.lock().await;
            guard.is_connection_permitted(remote_id)
        };
        if !permitted {
            connection.close(403u32.into(), b"peer denied");
            return Err(AcceptError::from_err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("unauthorized p2p pool peer {remote_id}"),
            )));
        }

        let mut tasks = JoinSet::new();
        let closed = connection.closed();
        tokio::pin!(closed);
        loop {
            tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                accepted = connection.accept_bi() => {
                    let Ok((mut send, mut recv)) = accepted else {
                        break;
                    };
                    let Ok(permit) = self.concurrency.clone().try_acquire_owned() else {
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        continue;
                    };
                    let handler = self.clone();
                    tasks.spawn(async move {
                        let outcome = timeout(handler.rpc_timeout, async {
                            let response = match read_framed_message::<P2pPoolRequest>(
                                &mut recv,
                                handler.max_frame_bytes,
                            )
                            .await
                            {
                                Ok(req) => handler.handle_request(remote_id, req).await,
                                Err(P2pPoolError::FrameTooLarge { len, max }) => {
                                    P2pPoolResponse::Error {
                                        code: P2pPoolErrorCode::FrameTooLarge,
                                        message: format!("frame length {len} exceeds maximum {max}"),
                                    }
                                }
                                Err(err) => P2pPoolResponse::Error {
                                    code: P2pPoolErrorCode::InvalidRequest,
                                    message: err.to_string(),
                                },
                            };
                            write_framed_message(&mut send, &response, handler.max_frame_bytes).await?;
                            send.finish().map_err(|err| P2pPoolError::Transport(err.to_string()))?;
                            Ok::<(), P2pPoolError>(())
                        })
                        .await;
                        drop(permit);
                        match outcome {
                            Ok(Ok(())) => {
                                let _acknowledged = send.stopped().await;
                            }
                            Ok(Err(_)) | Err(_) => {
                                let _ = send.reset(0u32.into());
                                let _ = recv.stop(0u32.into());
                            }
                        }
                    });
                }
            }
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}

/// Spawn an Iroh [`Router`] serving [`P2P_BUILDER_POOL_ALPN`] on `endpoint`, wrapped with
/// fail-closed [`AccessLimit`] peer authorization.
pub fn spawn_p2p_pool_router(endpoint: Endpoint, handler: P2pPoolProtocolHandler) -> Router {
    let auth_gate = handler.auth_gate.clone();
    Router::builder(endpoint)
        .accept(
            P2P_BUILDER_POOL_ALPN,
            AccessLimit::new(handler, move |peer| auth_gate.admits_connection(peer)),
        )
        .spawn()
}
