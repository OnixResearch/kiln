pub(crate) fn authed_request(
    method: &str,
    path: &str,
    body: Option<serde_json::Value>,
    authorization: Option<&str>,
) -> kiln_fleet::http::Request {
    let mut req = crate::support::harness::request(method, path, body);
    req.authorization = authorization.map(str::to_owned);
    req
}

pub(crate) fn mint_token(
    service: &kiln_fleet::api::Service,
    label: &str,
    owner: &str,
    role: &str,
) -> crate::support::harness::TestResult<String> {
    let loopback: std::net::IpAddr = "127.0.0.1".parse()?;
    let created = service.handle(
        loopback,
        &authed_request(
            "POST",
            "/v1/tokens",
            Some(serde_json::json!({
                "label": label,
                "owner": owner,
                "role": role,
                "allowed_repos": ["OnixResearch/*"],
                "ttl_secs": 3600
            })),
            None,
        ),
    );
    assert_eq!(created.status, 201, "mint {role} token: {}", created.body);
    let plaintext = created
        .body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing plaintext bearer token")?
        .to_owned();
    Ok(format!("Bearer {plaintext}"))
}

pub(crate) fn mint_scoped_token(
    service: &kiln_fleet::api::Service,
    label: &str,
    owner: &str,
    role: &str,
    allowed_repos: &[&str],
) -> crate::support::harness::TestResult<(String, String)> {
    let loopback: std::net::IpAddr = "127.0.0.1".parse()?;
    let created = service.handle(
        loopback,
        &authed_request(
            "POST",
            "/v1/tokens",
            Some(serde_json::json!({
                "label": label,
                "owner": owner,
                "role": role,
                "allowed_repos": allowed_repos,
                "ttl_secs": 3600
            })),
            None,
        ),
    );
    assert_eq!(created.status, 201, "mint {role} token: {}", created.body);
    let plaintext = created
        .body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing plaintext bearer token")?
        .to_owned();
    let token_id = created
        .body
        .pointer("/record/token_id")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing token_id")?
        .to_owned();
    Ok((format!("Bearer {plaintext}"), token_id))
}
