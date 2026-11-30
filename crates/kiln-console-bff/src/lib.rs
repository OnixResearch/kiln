//! Thin Backend-for-Frontend (BFF) shell for the Kiln Factory Console.
//!
//! Routes authenticated JSON projections, `/v1/watch` and `/api/events` SSE
//! delta streams over `kiln-http-shell` (`tokio` + `hyper` + `WatchHub`), and
//! delegates domain operations through [`ReviewServicePort`],
//! [`CairnServicePort`], and [`FleetWatchPort`] without duplicating CI,
//! review, or campaign admission state machines.

#![forbid(unsafe_code)]

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use kiln_http_shell::async_server::{
    AsyncHttpLimits, AsyncHttpResponse, AsyncServerHandle, SseStreamHandle, serve_async,
};
use kiln_http_shell::watch_hub::{WatchHub, WatchItem, WatchTryRecvError};
use kiln_http_shell::{HttpRequest, HttpResponse};
use kiln_review_service::support::{ApiResponse, Role, query};
use kiln_ui_core::fleet_snapshot::{WatchBatch, WatchDelta};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// Maximum query string bytes accepted by the BFF router.
pub const MAX_QUERY_BYTES: usize = 2_048;
/// Maximum buffered SSE frames queued per live client before backpressure closes.
pub const SSE_CHANNEL_CAPACITY: usize = 64;
/// Maximum replay deltas sent when catching up a `/v1/watch` SSE client.
pub const MAX_WATCH_REPLAY_DELTAS: usize = 512;

/// Typed error returned by BFF service ports and authentication checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BffError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl BffError {
    #[must_use]
    pub fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(401, "unauthorized", message)
    }

    #[must_use]
    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(403, code, message)
    }

    #[must_use]
    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(400, code, message)
    }

    #[must_use]
    pub fn gone(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(410, code, message)
    }

    #[must_use]
    pub fn into_http_response(self) -> HttpResponse {
        HttpResponse::error(self.status, &self.code, self.message)
    }
}

impl fmt::Display for BffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.status, self.code, self.message)
    }
}

impl std::error::Error for BffError {}

/// Authenticated console caller identity resolved from a request header.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthPrincipal {
    pub id: String,
    pub role: Role,
}

/// Port verifying incoming request credentials without leaking token bytes.
pub trait AuthVerifier: Send + Sync {
    fn authenticate(&self, authorization: Option<&str>) -> Result<AuthPrincipal, BffError>;
}

/// Constant-time slice comparison for fixed-format bearer tokens.
#[must_use]
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// Simple static bearer-token verifier for embedded BFF deployments and tests.
#[derive(Clone)]
pub struct StaticTokenAuth {
    operator_token: String,
    viewer_token: Option<String>,
    worker_token: Option<String>,
}

impl fmt::Debug for StaticTokenAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticTokenAuth")
            .field("has_viewer", &self.viewer_token.is_some())
            .field("has_worker", &self.worker_token.is_some())
            .finish_non_exhaustive()
    }
}

impl StaticTokenAuth {
    #[must_use]
    pub fn new(
        operator_token: impl Into<String>,
        viewer_token: Option<String>,
        worker_token: Option<String>,
    ) -> Self {
        Self {
            operator_token: operator_token.into(),
            viewer_token,
            worker_token,
        }
    }
}

impl AuthVerifier for StaticTokenAuth {
    fn authenticate(&self, authorization: Option<&str>) -> Result<AuthPrincipal, BffError> {
        let header = authorization
            .ok_or_else(|| BffError::unauthorized("missing authorization header"))?;
        let token = header
            .strip_prefix("Bearer ")
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| BffError::unauthorized("malformed bearer authorization"))?;

        if constant_time_eq(token.as_bytes(), self.operator_token.as_bytes()) {
            return Ok(AuthPrincipal {
                id: "local:operator".into(),
                role: Role::Operator,
            });
        }
        if let Some(viewer) = &self.viewer_token
            && constant_time_eq(token.as_bytes(), viewer.as_bytes())
        {
            return Ok(AuthPrincipal {
                id: "local:viewer".into(),
                role: Role::Viewer,
            });
        }
        if let Some(worker) = &self.worker_token
            && constant_time_eq(token.as_bytes(), worker.as_bytes())
        {
            return Ok(AuthPrincipal {
                id: "local:worker".into(),
                role: Role::Worker,
            });
        }
        Err(BffError::unauthorized("invalid bearer token"))
    }
}

/// One watch delta or heartbeat frame fanned out over SSE.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WatchEventFrame {
    pub event: String,
    pub rv: u64,
    pub payload: WatchDelta,
}

impl WatchEventFrame {
    #[must_use]
    pub fn from_delta(delta: WatchDelta) -> Self {
        Self {
            event: "delta".into(),
            rv: delta.rv,
            payload: delta,
        }
    }
}

/// Domain service port backing code review and Patchgate receipt routes.
pub trait ReviewServicePort: Send + Sync {
    fn review_request(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: Role,
        principal: &str,
        now_ms: i64,
    ) -> ApiResponse;

    fn receipts_request(&self, method: &str, target: &str, body: &[u8], role: Role)
    -> ApiResponse;
}

/// Domain service port backing Cairn workspace, authoring, and work/board routes.
pub trait CairnServicePort: Send + Sync {
    fn cairn_workspace_request(&self, method: &str, target: &str, role: Role) -> ApiResponse;

    fn cairn_authoring_request(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: Role,
    ) -> ApiResponse;

    fn work_request(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: Role,
        principal: &str,
    ) -> ApiResponse;
}

/// Domain watch port backing `/v1/snapshot`, `/v1/watch`, and `/api/events`.
pub trait FleetWatchPort: Send + Sync {
    fn snapshot_json(&self) -> Result<Value, BffError>;
    fn watch_since(&self, since_rv: u64) -> Result<WatchBatch, BffError>;
    fn hub(&self) -> &WatchHub<WatchEventFrame>;
}

/// Wired BFF router holding shared service ports and the authentication verifier.
pub struct ConsoleBff {
    auth: Arc<dyn AuthVerifier>,
    review: Arc<dyn ReviewServicePort>,
    cairn: Arc<dyn CairnServicePort>,
    fleet: Arc<dyn FleetWatchPort>,
}

impl fmt::Debug for ConsoleBff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleBff").finish_non_exhaustive()
    }
}

impl ConsoleBff {
    #[must_use]
    pub fn new(
        auth: Arc<dyn AuthVerifier>,
        review: Arc<dyn ReviewServicePort>,
        cairn: Arc<dyn CairnServicePort>,
        fleet: Arc<dyn FleetWatchPort>,
    ) -> Self {
        Self {
            auth,
            review,
            cairn,
            fleet,
        }
    }

    /// Handle one bounded HTTP request, returning either a buffered JSON/text
    /// response or a streaming SSE response backed by [`WatchHub`].
    pub async fn handle_request(&self, request: HttpRequest) -> AsyncHttpResponse {
        if request.path == "/healthz" {
            if request.method != "GET" {
                return HttpResponse::error(405, "method_not_allowed", "GET required for /healthz")
                    .into();
            }
            return HttpResponse::json(200, json!({"ok": true})).into();
        }

        let principal = match self.auth.authenticate(request.authorization.as_deref()) {
            Ok(principal) => principal,
            Err(err) => return err.into_http_response().into(),
        };

        let target = match &request.query {
            Some(raw) => {
                if raw.len() > MAX_QUERY_BYTES {
                    return HttpResponse::error(400, "query_too_large", "query exceeds bound")
                        .into();
                }
                format!("{}?{}", request.path, raw)
            }
            None => request.path.clone(),
        };

        if request.path == "/v1/snapshot" {
            if principal.role == Role::Worker {
                return HttpResponse::error(
                    403,
                    "snapshot_forbidden",
                    "worker role cannot read console snapshots",
                )
                .into();
            }
            if request.method != "GET" {
                return HttpResponse::error(405, "method_not_allowed", "GET required").into();
            }
            return match self.fleet.snapshot_json() {
                Ok(snapshot) => HttpResponse::json(200, snapshot).into(),
                Err(err) => err.into_http_response().into(),
            };
        }

        if request.path == "/api/events" {
            if principal.role == Role::Worker {
                return HttpResponse::error(
                    403,
                    "events_forbidden",
                    "worker role cannot subscribe to console events",
                )
                .into();
            }
            if request.method != "GET" {
                return HttpResponse::error(405, "method_not_allowed", "GET required").into();
            }
            return self.stream_watch(None).await;
        }

        if request.path == "/v1/watch" {
            if principal.role == Role::Worker {
                return HttpResponse::error(
                    403,
                    "watch_forbidden",
                    "worker role cannot watch console deltas",
                )
                .into();
            }
            if request.method != "GET" {
                return HttpResponse::error(405, "method_not_allowed", "GET required").into();
            }
            return self.handle_watch(&target).await;
        }

        if request.path == "/api/code-review" || request.path.starts_with("/api/code-review/") {
            let now_ms = current_unix_ms();
            let response = self.review.review_request(
                &request.method,
                &target,
                &request.body,
                principal.role,
                &principal.id,
                now_ms,
            );
            return api_to_http_response(response).into();
        }

        if request.path == "/api/reviews" || request.path.starts_with("/api/reviews/") {
            let response = self.review.receipts_request(
                &request.method,
                &target,
                &request.body,
                principal.role,
            );
            return api_to_http_response(response).into();
        }

        if request.path.starts_with("/api/implementation/cairn/authoring") {
            let response = self.cairn.cairn_authoring_request(
                &request.method,
                &target,
                &request.body,
                principal.role,
            );
            return api_to_http_response(response).into();
        }

        if request.path.starts_with("/api/implementation/cairn") {
            let response =
                self.cairn
                    .cairn_workspace_request(&request.method, &target, principal.role);
            return api_to_http_response(response).into();
        }

        if request.path == "/api/work" || request.path.starts_with("/api/work/") {
            let response = self.cairn.work_request(
                &request.method,
                &target,
                &request.body,
                principal.role,
                &principal.id,
            );
            return api_to_http_response(response).into();
        }

        HttpResponse::error(404, "route_not_found", "requested BFF route does not exist").into()
    }

    async fn handle_watch(&self, target: &str) -> AsyncHttpResponse {
        let Ok((_, params)) = query(target) else {
            return HttpResponse::error(400, "watch_query_invalid", "malformed watch query").into();
        };
        if params
            .keys()
            .any(|k| !matches!(*k, "since" | "stream" | "format"))
        {
            return HttpResponse::error(400, "watch_query_invalid", "unsupported watch parameter")
                .into();
        }
        let since_rv = match params.get("since") {
            None => 0,
            Some(raw) => match raw.parse::<u64>() {
                Ok(rv) => rv,
                Err(_) => {
                    return HttpResponse::error(
                        400,
                        "watch_since_invalid",
                        "since must be an unsigned integer resource version",
                    )
                    .into();
                }
            },
        };
        let wants_sse = params.get("stream").copied() == Some("sse")
            || params.get("format").copied() == Some("sse");
        if wants_sse {
            return self.stream_watch(Some(since_rv)).await;
        }
        match self.fleet.watch_since(since_rv) {
            Ok(batch) if batch.resync_required => HttpResponse::error(
                410,
                "watch_resync_required",
                "requested since resource version is stale; fetch /v1/snapshot",
            )
            .into(),
            Ok(batch) => match serde_json::to_value(&batch) {
                Ok(value) => HttpResponse::json(200, value).into(),
                Err(_) => {
                    HttpResponse::error(500, "watch_encode_failed", "failed to encode watch batch")
                        .into()
                }
            },
            Err(err) => err.into_http_response().into(),
        }
    }

    async fn stream_watch(&self, since_rv: Option<u64>) -> AsyncHttpResponse {
        let replay = if let Some(since) = since_rv {
            match self.fleet.watch_since(since) {
                Ok(batch) if batch.resync_required => {
                    return HttpResponse::error(
                        410,
                        "watch_resync_required",
                        "requested since resource version is stale; fetch /v1/snapshot",
                    )
                    .into();
                }
                Ok(batch) => batch
                    .events
                    .into_iter()
                    .take(MAX_WATCH_REPLAY_DELTAS)
                    .map(WatchEventFrame::from_delta)
                    .collect::<Vec<_>>(),
                Err(err) => return err.into_http_response().into(),
            }
        } else {
            Vec::new()
        };

        let mut subscription = match self.fleet.hub().subscribe_with_replay(replay) {
            Ok(subscription) => subscription,
            Err(err) => return err.into_http_response().into(),
        };

        let (sender, handle) = SseStreamHandle::channel(SSE_CHANNEL_CAPACITY);
        tokio::spawn(async move {
            let ready_payload = json!({
                "stream": "watch",
                "since_rv": since_rv,
            })
            .to_string();
            if sender.send_event(Some("ready"), &ready_payload).await.is_err() {
                return;
            }
            loop {
                match subscription.try_recv() {
                    Ok(WatchItem::Event(frame)) => {
                        let Ok(payload) = serde_json::to_string(&frame) else {
                            break;
                        };
                        if sender
                            .send_event(Some(frame.event.as_str()), &payload)
                            .await
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    Ok(WatchItem::ResyncRequired { lagged_count }) => {
                        let payload = json!({
                            "resync_required": true,
                            "lagged_count": lagged_count,
                        })
                        .to_string();
                        let _ = sender.send_event(Some("resync_required"), &payload).await;
                        break;
                    }
                    Err(WatchTryRecvError::Closed) => break,
                    Err(WatchTryRecvError::Empty) => {}
                }

                match subscription.recv().await {
                    Some(WatchItem::Event(frame)) => {
                        let Ok(payload) = serde_json::to_string(&frame) else {
                            break;
                        };
                        if sender
                            .send_event(Some(frame.event.as_str()), &payload)
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(WatchItem::ResyncRequired { lagged_count }) => {
                        let payload = json!({
                            "resync_required": true,
                            "lagged_count": lagged_count,
                        })
                        .to_string();
                        let _ = sender.send_event(Some("resync_required"), &payload).await;
                        break;
                    }
                    None => break,
                }
            }
        });

        handle.into()
    }
}

/// Start serving [`ConsoleBff`] over `kiln-http-shell` async HTTP/1.1 + HTTP/2.
///
/// # Errors
/// Returns an I/O error if binding `bind_addr` or starting the async listener fails.
pub async fn serve_bff(
    bind_addr: SocketAddr,
    bff: Arc<ConsoleBff>,
    limits: AsyncHttpLimits,
) -> std::io::Result<AsyncServerHandle> {
    let listener = TcpListener::bind(bind_addr).await?;
    serve_async(listener, limits, move |request, _peer| {
        let bff = Arc::clone(&bff);
        async move { bff.handle_request(request).await }
    })
    .await
}

fn api_to_http_response(response: ApiResponse) -> HttpResponse {
    if response.content_type == "application/json"
        && let Ok(value) = serde_json::from_slice::<Value>(&response.body)
    {
        return HttpResponse::json(response.status, value);
    }
    let text = String::from_utf8_lossy(&response.body).into_owned();
    if response.content_type.starts_with("text/html") {
        HttpResponse::html(response.status, text)
    } else {
        HttpResponse::text(response.status, text)
    }
}

fn current_unix_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    i64::try_from(millis).unwrap_or(i64::MAX)
}
