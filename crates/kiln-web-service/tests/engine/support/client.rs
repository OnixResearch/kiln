pub fn field<'a>(
    value: &'a serde_json::Value,
    name: &str,
) -> crate::support::TestResult<&'a serde_json::Value> {
    value
        .get(name)
        .ok_or_else(|| format!("fixture field {name} missing"))
}

pub fn str_field<'a>(
    value: &'a serde_json::Value,
    name: &str,
) -> crate::support::TestResult<&'a str> {
    field(value, name)?
        .as_str()
        .ok_or_else(|| format!("fixture field {name} is not a string"))
}

pub fn set(
    value: &mut serde_json::Value,
    name: &str,
    replacement: serde_json::Value,
) -> crate::support::TestResult {
    value
        .as_object_mut()
        .ok_or_else(|| "fixture object missing".to_owned())?
        .insert(name.to_owned(), replacement);
    Ok(())
}

pub fn call(
    engine: &mut kiln_web_service::engine::Engine,
    method: &str,
    path: &str,
    body: serde_json::Value,
    role: kiln_web_service::engine::Role,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    let encoded = serde_json::to_vec(&body).map_err(crate::support::err)?;
    engine
        .api(method, path, &encoded, role)
        .map_err(crate::support::err)
}

pub fn get(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    role: kiln_web_service::engine::Role,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    engine
        .api("GET", path, &[], role)
        .map_err(crate::support::err)
}

pub fn value(
    response: &kiln_web_service::engine::ApiResponse,
) -> crate::support::TestResult<serde_json::Value> {
    serde_json::from_slice(&response.body).map_err(crate::support::err)
}

pub fn enroll(engine: &mut kiln_web_service::engine::Engine) -> crate::support::TestResult {
    assert_eq!(
        call(
            engine,
            "POST",
            "/api/projects",
            serde_json::json!({"project_id": "fixture", "request_id": "enroll"}),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        200
    );
    Ok(())
}

pub fn start(
    engine: &mut kiln_web_service::engine::Engine,
    key: &str,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    call(
        engine,
        "POST",
        "/api/runs",
        serde_json::json!({"project_id": "fixture", "request_id": key}),
        kiln_web_service::engine::Role::Operator,
    )
}
