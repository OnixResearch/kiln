use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use iroh::EndpointId;
use iroh::endpoint::{Connection, ConnectionError, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh_util::connection_pool::{ConnectionPool, PoolConnectError};
use irpc::channel::{mpsc as irpc_mpsc, oneshot as irpc_oneshot};
use irpc::rpc::{RemoteConnection, read_request};
use irpc::{Client as IrpcClient, RequestError, WithChannels, rpc_requests};
use lattice_workflow_transport::{ExchangeRequest, ExchangeResponse};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::transport::{check_length, deadline, forward_local};
use crate::{Error, Profile};

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub const IRPC_ALPN: &[u8] = b"kiln.workflow.irpc.v1";
const IN_PROCESS_CHANNEL_CAPACITY: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowExchangeCall {
    pub frame_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowExchangeReply {
    pub frame_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStreamCall {
    pub initial_frame_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkflowStreamFrame {
    Command { frame_bytes: Vec<u8> },
    Response { frame_bytes: Vec<u8> },
    Chunk { sequence: u64, data: Vec<u8> },
    End,
}

impl WorkflowStreamFrame {
    fn payload_len(&self) -> usize {
        match self {
            Self::Command { frame_bytes } | Self::Response { frame_bytes } => frame_bytes.len(),
            Self::Chunk { data, .. } => data.len(),
            Self::End => 1,
        }
    }
}

#[rpc_requests(message = WorkflowRpcMessage)]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WorkflowRpcProtocol {
    #[rpc(tx = irpc_oneshot::Sender<Result<WorkflowExchangeReply, Error>>)]
    Exchange(WorkflowExchangeCall),
    #[rpc(
        tx = irpc_mpsc::Sender<Result<WorkflowStreamFrame, Error>>,
        rx = irpc_mpsc::Receiver<WorkflowStreamFrame>
    )]
    Stream(WorkflowStreamCall),
}

pub trait WorkflowRpcHandler: Send + Sync + std::fmt::Debug + 'static {
    fn handle_exchange<'a>(
        &'a self,
        request: &'a ExchangeRequest,
        raw_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, Error>> + Send + 'a>>;

    fn handle_stream_chunk<'a>(
        &'a self,
        initial_request: &'a ExchangeRequest,
        sequence: u64,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, Error>> + Send + 'a>> {
        let _ = (initial_request, sequence);
        let echoed = data.to_vec();
        Box::pin(async move { Ok(echoed) })
    }
}

#[derive(Debug)]
pub(crate) struct UnixSocketRpcHandler {
    profile: Arc<Profile>,
}

impl UnixSocketRpcHandler {
    pub(crate) fn new(profile: Arc<Profile>) -> Self {
        Self { profile }
    }
}

impl WorkflowRpcHandler for UnixSocketRpcHandler {
    fn handle_exchange<'a>(
        &'a self,
        request: &'a ExchangeRequest,
        raw_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, Error>> + Send + 'a>> {
        Box::pin(forward_local(&self.profile, request, raw_bytes))
    }
}

#[derive(Clone, Debug)]
struct PooledIrpcConnection {
    pool: ConnectionPool,
    remote: EndpointId,
    profile: Arc<Profile>,
}

impl RemoteConnection for PooledIrpcConnection {
    fn clone_boxed(&self) -> Box<dyn RemoteConnection> {
        Box::new(self.clone())
    }

    fn open_bi(&self) -> BoxFuture<Result<(SendStream, RecvStream), RequestError>> {
        let pool = self.pool.clone();
        let remote = self.remote;
        let profile = Arc::clone(&self.profile);
        Box::pin(async move {
            if profile.admit_peer(remote).is_err() {
                return Err(RequestError::from(ConnectionError::LocallyClosed));
            }
            let conn = pool.get_or_connect(remote).await.map_err(|err| match err {
                PoolConnectError::Timeout { .. } => RequestError::from(ConnectionError::TimedOut),
                _ => RequestError::from(ConnectionError::LocallyClosed),
            })?;
            if profile.admit_peer(conn.remote_id()).is_err() {
                return Err(RequestError::from(ConnectionError::LocallyClosed));
            }
            match conn.open_bi().await {
                Ok(streams) => Ok(streams),
                Err(_) => {
                    let _ = pool.close(remote).await;
                    let fresh = pool
                        .get_or_connect(remote)
                        .await
                        .map_err(|_| RequestError::from(ConnectionError::LocallyClosed))?;
                    if profile.admit_peer(fresh.remote_id()).is_err() {
                        return Err(RequestError::from(ConnectionError::LocallyClosed));
                    }
                    let streams = fresh.open_bi().await?;
                    Ok(streams)
                }
            }
        })
    }

    fn zero_rtt_rejected(&self) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
}

#[derive(Debug)]
pub struct WorkflowStreamSender {
    tx: irpc_mpsc::Sender<WorkflowStreamFrame>,
    profile: Arc<Profile>,
}

impl WorkflowStreamSender {
    pub async fn send_chunk(&self, sequence: u64, data: Vec<u8>) -> Result<(), Error> {
        check_length(data.len(), &self.profile)?;
        timeout(
            deadline(&self.profile),
            self.tx.send(WorkflowStreamFrame::Chunk { sequence, data }),
        )
        .await
        .map_err(|_| Error::Deadline)?
        .map_err(|_| Error::Transport)
    }

    pub async fn finish(&self) -> Result<(), Error> {
        timeout(
            deadline(&self.profile),
            self.tx.send(WorkflowStreamFrame::End),
        )
        .await
        .map_err(|_| Error::Deadline)?
        .map_err(|_| Error::Transport)
    }
}

#[derive(Debug)]
pub struct WorkflowStreamReceiver {
    rx: irpc_mpsc::Receiver<Result<WorkflowStreamFrame, Error>>,
    profile: Arc<Profile>,
}

impl WorkflowStreamReceiver {
    pub async fn recv(&mut self) -> Result<Option<WorkflowStreamFrame>, Error> {
        let received = timeout(deadline(&self.profile), self.rx.recv())
            .await
            .map_err(|_| Error::Deadline)?
            .map_err(|_| Error::Transport)?;
        match received {
            None => Ok(None),
            Some(Err(err)) => Err(err),
            Some(Ok(frame)) => {
                check_length(frame.payload_len(), &self.profile)?;
                Ok(Some(frame))
            }
        }
    }
}

// r[impl kiln.n0.bao_irpc.irpc_transport]
#[derive(Clone, Debug)]
pub struct WorkflowRpcClient {
    client: IrpcClient<WorkflowRpcProtocol>,
    profile: Arc<Profile>,
    remote: Option<EndpointId>,
}

impl WorkflowRpcClient {
    pub fn from_pool(
        pool: ConnectionPool,
        remote: EndpointId,
        profile: Arc<Profile>,
    ) -> Result<Self, Error> {
        profile.admit()?;
        profile.admit_peer(remote)?;
        let client = IrpcClient::boxed(PooledIrpcConnection {
            pool,
            remote,
            profile: Arc::clone(&profile),
        });
        Ok(Self {
            client,
            profile,
            remote: Some(remote),
        })
    }

    pub fn local(
        sender: tokio::sync::mpsc::Sender<WorkflowRpcMessage>,
        profile: Arc<Profile>,
    ) -> Result<Self, Error> {
        profile.admit()?;
        Ok(Self {
            client: IrpcClient::local(sender),
            profile,
            remote: None,
        })
    }

    pub async fn exchange(&self, request: &ExchangeRequest) -> Result<ExchangeResponse, Error> {
        self.profile.admit_request(request)?;
        let body = serde_json::to_vec(request).map_err(|_| Error::InvalidRequest)?;
        let (_bytes, response) = self.exchange_raw(request, &body).await?;
        Ok(response)
    }

    pub async fn exchange_raw(
        &self,
        request: &ExchangeRequest,
        body: &[u8],
    ) -> Result<(Vec<u8>, ExchangeResponse), Error> {
        if let Some(remote) = self.remote {
            self.profile.admit_peer(remote)?;
        }
        self.profile.admit_request(request)?;
        check_length(body.len(), &self.profile)?;
        let call = WorkflowExchangeCall {
            frame_bytes: body.to_vec(),
        };
        let reply = timeout(deadline(&self.profile), self.client.rpc(call))
            .await
            .map_err(|_| Error::Deadline)?
            .map_err(|_| Error::Transport)??;
        check_length(reply.frame_bytes.len(), &self.profile)?;
        let response: ExchangeResponse =
            serde_json::from_slice(&reply.frame_bytes).map_err(|_| Error::InvalidResponse)?;
        self.profile.admit_response(request, &response)?;
        Ok((reply.frame_bytes, response))
    }

    pub async fn open_stream(
        &self,
        initial_request: &ExchangeRequest,
    ) -> Result<(WorkflowStreamSender, WorkflowStreamReceiver), Error> {
        if let Some(remote) = self.remote {
            self.profile.admit_peer(remote)?;
        }
        self.profile.admit_request(initial_request)?;
        let body = serde_json::to_vec(initial_request).map_err(|_| Error::InvalidRequest)?;
        check_length(body.len(), &self.profile)?;
        let cap = (self.profile.transport.limits.maximum_connections as usize).max(1);
        let (tx, rx) = timeout(
            deadline(&self.profile),
            self.client.bidi_streaming(
                WorkflowStreamCall {
                    initial_frame_bytes: body,
                },
                cap,
                cap,
            ),
        )
        .await
        .map_err(|_| Error::Deadline)?
        .map_err(|_| Error::Transport)?;
        Ok((
            WorkflowStreamSender {
                tx,
                profile: Arc::clone(&self.profile),
            },
            WorkflowStreamReceiver {
                rx,
                profile: Arc::clone(&self.profile),
            },
        ))
    }
}

// r[impl kiln.n0.bao_irpc.irpc_transport.in_process]
pub fn spawn_in_process_rpc(
    profile: Profile,
    handler: Arc<dyn WorkflowRpcHandler>,
) -> Result<(WorkflowRpcClient, JoinHandle<()>), Error> {
    profile.admit()?;
    let profile = Arc::new(profile);
    let capacity = (profile.transport.limits.maximum_connections as usize)
        .clamp(1, IN_PROCESS_CHANNEL_CAPACITY);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<WorkflowRpcMessage>(capacity);
    let actor_profile = Arc::clone(&profile);
    let actor = tokio::spawn(async move {
        let mut tasks = JoinSet::new();
        while let Some(message) = rx.recv().await {
            let profile = Arc::clone(&actor_profile);
            let handler = Arc::clone(&handler);
            tasks.spawn(async move {
                dispatch_rpc_message(message, profile, handler).await;
            });
        }
        while tasks.join_next().await.is_some() {}
    });
    let client = WorkflowRpcClient::local(tx, profile)?;
    Ok((client, actor))
}

#[derive(Clone, Debug)]
pub(crate) struct WorkflowIrpcProtocolHandler {
    profile: Arc<Profile>,
    handler: Arc<dyn WorkflowRpcHandler>,
    concurrency: Arc<Semaphore>,
}

impl WorkflowIrpcProtocolHandler {
    pub(crate) fn new(
        profile: Arc<Profile>,
        handler: Arc<dyn WorkflowRpcHandler>,
        concurrency: Arc<Semaphore>,
    ) -> Self {
        Self {
            profile,
            handler,
            concurrency,
        }
    }
}

impl ProtocolHandler for WorkflowIrpcProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if self.profile.admit_peer(connection.remote_id()).is_err() {
            connection.close(0u32.into(), b"peer denied");
            return Err(AcceptError::from_err(Error::PeerDenied));
        }
        let mut tasks = JoinSet::new();
        let closed = connection.closed();
        tokio::pin!(closed);
        loop {
            let permit = tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => continue,
                acquired = self.concurrency.clone().acquire_owned() => {
                    match acquired {
                        Ok(permit) => permit,
                        Err(_) => break,
                    }
                }
            };
            let incoming = tokio::select! {
                _ = &mut closed => {
                    drop(permit);
                    break;
                }
                _ = tasks.join_next(), if !tasks.is_empty() => {
                    drop(permit);
                    continue;
                }
                req = timeout(deadline(&self.profile), read_request::<WorkflowRpcProtocol>(&connection)) => req,
            };
            match incoming {
                Ok(Ok(Some(message))) => {
                    let profile = Arc::clone(&self.profile);
                    let handler = Arc::clone(&self.handler);
                    tasks.spawn(async move {
                        let _permit = permit;
                        dispatch_rpc_message(message, profile, handler).await;
                    });
                }
                Ok(Ok(None)) | Ok(Err(_)) => {
                    drop(permit);
                    break;
                }
                Err(_) => {
                    // Idle connection timed out waiting for next request; release permit and close.
                    drop(permit);
                    if tasks.is_empty() {
                        connection.close(0u32.into(), b"idle timeout");
                        break;
                    }
                }
            }
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}

async fn dispatch_rpc_message(
    message: WorkflowRpcMessage,
    profile: Arc<Profile>,
    handler: Arc<dyn WorkflowRpcHandler>,
) {
    match message {
        WorkflowRpcMessage::Exchange(call) => {
            let WithChannels { inner, tx, .. } = call;
            let result = timeout(deadline(&profile), async {
                check_length(inner.frame_bytes.len(), &profile)?;
                let request: ExchangeRequest = serde_json::from_slice(&inner.frame_bytes)
                    .map_err(|_| Error::InvalidRequest)?;
                profile.admit_request(&request)?;
                let response_bytes = handler
                    .handle_exchange(&request, &inner.frame_bytes)
                    .await?;
                check_length(response_bytes.len(), &profile)?;
                let response: ExchangeResponse =
                    serde_json::from_slice(&response_bytes).map_err(|_| Error::InvalidResponse)?;
                profile.admit_response(&request, &response)?;
                Ok(WorkflowExchangeReply {
                    frame_bytes: response_bytes,
                })
            })
            .await
            .unwrap_or(Err(Error::Deadline));
            let _ = tx.send(result).await;
        }
        WorkflowRpcMessage::Stream(call) => {
            let WithChannels {
                inner, tx, mut rx, ..
            } = call;
            let init_result = timeout(deadline(&profile), async {
                check_length(inner.initial_frame_bytes.len(), &profile)?;
                let request: ExchangeRequest = serde_json::from_slice(&inner.initial_frame_bytes)
                    .map_err(|_| Error::InvalidRequest)?;
                profile.admit_request(&request)?;
                let response_bytes = handler
                    .handle_exchange(&request, &inner.initial_frame_bytes)
                    .await?;
                check_length(response_bytes.len(), &profile)?;
                let response: ExchangeResponse =
                    serde_json::from_slice(&response_bytes).map_err(|_| Error::InvalidResponse)?;
                profile.admit_response(&request, &response)?;
                Ok((request, response_bytes))
            })
            .await
            .unwrap_or(Err(Error::Deadline));
            let (request, response_bytes) = match init_result {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = tx.send(Err(err)).await;
                    return;
                }
            };
            if tx
                .send(Ok(WorkflowStreamFrame::Response {
                    frame_bytes: response_bytes,
                }))
                .await
                .is_err()
            {
                return;
            }
            loop {
                let frame = match timeout(deadline(&profile), rx.recv()).await {
                    Ok(Ok(Some(frame))) => frame,
                    Ok(Ok(None)) | Ok(Err(_)) => break,
                    Err(_) => {
                        let _ = tx.send(Err(Error::Deadline)).await;
                        break;
                    }
                };
                if let Err(err) = check_length(frame.payload_len(), &profile) {
                    let _ = tx.send(Err(err)).await;
                    break;
                }
                match frame {
                    WorkflowStreamFrame::Command { frame_bytes } => {
                        let res = timeout(deadline(&profile), async {
                            let cmd_req: ExchangeRequest = serde_json::from_slice(&frame_bytes)
                                .map_err(|_| Error::InvalidRequest)?;
                            profile.admit_request(&cmd_req)?;
                            let resp_bytes =
                                handler.handle_exchange(&cmd_req, &frame_bytes).await?;
                            check_length(resp_bytes.len(), &profile)?;
                            let resp: ExchangeResponse = serde_json::from_slice(&resp_bytes)
                                .map_err(|_| Error::InvalidResponse)?;
                            profile.admit_response(&cmd_req, &resp)?;
                            Ok(WorkflowStreamFrame::Response {
                                frame_bytes: resp_bytes,
                            })
                        })
                        .await
                        .unwrap_or(Err(Error::Deadline));
                        let failed = res.is_err();
                        if tx.send(res).await.is_err() || failed {
                            break;
                        }
                    }
                    WorkflowStreamFrame::Chunk { sequence, data } => {
                        let res = timeout(
                            deadline(&profile),
                            handler.handle_stream_chunk(&request, sequence, &data),
                        )
                        .await
                        .unwrap_or(Err(Error::Deadline))
                        .and_then(|reply_data| {
                            check_length(reply_data.len(), &profile)?;
                            Ok(WorkflowStreamFrame::Chunk {
                                sequence,
                                data: reply_data,
                            })
                        });
                        let failed = res.is_err();
                        if tx.send(res).await.is_err() || failed {
                            break;
                        }
                    }
                    WorkflowStreamFrame::End => {
                        let _ = tx.send(Ok(WorkflowStreamFrame::End)).await;
                        break;
                    }
                    WorkflowStreamFrame::Response { .. } => {
                        let _ = tx.send(Err(Error::InvalidRequest)).await;
                        break;
                    }
                }
            }
        }
    }
}
