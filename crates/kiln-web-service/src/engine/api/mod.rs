mod dash;
mod http;
pub(crate) mod rep;
mod sum;
pub(crate) mod synd;

pub(crate) fn decoded(value: &str) -> Result<String, ()> {
    kiln_review_service::support::decoded(value)
}

pub(crate) fn error(status: u16, code: &str) -> Result<crate::engine::ApiResponse, String> {
    kiln_review_service::support::error(status, code)
}

pub(crate) fn json_response(
    status: u16,
    value: impl serde::Serialize,
) -> Result<crate::engine::ApiResponse, String> {
    kiln_review_service::support::json_response(status, value)
}

pub(crate) fn query(target: &str) -> Result<(&str, std::collections::BTreeMap<&str, &str>), ()> {
    kiln_review_service::support::query(target)
}

pub(crate) fn deserialize_execution<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<kiln_core::types::ExternalRef, D::Error> {
    http::wire::deserialize_execution(deserializer)
}
