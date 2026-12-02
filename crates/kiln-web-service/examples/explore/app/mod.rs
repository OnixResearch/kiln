//! Shared types, constants, clock helper, and HTTP JSON/byte response builders.

pub(crate) mod cases;
pub(crate) mod net;
pub(crate) mod routes;
pub(crate) mod runtime;

#[cfg(test)]
mod tests;

pub(crate) type Result<T = (), E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

pub(crate) const ACTOR: &str = "local:operator";
pub(crate) const DEFAULT_PORT: u16 = 8787;

pub(crate) fn now_ms() -> Result<u64> {
    Ok(kiln_web_service::host::wall_ms())
}

pub(crate) fn hex_id(label: &str) -> String {
    blake3::hash(label.as_bytes()).to_hex().to_string()
}

pub(crate) fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn accepted(
    response: kiln_web_service::engine::ApiResponse,
) -> Result<serde_json::Value> {
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "Example seed rejected ({}): {}",
            response.status,
            String::from_utf8_lossy(&response.body)
        )
        .into());
    }
    Ok(serde_json::from_slice(&response.body)?)
}

pub(crate) fn json(status: u16, value: serde_json::Value) -> kiln_web_service::engine::ApiResponse {
    kiln_web_service::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: value.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

pub(crate) fn error(status: u16, message: &str) -> kiln_web_service::engine::ApiResponse {
    json(
        status,
        serde_json::json!({"code": "example_request_rejected", "message": message}),
    )
}

pub(crate) fn bytes(
    content_type: &'static str,
    body: &[u8],
) -> kiln_web_service::engine::ApiResponse {
    kiln_web_service::engine::ApiResponse {
        status: 200,
        content_type,
        body: body.to_vec(),
        download_name: None,
        headers: Vec::new(),
    }
}
