use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use kiln_adapter_lattice::{LatticeAdapter, UnixWorkflowExchange};
use kiln_forge_shell::server_runtime::{
    ServeContext, ServerSchema, WebhookHeaderMode, WebhookRequest, WebhookServerConfig,
    bind_listener, run_server,
};
use kiln_forge_shell::service_runtime::wall_clock_ms;
use kiln_provider_api::PortResult;

use crate::events::{DeliveryHeaders, admit_event};
use crate::profile::{AdmittedGithubConfig, GithubConfig};
use crate::replay::{SqliteStore, StoreLimits};
use crate::secret::{ResolvedSecret, resolve_secret};
use crate::service::{GithubService, plan_event};
use crate::status::{GithubStatusClient, StatusPort};
use crate::{domain, infrastructure};

const SERVER_SCHEMA: ServerSchema = kiln_forge_shell::server_schema!(
    prefix: "github",
    display_name: "GitHub",
    header_mode: WebhookHeaderMode::GithubStrict,
);

fn webhook_config(config: &GithubConfig) -> WebhookServerConfig {
    WebhookServerConfig {
        listen_address: config.listen_address,
        webhook_path: config.webhook_path.clone(),
        maximum_header_bytes: config.maximum_header_bytes,
        maximum_body_bytes: config.maximum_body_bytes,
        read_timeout_ms: config.read_timeout_ms,
        write_timeout_ms: config.write_timeout_ms,
        maximum_connections: config.maximum_connections,
        worker_poll_interval_ms: config.worker_poll_interval_ms,
    }
}

pub fn open_store(admitted: &AdmittedGithubConfig) -> PortResult<SqliteStore> {
    SqliteStore::open(
        &admitted.config.replay_database_path,
        admitted.identity.clone(),
        StoreLimits {
            maximum_runs: admitted.config.maximum_run_records,
            maximum_deliveries: admitted.config.maximum_delivery_records,
            maximum_record_bytes: admitted.config.maximum_record_bytes,
        },
    )
}

pub fn runtime(
    admitted: &AdmittedGithubConfig,
) -> PortResult<GithubService<LatticeAdapter<UnixWorkflowExchange>, GithubStatusClient>> {
    let token = resolve_secret(
        &admitted.config.status_secret,
        "publish exact Kiln GitHub CI status",
    )?;
    let status = status_client(admitted, token)?;
    let transport = UnixWorkflowExchange::new(
        admitted.config.workflow.socket_path.clone(),
        admitted.transport.clone(),
        admitted.lattice.contract.clone(),
        admitted.config.maximum_run_records,
    )?;
    let workflow = LatticeAdapter::new(admitted.lattice.clone(), transport)?;
    Ok(GithubService::new(
        workflow,
        status,
        open_store(admitted)?,
        admitted.config.clone(),
    ))
}

// Test-only status transport selection. The feature is absent from deployed
// packages; production builds always use the fixed GitHub API endpoint.
#[cfg(feature = "protocol-fixtures")]
const FIXTURE_STATUS_ENDPOINT: &str = "KILN_GITHUB_FIXTURE_STATUS_ENDPOINT";

fn status_client(
    admitted: &AdmittedGithubConfig,
    token: ResolvedSecret,
) -> PortResult<GithubStatusClient> {
    #[cfg(feature = "protocol-fixtures")]
    if let Some(endpoint) = std::env::var_os(FIXTURE_STATUS_ENDPOINT) {
        let endpoint = endpoint.to_str().ok_or_else(|| {
            infrastructure(
                "github_fixture_endpoint",
                "Fixture status endpoint is not UTF-8",
            )
        })?;
        return GithubStatusClient::new_fixture(admitted.config.status.clone(), token, endpoint);
    }
    GithubStatusClient::new(admitted.config.status.clone(), token)
}

// r[impl kiln.github.shell]
pub fn serve(admitted: AdmittedGithubConfig) -> PortResult<()> {
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&stop)).map_err(|_| {
        infrastructure(
            "github_signal",
            "GitHub shutdown signal registration failed",
        )
    })?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&stop)).map_err(|_| {
        infrastructure(
            "github_signal",
            "GitHub shutdown signal registration failed",
        )
    })?;
    let webhook_secret = resolve_secret(
        &admitted.config.webhook_secret,
        "authenticate Kiln GitHub webhook deliveries",
    )?;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let service = runtime(&admitted)?;
    serve_with(admitted, webhook_secret, service, stop)
}

pub fn serve_with<W, P>(
    admitted: AdmittedGithubConfig,
    webhook_secret: ResolvedSecret,
    service: GithubService<W, P>,
    stop: Arc<AtomicBool>,
) -> PortResult<()>
where
    W: kiln_provider_api::WorkflowPort + Send + 'static,
    P: StatusPort + Send + 'static,
{
    let listener = bind_listener(&SERVER_SCHEMA, admitted.config.listen_address)?;
    serve_on(
        admitted,
        webhook_secret,
        service,
        stop,
        listener,
        Arc::new(AtomicUsize::new(0)),
    )
}

pub(crate) fn serve_on<W, P>(
    admitted: AdmittedGithubConfig,
    webhook_secret: ResolvedSecret,
    mut service: GithubService<W, P>,
    stop: Arc<AtomicBool>,
    listener: TcpListener,
    active: Arc<AtomicUsize>,
) -> PortResult<()>
where
    W: kiln_provider_api::WorkflowPort + Send + 'static,
    P: StatusPort + Send + 'static,
{
    let config = webhook_config(&admitted.config);
    let secret = webhook_secret.as_bytes();
    run_server(ServeContext {
        schema: SERVER_SCHEMA,
        config,
        stop,
        listener,
        active,
        tick_worker: move || service.tick().map(|_| ()),
        open_intake_store: || open_store(&admitted),
        handle_intake: |request: &WebhookRequest, store: &mut SqliteStore| {
            dispatch_delivery(&admitted, secret, request, store)
        },
    })
}

// r[impl kiln.github.authentication]
// r[impl kiln.github.shell]
fn dispatch_delivery(
    admitted: &AdmittedGithubConfig,
    secret: &[u8],
    request: &WebhookRequest,
    store: &mut SqliteStore,
) -> PortResult<serde_json::Value> {
    let headers = DeliveryHeaders {
        delivery: request.headers.delivery.clone(),
        event: request.headers.event.clone(),
        signature: request.headers.signature.clone(),
    };
    if let Some(queued) = store_queued_delivery(
        &admitted.config,
        &headers,
        request.body(),
        secret,
        wall_clock_ms(),
    )? {
        let mut response = serde_json::json!({
            "accepted": true,
            "duplicate": !queued.inserted
        });
        if let Some(map) = response.as_object_mut() {
            if queued.implementation {
                map.insert(
                    "implementation_queued".to_string(),
                    serde_json::Value::Bool(true),
                );
            }
            if queued.runbook_routing {
                map.insert(
                    "runbook_routing_queued".to_string(),
                    serde_json::Value::Bool(true),
                );
            }
        }
        return Ok(response);
    }
    match admit_event(
        &admitted.config.event_policy,
        &headers,
        request.body(),
        secret,
        admitted.config.maximum_body_bytes,
    )? {
        None => Ok(serde_json::json!({"accepted": true, "ignored": true})),
        Some(event) => {
            let record = plan_event(admitted, &event)?;
            let reserved = store.reserve(&event, record)?;
            Ok(serde_json::json!({
                "accepted": true,
                "run_identity": reserved.run_identity.as_str(),
                "duplicate": !reserved.inserted
            }))
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct QueuedDeliveryOutcome {
    pub implementation: bool,
    pub runbook_routing: bool,
    pub inserted: bool,
}

fn record_into_queue(
    queue_config: &crate::profile::ImplementationQueueConfig,
    headers: &DeliveryHeaders,
    body: &[u8],
    now_ms: u64,
) -> PortResult<bool> {
    let mut queue =
        kiln_implementer::DeliveryQueue::open(&queue_config.path, queue_config.maximum_deliveries)
            .map_err(|_| {
                infrastructure(
                    "github_implementation_queue",
                    "implementation delivery queue is unavailable",
                )
            })?;
    queue
        .record_checked(
            &headers.delivery,
            &headers.event,
            &headers.signature,
            body,
            now_ms,
        )
        .map_err(|error| match error {
            kiln_implementer::DeliveryQueueError::Conflict => domain(
                "github_delivery_conflict",
                "delivery_id",
                "GitHub delivery id reappeared with different event or payload bytes",
            ),
            kiln_implementer::DeliveryQueueError::Invalid(_) => domain(
                "github_event_headers",
                "headers",
                "GitHub delivery header or body exceeds queue bounds",
            ),
            kiln_implementer::DeliveryQueueError::Full
            | kiln_implementer::DeliveryQueueError::Storage(_) => {
                kiln_provider_api::PortFailure::Retryable(
                    kiln_provider_api::InfrastructureFailure {
                        code: "github_implementation_queue".to_string(),
                        message: "implementation delivery queue refused the delivery".to_string(),
                    },
                )
            }
        })
}

/// Route one authenticated webhook delivery into the configured separate
/// queues: `"issues"` goes to `implementation_queue` (if set) and
/// `runbook_routing_queue` (if set); `"issue_comment"` goes ONLY to
/// `runbook_routing_queue` (if set).
pub(crate) fn store_queued_delivery(
    config: &GithubConfig,
    headers: &DeliveryHeaders,
    body: &[u8],
    secret: &[u8],
    now_ms: u64,
) -> PortResult<Option<QueuedDeliveryOutcome>> {
    let want_impl = headers.event == "issues" && config.implementation_queue.is_some();
    let want_runbook = (headers.event == "issues" || headers.event == "issue_comment")
        && config.runbook_routing_queue.is_some();
    if !want_impl && !want_runbook {
        return Ok(None);
    }
    if !crate::events::valid_delivery(&headers.delivery)
        || !crate::events::valid_event_name(&headers.event)
    {
        return Err(domain(
            "github_event_headers",
            "headers",
            "GitHub delivery or event header is invalid",
        ));
    }
    crate::events::authenticate(&headers.signature, body, secret)?;
    let mut inserted = false;
    if want_impl && let Some(queue) = &config.implementation_queue {
        inserted |= record_into_queue(queue, headers, body, now_ms)?;
    }
    if want_runbook && let Some(queue) = &config.runbook_routing_queue {
        inserted |= record_into_queue(queue, headers, body, now_ms)?;
    }
    Ok(Some(QueuedDeliveryOutcome {
        implementation: want_impl,
        runbook_routing: want_runbook,
        inserted,
    }))
}

/// Store one authenticated `issues` or `issue_comment` delivery for a separate
/// implementation/runbook scheduler. `None` means the event was neither or no
/// queue is configured.
// r[impl kiln.implementation.delivery_queue]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn store_issue_delivery(
    config: &GithubConfig,
    headers: &DeliveryHeaders,
    body: &[u8],
    secret: &[u8],
    now_ms: u64,
) -> PortResult<Option<bool>> {
    Ok(store_queued_delivery(config, headers, body, secret, now_ms)?.map(|out| out.inserted))
}
