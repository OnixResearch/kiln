pub mod comments;
pub mod events;
pub mod export;
mod http_client;
pub mod implementation;
pub mod job;
pub mod landing;
pub mod outbox;
pub mod poll;
pub mod poll_http;
pub mod profile;
pub mod publication;
pub mod replay;
pub mod runbook_dispatch;
pub mod runbook_routing;
pub mod secret;
pub mod server;
pub mod service;
pub mod source_status;
pub mod status;

use kiln_types::Diagnostic;
use kiln_provider_api::{InfrastructureFailure, PortFailure};

pub(crate) fn domain(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(code, field, message))
}

pub(crate) fn infrastructure(code: &str, message: &str) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_string(),
        message: message.to_string(),
    })
}

#[cfg(test)]
mod outbox_tests;
#[cfg(test)]
mod tests;
