pub mod events;
pub mod export;
mod http_util;
pub mod job;
pub mod merge_train;
pub mod merge_train_driver;
pub mod merge_train_hooks;
pub mod outbox;
pub mod profile;
pub mod replay;
pub mod secret;
pub mod server;
pub mod service;
pub mod status;
pub mod url;

use kiln_provider_api::PortFailure;

pub(crate) fn domain(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::domain(code, field, message)
}

pub(crate) fn infrastructure(code: &str, message: &str) -> PortFailure {
    PortFailure::infrastructure(code, message)
}

#[cfg(test)]
mod outbox_tests;
#[cfg(test)]
mod tests;
