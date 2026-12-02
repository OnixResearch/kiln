use hmac::Mac as _;
use std::os::unix::fs::PermissionsExt as _;

const SECRET: &[u8] = b"private-monorepo-test-secret";

pub fn write_secret(root: &std::path::Path) -> crate::support::TestResult<std::path::PathBuf> {
    let secret = root.join("github.secret");
    std::fs::write(&secret, SECRET).map_err(crate::support::err)?;
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600))
        .map_err(crate::support::err)?;
    Ok(secret)
}

pub fn sign_headers(
    delivery: &str,
    event: &str,
    body: &[u8],
) -> crate::support::TestResult<kiln_adapter_github::events::DeliveryHeaders> {
    let mut mac =
        hmac::Hmac::<sha2::Sha256>::new_from_slice(SECRET).map_err(crate::support::err)?;
    mac.update(body);
    let signature: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(kiln_adapter_github::events::DeliveryHeaders {
        delivery: delivery.into(),
        event: event.into(),
        signature: format!("sha256={signature}"),
    })
}

pub fn enroll_project(
    engine: &mut kiln_web_service::engine::Engine,
    id: &str,
) -> crate::support::TestResult {
    let response = crate::support::client::call(
        engine,
        "POST",
        "/api/projects",
        serde_json::json!({"project_id": id, "request_id": format!("enroll-{id}")}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200);
    Ok(())
}

pub fn automation_sources(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<Vec<serde_json::Value>> {
    let response = crate::support::client::get(
        engine,
        "/api/automation",
        kiln_web_service::engine::Role::Operator,
    )?;
    let view = crate::support::client::value(&response)?;
    crate::support::client::field(&view, "sources")?
        .as_array()
        .cloned()
        .ok_or_else(|| "sources missing".to_owned())
}

pub fn latest_source<'a>(
    sources: &'a [serde_json::Value],
    project_id: &str,
) -> crate::support::TestResult<&'a serde_json::Value> {
    sources
        .iter()
        .find(|source| {
            source.get("project_id").and_then(serde_json::Value::as_str) == Some(project_id)
        })
        .ok_or_else(|| format!("latest source for {project_id} missing"))
}

pub fn run_view(
    engine: &mut kiln_web_service::engine::Engine,
    id: &str,
) -> crate::support::TestResult<serde_json::Value> {
    let response = crate::support::client::get(
        engine,
        &format!("/api/runs/{id}"),
        kiln_web_service::engine::Role::Operator,
    )?;
    crate::support::client::value(&response)
}

pub(crate) fn dispatch_count(
    backends: &super::super::helpers::BackendMap,
    id: &str,
) -> crate::support::TestResult<usize> {
    let backend = backends
        .get(id)
        .ok_or_else(|| format!("backend {id} missing"))?;
    Ok(backend.lock().dispatches)
}

pub fn decision_reasons(
    source: &serde_json::Value,
    project: &str,
) -> crate::support::TestResult<serde_json::Value> {
    source
        .pointer("/affected/decisions")
        .and_then(serde_json::Value::as_array)
        .and_then(|decisions| {
            decisions
                .iter()
                .find(|item| item.get("project_id") == Some(&serde_json::json!(project)))
        })
        .cloned()
        .ok_or_else(|| format!("decision for {project} missing"))
}
