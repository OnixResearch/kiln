//! `irpc 1.0` typed RPC & bidirectional streaming transport for `kiln-hosted`.
//!
//! Preserves hosted frame bounds (`MAX_FRAME_BYTES`), request schema/identity
//! admission (`Request::admit`), and QUIC-authenticated peer attribution, while
//! supporting both QUIC connections (via `iroh::protocol::Router` +
//! `iroh_util::AccessLimit` + `iroh_util::ConnectionPool`) and zero-network
//! in-process `irpc` channels for deterministic testing.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use iroh_util::connection_pool::ConnectionPool;
use irpc::channel::{mpsc, oneshot};
use irpc::rpc::{Handler, HandlerError, RemoteConnection, VarInt};
use irpc::{Client, RequestError, WithChannels, rpc_requests};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::transport::InFlightTracker;
use crate::{EXCHANGE_TIMEOUT_MS, MAX_CONNECTIONS, MAX_FRAME_BYTES, Request, Response};

/// ALPN identifier for the `irpc 1.0` hosted RPC & streaming protocol.
pub const IRPC_ALPN: &[u8] = b"kiln.customer.irpc.v1";
const IRPC_LOCAL_CHANNEL_CAPACITY: usize = MAX_CONNECTIONS;
const IRPC_FRAME_ERROR_CLOSE_CODE: u32 = 16;

/// Bounded wire payload carrying canonical JSON for a hosted [`Request`] or
/// [`Response`] inside `irpc`'s `postcard`-framed channels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedFrame {
    bytes: Vec<u8>,
}

impl BoundedFrame {
    /// Wrap raw bytes while enforcing hosted frame size bounds
    /// (`1..=MAX_FRAME_BYTES`).
    ///
    /// # Errors
    /// Returns an error if `bytes` is empty or exceeds [`MAX_FRAME_BYTES`].
    pub fn from_raw_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() > MAX_FRAME_BYTES {
            return Err("frame outside bound".into());
        }
        Ok(Self { bytes })
    }

    fn encode_json<T: serde::Serialize>(value: &T, error_msg: &str) -> Result<Self, String> {
        let bytes = serde_json::to_vec(value).map_err(|_| error_msg)?;
        Self::from_raw_bytes(bytes)
    }

    /// Encode and admit a hosted [`Request`] into a bounded wire frame.
    ///
    /// # Errors
    /// Returns an error if `request.admit()` fails, JSON encoding fails, or
    /// the encoded frame exceeds [`MAX_FRAME_BYTES`].
    pub fn encode_request(request: &Request) -> Result<Self, String> {
        request.admit()?;
        Self::encode_json(request, "request encoding failed")
    }

    /// Validate bounds, decode JSON, and admit a hosted [`Request`].
    ///
    /// # Errors
    /// Returns an error if the frame is outside bounds, malformed JSON, or
    /// rejected by `Request::admit()`.
    pub fn decode_request(&self) -> Result<Request, String> {
        if self.bytes.is_empty() || self.bytes.len() > MAX_FRAME_BYTES {
            return Err("frame outside bound".into());
        }
        let request: Request =
            serde_json::from_slice(&self.bytes).map_err(|_| "request JSON rejected")?;
        request.admit()?;
        Ok(request)
    }

    /// Encode a hosted [`Response`] into a bounded wire frame.
    ///
    /// # Errors
    /// Returns an error if JSON encoding fails or the frame exceeds
    /// [`MAX_FRAME_BYTES`].
    pub fn encode_response(response: &Response) -> Result<Self, String> {
        Self::encode_json(response, "response encoding failed")
    }

    /// Validate bounds and decode a hosted [`Response`].
    ///
    /// # Errors
    /// Returns an error if the frame is outside bounds or malformed JSON.
    pub fn decode_response(&self) -> Result<Response, String> {
        if self.bytes.is_empty() || self.bytes.len() > MAX_FRAME_BYTES {
            return Err("frame outside bound".into());
        }
        serde_json::from_slice(&self.bytes).map_err(|_| "response contract rejected".to_owned())
    }

    /// Byte length of the enclosed frame payload.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the enclosed frame payload is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// Typed `irpc 1.0` protocol surface for `kiln-hosted` RPC and bidirectional
/// streaming exchanges.
#[rpc_requests(message = HostedRpcMessage)]
#[derive(Debug, Serialize, Deserialize)]
pub enum HostedRpcProtocol {
    /// Single-shot hosted RPC exchange (`1` bounded request -> `1` bounded response).
    #[rpc(tx = oneshot::Sender<Result<BoundedFrame, String>>)]
    #[wrap(HostedRpcCall)]
    Call(BoundedFrame),

    /// Bidirectional streaming hosted RPC exchange (`N` requests -> `N` responses).
    #[rpc(
        tx = mpsc::Sender<Result<BoundedFrame, String>>,
        rx = mpsc::Receiver<BoundedFrame>
    )]
    #[wrap(HostedRpcStream)]
    Stream,
}

#[derive(Clone, Debug)]
struct PooledIrpcConnection {
    pool: ConnectionPool,
    remote_id: EndpointId,
}

impl RemoteConnection for PooledIrpcConnection {
    fn clone_boxed(&self) -> Box<dyn RemoteConnection> {
        Box::new(self.clone())
    }

    fn open_bi(
        &self,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        (iroh::endpoint::SendStream, iroh::endpoint::RecvStream),
                        RequestError,
                    >,
                > + Send,
        >,
    > {
        let pool = self.pool.clone();
        let remote_id = self.remote_id;
        Box::pin(async move {
            let conn = pool.get_or_connect(remote_id).await.map_err(|err| {
                let conn_err = match err {
                    iroh_util::connection_pool::PoolConnectError::Timeout { .. } => {
                        iroh::endpoint::ConnectionError::TimedOut
                    }
                    _ => iroh::endpoint::ConnectionError::LocallyClosed,
                };
                RequestError::from(conn_err)
            })?;
            if conn.remote_id() != remote_id {
                return Err(RequestError::from(
                    iroh::endpoint::ConnectionError::LocallyClosed,
                ));
            }
            conn.open_bi().await.map_err(RequestError::from)
        })
    }

    fn zero_rtt_rejected(&self) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        Box::pin(async { false })
    }
}

/// Server-side [`ProtocolHandler`] for [`IRPC_ALPN`] intended to be wrapped by
/// [`iroh_util::AccessLimit`] inside an [`iroh::protocol::Router`].
#[derive(Clone)]
pub struct HostedIrpcProtocol {
    service: Arc<Mutex<crate::service::Service>>,
    connections: Arc<Semaphore>,
    in_flight: Arc<InFlightTracker>,
}

impl fmt::Debug for HostedIrpcProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedIrpcProtocol")
            .field("available_permits", &self.connections.available_permits())
            .finish_non_exhaustive()
    }
}

impl HostedIrpcProtocol {
    /// Construct a new `irpc` protocol handler backed by `service`.
    #[must_use]
    pub fn new(service: Arc<Mutex<crate::service::Service>>) -> Self {
        let (connections, in_flight) = crate::transport::new_protocol_guards();
        Self {
            service,
            connections,
            in_flight,
        }
    }
}

impl ProtocolHandler for HostedIrpcProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let Ok(_permit) = Arc::clone(&self.connections).try_acquire_owned() else {
            connection.close(
                VarInt::from_u32(IRPC_FRAME_ERROR_CLOSE_CODE),
                b"max connections exceeded",
            );
            return Err(AcceptError::from_err(std::io::Error::other(
                "max connections exceeded",
            )));
        };
        let peer = connection.remote_id().to_string();
        let service = Arc::clone(&self.service);
        let in_flight = Arc::clone(&self.in_flight);
        let handler = Handler::<HostedRpcProtocol>::sequential(move |msg| {
            let service = Arc::clone(&service);
            let peer = peer.clone();
            let in_flight = Arc::clone(&in_flight);
            async move { dispatch_irpc_message(service, peer, msg, Some(in_flight)).await }
        });
        handler
            .handle_connection(&connection)
            .await
            .map_err(AcceptError::from_err)
    }

    async fn shutdown(&self) {
        self.in_flight
            .wait_drained(Duration::from_millis(EXCHANGE_TIMEOUT_MS))
            .await;
    }
}

async fn execute_request_blocking(
    service: Arc<Mutex<crate::service::Service>>,
    peer: String,
    request: Request,
    in_flight: Option<Arc<InFlightTracker>>,
) -> Result<Response, String> {
    let _guard = in_flight.as_ref().map(|tracker| tracker.enter());
    tokio::task::spawn_blocking(move || {
        let mut session = service
            .lock()
            .map_err(|_| "service lock unavailable".to_owned())?
            .fork()?;
        Ok::<Response, String>(session.handle(&peer, request))
    })
    .await
    .map_err(|_| "service task failed".to_owned())?
}

async fn dispatch_irpc_message(
    service: Arc<Mutex<crate::service::Service>>,
    peer: String,
    msg: HostedRpcMessage,
    in_flight: Option<Arc<InFlightTracker>>,
) -> Result<(), HandlerError> {
    match msg {
        HostedRpcMessage::Call(WithChannels { inner, tx, .. }) => {
            if inner.0.is_empty() || inner.0.len() > MAX_FRAME_BYTES {
                let _ = tx.send(Err("frame outside bound".into())).await;
                return Err(HandlerError::close_connection(
                    VarInt::from_u32(IRPC_FRAME_ERROR_CLOSE_CODE),
                    b"frame outside bound",
                ));
            }
            let outcome = match inner.0.decode_request() {
                Ok(request) => tokio::time::timeout(
                    Duration::from_millis(EXCHANGE_TIMEOUT_MS),
                    execute_request_blocking(service, peer, request, in_flight),
                )
                .await
                .map_err(|_| "customer exchange timed out".to_owned())
                .and_then(|res| res)
                .and_then(|response| BoundedFrame::encode_response(&response)),
                Err(err) => Err(err),
            };
            let _ = tx.send(outcome).await;
            Ok(())
        }
        HostedRpcMessage::Stream(WithChannels { tx, mut rx, .. }) => {
            tokio::spawn(async move {
                while let Ok(Some(frame)) = rx.recv().await {
                    if frame.is_empty() || frame.len() > MAX_FRAME_BYTES {
                        let _ = tx.send(Err("frame outside bound".into())).await;
                        break;
                    }
                    let outcome = match frame.decode_request() {
                        Ok(request) => tokio::time::timeout(
                            Duration::from_millis(EXCHANGE_TIMEOUT_MS),
                            execute_request_blocking(
                                Arc::clone(&service),
                                peer.clone(),
                                request,
                                in_flight.clone(),
                            ),
                        )
                        .await
                        .map_err(|_| "customer exchange timed out".to_owned())
                        .and_then(|res| res)
                        .and_then(|response| BoundedFrame::encode_response(&response)),
                        Err(err) => Err(err),
                    };
                    let failed = outcome.is_err();
                    if tx.send(outcome).await.is_err() || failed {
                        break;
                    }
                }
            });
            Ok(())
        }
    }
}

/// Typed `irpc 1.0` client for `kiln-hosted` supporting both QUIC-backed remote
/// endpoints and zero-network in-process channels.
#[derive(Clone, Debug)]
pub struct HostedIrpcClient {
    inner: Client<HostedRpcProtocol>,
}

/// Typed outbound stream sender for `HostedRpcProtocol::Stream`.
#[derive(Clone, Debug)]
pub struct HostedIrpcStreamTx {
    tx: mpsc::Sender<BoundedFrame>,
}

/// Typed inbound stream receiver for `HostedRpcProtocol::Stream`.
#[derive(Debug)]
pub struct HostedIrpcStreamRx {
    rx: mpsc::Receiver<Result<BoundedFrame, String>>,
}

impl HostedIrpcStreamTx {
    /// Validate, bound-check, and send a [`Request`] onto the bidirectional
    /// `irpc` stream.
    ///
    /// # Errors
    /// Returns an error if request admission fails, frame size exceeds
    /// [`MAX_FRAME_BYTES`], or the underlying stream is closed.
    pub async fn send(&self, request: &Request) -> Result<(), String> {
        let frame = BoundedFrame::encode_request(request)?;
        self.tx
            .send(frame)
            .await
            .map_err(|_| "irpc stream send failed".to_owned())
    }
}

impl HostedIrpcStreamRx {
    /// Receive and bound-check the next [`Response`] from the bidirectional
    /// `irpc` stream (`Ok(None)` on clean end-of-stream).
    ///
    /// # Errors
    /// Returns an error if the stream fails, the server reported an error, or
    /// the returned frame is invalid/oversized.
    pub async fn recv(&mut self) -> Result<Option<Response>, String> {
        match self.rx.recv().await {
            Ok(Some(Ok(frame))) => frame.decode_response().map(Some),
            Ok(Some(Err(err))) => Err(err),
            Ok(None) => Ok(None),
            Err(_) => Err("irpc stream receive failed".into()),
        }
    }
}

impl HostedIrpcClient {
    /// Create a zero-network, in-process `irpc 1.0` client backed by a local
    /// Tokio actor dispatching directly to `service` as `peer`.
    ///
    /// # Errors
    /// Returns an error if `peer` is empty.
    pub fn in_process(
        service: Arc<Mutex<crate::service::Service>>,
        peer: impl Into<String>,
    ) -> Result<Self, String> {
        Self::in_process_with_admission(service, peer, &|_| true)
    }

    /// Create a zero-network, in-process `irpc 1.0` client gated fail-closed by
    /// an explicit peer admission predicate.
    ///
    /// # Errors
    /// Returns an error if `peer` is empty or rejected by `admission`.
    pub fn in_process_with_admission(
        service: Arc<Mutex<crate::service::Service>>,
        peer: impl Into<String>,
        admission: &dyn Fn(&str) -> bool,
    ) -> Result<Self, String> {
        let peer = peer.into();
        if peer.is_empty() || !admission(&peer) {
            return Err("in-process peer denied".into());
        }
        let (tx, mut rx) =
            tokio::sync::mpsc::channel::<HostedRpcMessage>(IRPC_LOCAL_CHANNEL_CAPACITY);
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let _ = dispatch_irpc_message(Arc::clone(&service), peer.clone(), msg, None).await;
            }
        });
        Ok(Self {
            inner: Client::local(tx),
        })
    }

    /// Create a remote `irpc 1.0` client dialing `remote` over `endpoint` on
    /// [`IRPC_ALPN`].
    #[must_use]
    pub fn iroh(endpoint: Endpoint, remote: EndpointAddr) -> Self {
        Self {
            inner: Client::iroh(endpoint, remote, IRPC_ALPN),
        }
    }

    /// Create a remote `irpc 1.0` client backed by an existing
    /// [`iroh_util::ConnectionPool`] for [`IRPC_ALPN`].
    #[must_use]
    pub fn from_pool(pool: ConnectionPool, remote_id: EndpointId) -> Self {
        Self {
            inner: Client::boxed(PooledIrpcConnection { pool, remote_id }),
        }
    }

    /// Execute a single-shot typed `irpc` RPC exchange, enforcing
    /// [`MAX_FRAME_BYTES`], [`Request::admit`], and response identity matching.
    ///
    /// # Errors
    /// Returns an error if admission fails, the exchange times out, the remote
    /// rejects the connection/frame, or response identity mismatches.
    pub async fn call(&self, request: &Request) -> Result<Response, String> {
        let frame = BoundedFrame::encode_request(request)?;
        let reply = tokio::time::timeout(
            Duration::from_millis(EXCHANGE_TIMEOUT_MS),
            self.inner.rpc(HostedRpcCall(frame)),
        )
        .await
        .map_err(|_| "customer exchange timed out; recover the same request identity".to_owned())?
        .map_err(|_| "customer connection unavailable".to_owned())??;
        let response = reply.decode_response()?;
        if response.schema != crate::SCHEMA || response.request_id != request.request_id {
            return Err("response identity mismatch".into());
        }
        Ok(response)
    }

    /// Open a typed bidirectional `irpc` stream for sequential/pipelined
    /// [`Request`] -> [`Response`] exchanges.
    ///
    /// # Errors
    /// Returns an error if opening the stream fails or times out.
    pub async fn open_stream(&self) -> Result<(HostedIrpcStreamTx, HostedIrpcStreamRx), String> {
        let (tx, rx) = tokio::time::timeout(
            Duration::from_millis(EXCHANGE_TIMEOUT_MS),
            self.inner.bidi_streaming(
                HostedRpcStream,
                IRPC_LOCAL_CHANNEL_CAPACITY,
                IRPC_LOCAL_CHANNEL_CAPACITY,
            ),
        )
        .await
        .map_err(|_| "irpc stream open timed out".to_owned())?
        .map_err(|_| "irpc stream unavailable".to_owned())?;
        Ok((HostedIrpcStreamTx { tx }, HostedIrpcStreamRx { rx }))
    }
}
