use kiln_adapter_lattice::{LatticeAdapter, UnixWorkflowExchange};
use kiln_forge_shell::server_runtime::{ServerSchema, WebhookHeaderMode, WebhookRequest};
use kiln_provider_api::PortResult;

use crate::events::{DeliveryHeaders, admit_event};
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

// r[impl kiln.gitea.shell]
kiln_forge_shell::define_forge_server_entrypoints!(
    schema: SERVER_SCHEMA,
    config: GiteaConfig,
    admitted: AdmittedGiteaConfig,
    service: GiteaService,
    status_port: StatusPort,
    store: SqliteStore,
    store_limits: StoreLimits,
    resolved_secret: ResolvedSecret,
    resolve_secret: resolve_secret,
    signal_code: "gitea_signal",
    signal_message: "Gitea shutdown signal registration failed",
    secret_purpose: "authenticate Kiln Gitea webhook deliveries",
    runtime: runtime,
    dispatch_delivery: dispatch_delivery,
);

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
