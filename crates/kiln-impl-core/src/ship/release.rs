//! Deterministic preparation and remote-state binding for verified-PR delivery.
//!
//! Preparation requires a verified candidate and binds the exact handoff,
//! verification receipt, candidate/tree/base, repository, branch and PR text.
//! Remote publication is a separate shell effect; this module records observed
//! branch/PR identities after that shell reconciles them.

mod codec;
mod model;
mod reconcile;
mod rules;
#[cfg(test)]
mod suite;

pub use self::codec::branch_for;
pub use self::model::{
    INTEGRATION_SCHEMA, IntegrationMapping, IntegrationReceipt, MAX_BODY_BYTES, MAX_BRANCH_BYTES,
    MAX_TITLE_BYTES, PUBLICATION_SCHEMA, PublicationPhase, PublicationPlan, PublicationRecord,
    SOURCE_STATUS_SCHEMA, SourceAction, SourceStatusPlan, SourceStatusReceipt,
};
pub use self::reconcile::{admit_source_status_plan, admit_source_status_receipt};
pub use self::rules::{admit_integration, admit_publication_plan};

pub(crate) fn push_external(
    bytes: &mut impl core::iter::Extend<u8>,
    external: &crate::types::ExternalRef,
) -> crate::types::CoreResult<()> {
    self::codec::push_str_into(bytes, external.provider_namespace.as_str())?;
    self::codec::push_str_into(bytes, external.native_kind.as_str())?;
    self::codec::push_str_into(bytes, external.native_id.as_str())
}

pub(crate) fn github_repository(value: &str) -> bool {
    let Some((owner, repository)) = value.split_once('/') else {
        return false;
    };
    owner.len() <= 100
        && repository.len() <= 100
        && !owner.is_empty()
        && !repository.is_empty()
        && !repository.contains('/')
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && repository
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(crate) fn bounded_branch(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= self::model::MAX_BRANCH_BYTES
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.contains("..")
        && !value.chars().any(char::is_control)
}

pub(crate) fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && !value
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\t'))
}
