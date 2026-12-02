mod ingress;
mod outbound;
mod policy;
mod route;
mod tick;
mod view;

pub use self::outbound::{NotificationCompletion, NotificationWork};

fn settings(is_enabled: bool, ordinal: u64) -> crate::automation::RegistrationState {
    crate::automation::RegistrationState {
        enabled: is_enabled,
        push: false,
        pull_request: false,
        interval_ms: None,
        next_due_ms: None,
        on_success: false,
        on_failure: false,
        notification_after_ordinal: ordinal,
        last_status: None,
        last_fired_ms: None,
    }
}

fn key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

fn digest<T: serde::Serialize>(value: &T) -> Result<String, String> {
    Ok(crate::engine::identity(value)?.as_str().to_string())
}

fn head_key(project: &crate::profile::ProjectProfile, reference: &str) -> String {
    format!("{}:{reference}", project.repository_key())
}

fn request_id(source_id: &str) -> String {
    format!("automation-{}", blake3::hash(source_id.as_bytes()).to_hex())
}

fn start_request(
    req_id: String,
    source: &crate::automation::SourceRecord,
) -> crate::engine::queue::StartRequest {
    crate::engine::queue::StartRequest {
        project_id: source.project_id.clone(),
        request_id: req_id,
        reference: Some(source.reference.clone()),
        pull_request: source.pull_request,
        source_registration: Some(source.registration_id.clone()),
        source_revision: source.source_revision.clone(),
        snapshot_id: None,
    }
}
