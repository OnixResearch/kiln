use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{BindOpts, Connection, QuicTransportConfig, VarInt, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, SecretKey};
use iroh_util::access_limit::AccessLimit;
use kiln_adapter_http_observe::{ObservationSnapshot, ObservationSource};
use kiln_observe_core::{ObservationRequest, ObservationWindow, ViewRequest, project_observation};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::profile::{IROH_OBSERVATION_ALPN, IrohObservationProfile};
use crate::qlog::BoundedQlogCapture;
use crate::wire::{
    IrohObserveRequest, IrohObserveResponse, decode_request, decode_response, encode_request,
    encode_response,
};
use crate::{ObserveError, ObserveResult};

const CONNECTION_CLOSE_CODE: u32 = 0;
const CONNECTION_CLOSE_REASON: &[u8] = b"observation exchange ended";
const DENIED_CLOSE_CODE: u32 = 1;
const DENIED_CLOSE_REASON: &[u8] = b"observation peer denied";
const DISABLED_STREAMS: u32 = 0;

// r[impl kiln.observe.iroh.serve]
pub async fn bind_endpoint(
    profile: &IrohObservationProfile,
    secret_key: SecretKey,
) -> ObserveResult<Endpoint> {
    bind_endpoint_with_qlog(profile, secret_key, None).await
}

// r[impl kiln.n0.iroh15.qlog]
pub async fn bind_endpoint_with_qlog(
    profile: &IrohObservationProfile,
    secret_key: SecretKey,
    qlog: Option<&BoundedQlogCapture>,
) -> ObserveResult<Endpoint> {
    profile.admit()?;
    let relays: Vec<RelayUrl> = profile
        .endpoint
        .relay_urls
        .iter()
        .map(|url| {
            url.parse()
                .map_err(|_| ObserveError::new("invalid_relay", "relay URL is malformed"))
        })
        .collect::<Result<_, _>>()?;
    let relay_mode = if relays.is_empty() {
        RelayMode::Disabled
    } else {
        RelayMode::Custom(RelayMap::from_iter(relays))
    };
    let frame_window_bytes = profile
        .endpoint
        .max_frame_bytes
        .checked_add(4)
        .ok_or_else(|| {
            ObserveError::new(
                "invalid_iroh_bounds",
                "Iroh frame window cannot be represented",
            )
        })?;
    let stream_count = profile.endpoint.max_connections.max(1);
    let total_window_bytes = frame_window_bytes
        .checked_mul(stream_count)
        .ok_or_else(|| {
            ObserveError::new(
                "invalid_iroh_bounds",
                "Iroh connection window cannot be represented",
            )
        })?;
    let stream_window = VarInt::from_u64(frame_window_bytes).map_err(|_| {
        ObserveError::new(
            "invalid_iroh_bounds",
            "Iroh frame window cannot be represented",
        )
    })?;
    let connection_window = VarInt::from_u64(total_window_bytes).map_err(|_| {
        ObserveError::new(
            "invalid_iroh_bounds",
            "Iroh connection window cannot be represented",
        )
    })?;
    let max_bidi = VarInt::from_u64(stream_count).map_err(|_| {
        ObserveError::new(
            "invalid_iroh_bounds",
            "Iroh stream concurrency cannot be represented",
        )
    })?;
    let mut quic_builder = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(max_bidi)
        .max_concurrent_uni_streams(DISABLED_STREAMS.into())
        .stream_receive_window(stream_window)
        .receive_window(connection_window)
        .send_window(total_window_bytes)
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(deadline(profile).try_into().map_err(|_| {
            ObserveError::new("invalid_deadline", "Iroh deadline is invalid")
        })?));
    if let Some(capture) = qlog {
        quic_builder = quic_builder.qlog_factory(Arc::new(capture.factory()));
    }
    let quic = quic_builder.build();
    // The minimal preset installs only the ring crypto provider: no address
    // lookup service and no relay unless the profile names one.
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key)
        .relay_mode(relay_mode)
        .transport_config(quic)
        .alpns(vec![IROH_OBSERVATION_ALPN.to_vec()])
        .clear_ip_transports();
    // The configured address is required; the supplemental loopback of the
    // other family is optional, so an IPv4-only host still binds.
    let optional = |prefix: u8| {
        BindOpts::default()
            .set_is_required(false)
            .set_is_default_route(false)
            .set_prefix_len(prefix)
    };
    let builder = match profile.endpoint.bind_address {
        SocketAddr::V4(address) => builder.bind_addr(address).and_then(|builder| {
            builder.bind_addr_with_opts(
                SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0),
                optional(128),
            )
        }),
        SocketAddr::V6(address) => builder.bind_addr(address).and_then(|builder| {
            builder.bind_addr_with_opts(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), optional(32))
        }),
    }
    .map_err(|_| ObserveError::new("iroh_transport", "Iroh endpoint could not bind"))?;
    timeout(deadline(profile), builder.bind())
        .await
        .map_err(|_| ObserveError::new("iroh_deadline", "Iroh endpoint bind deadline expired"))?
        .map_err(|_| ObserveError::new("iroh_transport", "Iroh endpoint could not bind"))
}

#[must_use]
pub fn remote_address(endpoint: &Endpoint) -> EndpointAddr {
    let mut address = EndpointAddr::new(endpoint.id());
    if let Some(socket) = endpoint.bound_sockets().first() {
        address = address.with_ip_addr(*socket);
    }
    address
}

struct ObserveProtocolHandler {
    profile: Arc<IrohObservationProfile>,
    source: Arc<dyn ObservationSource>,
    concurrency: Arc<Semaphore>,
}

impl std::fmt::Debug for ObserveProtocolHandler {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ObserveProtocolHandler")
            .field("profile_id", &self.profile.profile_id)
            .finish()
    }
}

impl ProtocolHandler for ObserveProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if self.profile.admit_peer(connection.remote_id()).is_err() {
            connection.close(DENIED_CLOSE_CODE.into(), DENIED_CLOSE_REASON);
            return Err(AcceptError::from_err(ObserveError::new(
                "iroh_peer_denied",
                "Iroh observation peer is denied",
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
                    let profile = Arc::clone(&self.profile);
                    let source = Arc::clone(&self.source);
                    tasks.spawn(async move {
                        let outcome = timeout(deadline(&profile), async {
                            let body = read_frame(&mut recv, &profile).await?;
                            require_end(&mut recv).await?;
                            let request = decode_request(&body, max_frame(&profile))?;
                            let response = observe(&profile, source.as_ref(), &request.request);
                            let response_body = encode_response(&response, max_frame(&profile))?;
                            write_frame(&mut send, &response_body, &profile).await?;
                            send.finish().map_err(|_| {
                                ObserveError::new(
                                    "iroh_transport",
                                    "Iroh response stream could not finish",
                                )
                            })?;
                            Ok::<(), ObserveError>(())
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

// r[impl kiln.observe.iroh.peer]
// r[impl kiln.n0.iroh15.router_access] r[impl kiln.n0.iroh15.router_access.denied]
pub async fn serve(
    endpoint: Endpoint,
    profile: IrohObservationProfile,
    source: Arc<dyn ObservationSource>,
    shutdown: impl Future<Output = ()>,
) -> ObserveResult<()> {
    profile.admit()?;
    let profile = Arc::new(profile);
    let concurrency = Arc::new(Semaphore::new(
        usize::try_from(profile.endpoint.max_connections.max(1)).unwrap_or(1),
    ));
    let handler = ObserveProtocolHandler {
        profile: Arc::clone(&profile),
        source,
        concurrency,
    };
    let limiter = Arc::clone(&profile);
    let router = Router::builder(endpoint)
        .accept(
            IROH_OBSERVATION_ALPN,
            AccessLimit::new(handler, move |peer| limiter.admit_peer(peer).is_ok()),
        )
        .spawn();
    shutdown.await;
    router
        .shutdown()
        .await
        .map_err(|_| ObserveError::new("iroh_task", "Iroh observation router shutdown failed"))
}

fn observe(
    profile: &IrohObservationProfile,
    source: &dyn ObservationSource,
    request: &ObservationRequest,
) -> IrohObserveResponse {
    let snapshot = source.snapshot();
    if request.state_revision != snapshot.state.revision {
        return IrohObserveResponse::error(
            "unknown_state_revision",
            "requested state revision does not match admitted state",
        );
    }
    if let Err(error) = admit_target(&request.view, &snapshot) {
        return IrohObserveResponse::error(error.code, &error.message);
    }
    let window = match observation_window(&request.view, &snapshot) {
        Ok(window) => window,
        Err(error) => return IrohObserveResponse::error(error.code, &error.message),
    };
    match project_observation(&profile.core, &snapshot.state, request, &window) {
        Ok(view) => match IrohObserveResponse::ok(view) {
            Ok(response) => response,
            Err(error) => IrohObserveResponse::error(error.code, &error.message),
        },
        Err(error) => IrohObserveResponse::error(
            error.code.as_str(),
            "observation projection could not be completed",
        ),
    }
}

fn admit_target(view: &ViewRequest, snapshot: &ObservationSnapshot) -> Result<(), ObserveError> {
    match view {
        ViewRequest::RunList {
            after: Some(after), ..
        } => {
            if snapshot.state.runs.contains_key(after) {
                Ok(())
            } else {
                Err(ObserveError::new(
                    "unknown_target",
                    "run cursor is not in the admitted state",
                ))
            }
        }
        ViewRequest::RunDetail { run_id } => {
            if snapshot.state.runs.contains_key(run_id) {
                Ok(())
            } else {
                Err(ObserveError::new(
                    "unknown_target",
                    "run is not in the admitted state",
                ))
            }
        }
        ViewRequest::AttemptDetail { attempt_id } => {
            if snapshot.state.attempts.contains_key(attempt_id) {
                Ok(())
            } else {
                Err(ObserveError::new(
                    "unknown_target",
                    "attempt is not in the admitted state",
                ))
            }
        }
        ViewRequest::LogRange { stream_id, .. } => {
            if snapshot
                .log
                .as_ref()
                .is_some_and(|log| log.meta.stream_id == *stream_id)
            {
                Ok(())
            } else {
                Err(ObserveError::new(
                    "unknown_target",
                    "log stream is not in the admitted window",
                ))
            }
        }
        // r[impl kiln.observe.review.parity]
        ViewRequest::ReviewFriction | ViewRequest::SuggestionAnchors { .. } => {
            if snapshot.review.is_some() {
                Ok(())
            } else {
                Err(missing_review_window())
            }
        }
        ViewRequest::RunList { after: None, .. }
        | ViewRequest::StateSummary
        | ViewRequest::EventTail { .. } => Ok(()),
    }
}

fn observation_window(
    view: &ViewRequest,
    snapshot: &ObservationSnapshot,
) -> Result<ObservationWindow, ObserveError> {
    match view {
        ViewRequest::EventTail { .. } => snapshot
            .events
            .as_ref()
            .map(|events| ObservationWindow::events(events.records.clone()))
            .ok_or_else(|| {
                ObserveError::new("missing_event_window", "event window is unavailable")
            }),
        ViewRequest::LogRange { .. } => snapshot
            .log
            .as_ref()
            .map(|log| ObservationWindow::log(log.meta.clone(), log.retained_bytes.clone()))
            .ok_or_else(|| ObserveError::new("unknown_target", "log stream is unavailable")),
        ViewRequest::ReviewFriction | ViewRequest::SuggestionAnchors { .. } => snapshot
            .review
            .as_ref()
            .map(|review| ObservationWindow::review(review.clone()))
            .ok_or_else(missing_review_window),
        _ => Ok(ObservationWindow::empty()),
    }
}

fn missing_review_window() -> ObserveError {
    ObserveError::new(
        "unknown_target",
        "review window is not in the admitted snapshot",
    )
}

// r[impl kiln.observe.iroh.serve.scenario.target]
// r[impl kiln.observe.iroh.serve.scenario.transport_failure]
pub async fn client_exchange(
    endpoint: &Endpoint,
    remote: EndpointAddr,
    profile: &IrohObservationProfile,
    request: &ObservationRequest,
) -> ObserveResult<IrohObserveResponse> {
    profile.admit()?;
    profile.admit_peer(remote.id)?;
    let body = encode_request(
        &IrohObserveRequest {
            schema: String::from(crate::wire::REQUEST_SCHEMA),
            request: request.clone(),
        },
        max_frame(profile),
    )?;
    timeout(deadline(profile), async {
        let connection = ClosingConnection(
            endpoint
                .connect(remote.clone(), IROH_OBSERVATION_ALPN)
                .await
                .map_err(|_| {
                    ObserveError::new("iroh_transport", "Iroh observation connection failed")
                })?,
        );
        profile.admit_peer(connection.0.remote_id())?;
        let (mut send, mut recv) = connection
            .0
            .open_bi()
            .await
            .map_err(|_| ObserveError::new("iroh_transport", "Iroh request stream failed"))?;
        write_frame(&mut send, &body, profile).await?;
        send.finish().map_err(|_| {
            ObserveError::new("iroh_transport", "Iroh request stream could not finish")
        })?;
        let response_body = read_frame(&mut recv, profile).await?;
        require_end(&mut recv).await?;
        decode_response(&response_body, max_frame(profile))
    })
    .await
    .map_err(|_| ObserveError::new("iroh_deadline", "Iroh observation deadline expired"))?
}

fn deadline(profile: &IrohObservationProfile) -> Duration {
    Duration::from_millis(profile.endpoint.request_timeout_milliseconds)
}

fn max_frame(profile: &IrohObservationProfile) -> usize {
    usize::try_from(profile.endpoint.max_frame_bytes).unwrap_or(usize::MAX)
}

async fn read_frame(
    reader: &mut (impl AsyncRead + Unpin),
    profile: &IrohObservationProfile,
) -> ObserveResult<Vec<u8>> {
    let length =
        reader.read_u32().await.map_err(|_| {
            ObserveError::new("iroh_transport", "Iroh frame length could not be read")
        })? as usize;
    if length == 0 || length > max_frame(profile) {
        return Err(ObserveError::new(
            "iroh_frame_bound",
            "Iroh frame length is outside its bound",
        ));
    }
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|_| ObserveError::new("iroh_transport", "Iroh frame body could not be read"))?;
    Ok(body)
}

async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    body: &[u8],
    profile: &IrohObservationProfile,
) -> ObserveResult<()> {
    if body.is_empty() || body.len() > max_frame(profile) {
        return Err(ObserveError::new(
            "iroh_frame_bound",
            "Iroh frame body is outside its bound",
        ));
    }
    let length = u32::try_from(body.len())
        .map_err(|_| ObserveError::new("iroh_frame_bound", "Iroh frame length is invalid"))?;
    writer.write_u32(length).await.map_err(|_| {
        ObserveError::new("iroh_transport", "Iroh frame length could not be written")
    })?;
    writer
        .write_all(body)
        .await
        .map_err(|_| ObserveError::new("iroh_transport", "Iroh frame body could not be written"))
}

async fn require_end(reader: &mut (impl AsyncRead + Unpin)) -> ObserveResult<()> {
    let mut extra = [0_u8];
    match reader.read(&mut extra).await {
        Ok(0) => Ok(()),
        _ => Err(ObserveError::new(
            "iroh_frame_trailing",
            "Iroh frame has trailing bytes",
        )),
    }
}

struct ClosingConnection(Connection);

impl Drop for ClosingConnection {
    fn drop(&mut self) {
        self.0
            .close(CONNECTION_CLOSE_CODE.into(), CONNECTION_CLOSE_REASON);
    }
}
