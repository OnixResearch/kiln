//! Client resolution, HTTP invocation, and stderr diagnostic formatting.

use std::io::Write as _;

pub(super) fn usage(message: &str) -> i32 {
    let mut stderr = std::io::stderr().lock();
    if writeln!(
        stderr,
        "{}",
        serde_json::json!({ "error": message, "usage": super::USAGE })
    )
    .is_err()
    {
        return super::EXIT_USAGE;
    }
    super::EXIT_USAGE
}

pub(super) fn refused(value: &serde_json::Value) -> i32 {
    let mut stderr = std::io::stderr().lock();
    if writeln!(stderr, "{value}").is_err() {
        return super::EXIT_REFUSED;
    }
    super::EXIT_REFUSED
}

pub(super) fn non_empty_env(name: &str) -> Option<String> {
    crate::runtime::env_var(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

pub(super) fn resolve_client(
    cli_server: Option<&str>,
) -> Result<crate::client::ApiClient, super::args::Usage> {
    if let Some(explicit) = cli_server {
        let client = crate::client::ApiClient::new(explicit).map_err(super::args::Usage)?;
        let token = crate::client::discover_server_from_cwd(Some(explicit))
            .and_then(|resolved| resolved.token)
            .or_else(|| non_empty_env(crate::client::TOKEN_ENVIRONMENT));
        return Ok(client.with_bearer_token(token));
    }
    if let Some(resolved) = crate::client::discover_server_from_cwd(None) {
        let token = resolved
            .token
            .or_else(|| non_empty_env(crate::client::TOKEN_ENVIRONMENT));
        return Ok(crate::client::ApiClient::new(&resolved.url)
            .map_err(super::args::Usage)?
            .with_bearer_token(token));
    }
    let fallback = non_empty_env(crate::client::SERVER_ENVIRONMENT).ok_or_else(|| {
        super::args::Usage(format!(
            "--server, {}, git config kiln.url, or hosts.toml is required",
            crate::client::SERVER_ENVIRONMENT
        ))
    })?;
    let token = non_empty_env(crate::client::TOKEN_ENVIRONMENT);
    Ok(crate::client::ApiClient::new(&fallback)
        .map_err(super::args::Usage)?
        .with_bearer_token(token))
}

pub(super) fn server(
    flags: &super::args::Flags,
) -> Result<crate::client::ApiClient, super::args::Usage> {
    resolve_client(flags.get("--server").map(String::as_str))
}

pub(super) fn call_with_server(
    cli_server: Option<&str>,
    method: &str,
    path: String,
    body: Option<serde_json::Value>,
) -> Result<i32, super::args::Usage> {
    let client = resolve_client(cli_server)?;
    Ok(match client.request(method, &path, body.as_ref()) {
        Ok((status, value)) if (200..300).contains(&status) => {
            println!("{value}");
            super::EXIT_OK
        }
        Ok((status, value)) => refused(&serde_json::json!({
            "status": status,
            "response": value,
        })),
        Err(error) => refused(&serde_json::json!({ "error": error })),
    })
}

pub(super) fn execute_parsed(
    request: super::args::ParsedRequest,
) -> Result<i32, super::args::Usage> {
    call_with_server(
        request.server.as_deref(),
        request.method,
        request.path,
        request.body,
    )
}

pub(super) fn call(
    flags: &super::args::Flags,
    method: &str,
    path: String,
    body: Option<serde_json::Value>,
) -> Result<i32, super::args::Usage> {
    call_with_server(
        flags.get("--server").map(String::as_str),
        method,
        path,
        body,
    )
}

pub(super) fn get_simple(rest: &[String], path: &str) -> Result<i32, super::args::Usage> {
    let parsed = super::args::flags(rest, &[], &["--server"])?;
    call(&parsed, "GET", path.to_owned(), None)
}

pub(super) fn endpoint(
    client: &crate::client::ApiClient,
    path: &str,
) -> Result<serde_json::Value, String> {
    match client.request("GET", path, None) {
        Ok((status, value)) if (200..300).contains(&status) => Ok(value),
        Ok((status, value)) => Err(format!("{path} returned {status}: {value}")),
        Err(error) => Err(error),
    }
}

pub(super) fn overview(client: &crate::client::ApiClient) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "health": endpoint(client, "/v1/health")?,
        "claims": endpoint(client, "/v1/claims")?,
        "work": endpoint(client, "/v1/work")?,
        "attempts": endpoint(client, "/v1/attempts")?,
        "decisions": endpoint(client, "/v1/decisions")?,
    }))
}
