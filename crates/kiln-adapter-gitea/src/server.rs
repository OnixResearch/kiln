use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use kiln_adapter_lattice::{LatticeAdapter, UnixWorkflowExchange};
use kiln_forge_shell::server_runtime::{
    ServeContext, ServerSchema, WebhookHeaderMode, WebhookRequest, WebhookServerConfig,
    bind_listener, run_server,
};
use kiln_provider_api::PortResult;

use crate::events::{DeliveryHeaders, admit_event};
use crate::infrastructure;
use crate::profile::{AdmittedGiteaConfig, GiteaConfig};
use crate::replay::{SqliteStore, StoreLimits};
use crate::secret::{ResolvedSecret, resolve_secret};
use crate::service::{GiteaService, plan_event};
use crate::status::{GiteaStatusClient, StatusPort};

const SERVER_SCHEMA: ServerSchema = kiln_forge_shell::server_schema!(
    prefix: "gitea",
    display_name: "Gitea",
    header_mode: WebhookHeaderMode::GiteaAliases,
);

fn webhook_config(config: &GiteaConfig) -> WebhookServerConfig {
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

pub fn open_store(admitted: &AdmittedGiteaConfig) -> PortResult<SqliteStore> {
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
    admitted: &AdmittedGiteaConfig,
) -> PortResult<GiteaService<LatticeAdapter<UnixWorkflowExchange>, GiteaStatusClient>> {
    let token = resolve_secret(
        &admitted.config.status_secret,
        "publish exact Kiln Gitea CI status",
    )?;
    let status = status_client(admitted, token)?;
    let transport = UnixWorkflowExchange::new(
        admitted.config.workflow.socket_path.clone(),
        admitted.transport.clone(),
        admitted.lattice.contract.clone(),
        admitted.config.maximum_run_records,
    )?;
    let workflow = LatticeAdapter::new(admitted.lattice.clone(), transport)?;
    Ok(GiteaService::new(
        workflow,
        status,
        open_store(admitted)?,
        admitted.config.clone(),
    ))
}

// Test-only status transport selection. The feature is absent from deployed
// packages; production builds always use the fixed Gitea API endpoint.
#[cfg(feature = "protocol-fixtures")]
const FIXTURE_STATUS_ENDPOINT: &str = "KILN_GITEA_FIXTURE_STATUS_ENDPOINT";

fn status_client(
    admitted: &AdmittedGiteaConfig,
    token: ResolvedSecret,
) -> PortResult<GiteaStatusClient> {
    #[cfg(feature = "protocol-fixtures")]
    if let Some(endpoint) = std::env::var_os(FIXTURE_STATUS_ENDPOINT) {
        let endpoint = endpoint.to_str().ok_or_else(|| {
            infrastructure(
                "gitea_fixture_endpoint",
                "Fixture status endpoint is not UTF-8",
            )
        })?;
        return GiteaStatusClient::new_fixture(admitted.config.status.clone(), token, endpoint);
    }
    GiteaStatusClient::new(admitted.config.status.clone(), token)
}

// r[impl kiln.gitea.shell]
pub fn serve(admitted: AdmittedGiteaConfig) -> PortResult<()> {
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&stop))
        .map_err(|_| infrastructure("gitea_signal", "Gitea shutdown signal registration failed"))?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&stop))
        .map_err(|_| infrastructure("gitea_signal", "Gitea shutdown signal registration failed"))?;
    let webhook_secret = resolve_secret(
        &admitted.config.webhook_secret,
        "authenticate Kiln Gitea webhook deliveries",
    )?;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let service = runtime(&admitted)?;
    serve_with(admitted, webhook_secret, service, stop)
}

pub fn serve_with<W, P>(
    admitted: AdmittedGiteaConfig,
    webhook_secret: ResolvedSecret,
    service: GiteaService<W, P>,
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
    admitted: AdmittedGiteaConfig,
    webhook_secret: ResolvedSecret,
    mut service: GiteaService<W, P>,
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

// r[impl kiln.gitea.authentication]
// r[impl kiln.gitea.shell]
fn dispatch_delivery(
    admitted: &AdmittedGiteaConfig,
    secret: &[u8],
    request: &WebhookRequest,
    store: &mut SqliteStore,
) -> PortResult<serde_json::Value> {
    let headers = DeliveryHeaders {
        delivery: request.headers.delivery.clone(),
        event: request.headers.event.clone(),
        signature: request.headers.signature.clone(),
    };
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
