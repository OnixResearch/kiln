//! Thin HTTP transport helpers, URL resolution, and server error formatting.

const DEFAULT_LOCAL_URL: &str = "http://127.0.0.1:8095";
const DEFAULT_REMOTE_URL: &str = "https://kiln.blr.dev";

pub(crate) const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Probe local Kiln Fleet first and fall back to the hosted console URL.
#[must_use]
pub(crate) fn resolve_default_url(client: &ureq::Agent) -> String {
    let local_probe = format!("{DEFAULT_LOCAL_URL}/v1/health");
    if client.get(&local_probe).call().is_ok() {
        DEFAULT_LOCAL_URL.to_owned()
    } else {
        DEFAULT_REMOTE_URL.to_owned()
    }
}

/// Choose the API prefix (`/v1` for localhost, `/api/fleet` for remote gateways).
#[must_use]
pub(crate) fn api_prefix(base_url: &str) -> &'static str {
    if base_url.contains("127.0.0.1") || base_url.contains("localhost") {
        "/v1"
    } else {
        "/api/fleet"
    }
}

fn extract_json_error(val: &serde_json::Value) -> Option<String> {
    for key in ["error", "message", "detail"] {
        let Some(msg) = val.get(key).and_then(serde_json::Value::as_str) else {
            continue;
        };
        let clean = crate::cockpit::core::text::clean_inline(msg);
        if !clean.is_empty() {
            return Some(crate::cockpit::core::text::truncate_to_width(
                &clean,
                crate::cockpit::core::text::MAX_ERROR_DETAIL_CHARS,
            ));
        }
    }
    None
}

/// Extract a sanitized single-line error message from a JSON or plain-text HTTP error body.
#[must_use]
pub(crate) fn extract_server_error(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(detail) = extract_json_error(&val)
    {
        return Some(detail);
    }
    let clean = crate::cockpit::core::text::clean_inline(trimmed);
    if clean.is_empty() {
        None
    } else {
        Some(crate::cockpit::core::text::truncate_to_width(
            &clean,
            crate::cockpit::core::text::MAX_ERROR_DETAIL_CHARS,
        ))
    }
}

/// Strip scheme and host from `url` so error messages stay compact.
#[must_use]
pub(crate) fn short_url_path(url: &str) -> &str {
    let Some((_, after_scheme)) = url.split_once("://") else {
        return url;
    };
    let Some(idx) = after_scheme.find('/') else {
        return url;
    };
    after_scheme.get(idx..).unwrap_or(url)
}

fn format_ureq_error(method: &str, url: &str, err: ureq::Error) -> String {
    let path = short_url_path(url);
    match err {
        ureq::Error::Status(code, resp) => {
            let detail = resp
                .into_string()
                .ok()
                .and_then(|body| extract_server_error(&body));
            match detail {
                Some(msg) => format!("HTTP {code} {path}: {msg}"),
                None => format!("HTTP {code} {path}"),
            }
        }
        ureq::Error::Transport(transport) => {
            let msg = transport
                .message()
                .map(crate::cockpit::core::text::clean_inline)
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| format!("{:?}", transport.kind()));
            format!(
                "{method} {path}: {}",
                crate::cockpit::core::text::truncate_to_width(
                    &msg,
                    crate::cockpit::core::text::MAX_ERROR_DETAIL_CHARS,
                )
            )
        }
    }
}

/// Issue a `GET` request and return the response body as UTF-8 text.
pub(crate) fn fetch_text(client: &ureq::Agent, url: &str) -> Result<String, String> {
    let resp = client
        .get(url)
        .call()
        .map_err(|err| format_ureq_error("GET", url, err))?;
    resp.into_string()
        .map_err(|err| format!("decode {}: {err}", short_url_path(url)))
}

/// Issue a JSON `POST` action to `{base_url}{prefix}{subpath}` with `Origin` header.
pub(crate) fn post_fleet_action(
    client: &ureq::Agent,
    base_url: &str,
    subpath: &str,
    payload: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let prefix = api_prefix(base_url);
    let url = format!("{base_url}{prefix}{subpath}");
    let req = client
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Origin", base_url);
    let resp = req
        .send_json(payload.clone())
        .map_err(|err| format_ureq_error("POST", &url, err))?;
    Ok(resp
        .into_json::<serde_json::Value>()
        .unwrap_or(serde_json::Value::Null))
}
