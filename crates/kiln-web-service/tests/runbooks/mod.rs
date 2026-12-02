pub mod cases;
pub mod port;
pub mod registry;
pub mod setup;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub fn principal(
    id: &str,
    role: kiln_web_service::engine::Role,
) -> kiln_web_service::access::Principal {
    kiln_web_service::access::Principal {
        id: id.into(),
        label: id.into(),
        role,
        agent: None,
    }
}

pub fn call_as(
    engine: &mut kiln_web_service::engine::Engine,
    method: &str,
    target: &str,
    body: serde_json::Value,
    actor: &kiln_web_service::access::Principal,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    let bytes = if body.is_null() {
        Vec::new()
    } else {
        serde_json::to_vec(&body)?
    };
    engine
        .api_as(method, target, &bytes, actor)
        .map_err(|error| format!("api_as: {error}").into())
}

pub fn json_body(
    response: &kiln_web_service::engine::ApiResponse,
) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&response.body)?)
}

pub fn ptr<'a>(value: &'a serde_json::Value, path: &str) -> TestResult<&'a serde_json::Value> {
    value
        .pointer(path)
        .ok_or_else(|| format!("missing JSON pointer {path} in {value}").into())
}

pub fn ptr_str(value: &serde_json::Value, path: &str) -> TestResult<String> {
    ptr(value, path)?
        .as_str()
        .map(std::borrow::ToOwned::to_owned)
        .ok_or_else(|| format!("JSON pointer {path} is not a string").into())
}

pub fn write_registry(
    path: &std::path::Path,
    registry: &kiln_web_service::runbooks::RunbookRegistry,
) -> TestResult {
    let bytes = serde_json::to_vec_pretty(registry)?;
    std::fs::write(path, bytes)?;
    Ok(())
}
