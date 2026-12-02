//! Unit tests for protected-operation authority coverage and enforcement.

mod digest;
mod runtime;
mod table;

pub(super) fn sample_request(
    operation: kiln_ci_core::authority_types::ProtectedOperation,
) -> super::AuthorityRequest {
    super::AuthorityRequest {
        operation,
        project: "OnixResearch/kiln".into(),
        work: "kiln.implementation.work".into(),
        work_version: 3,
        attempt: "attempt-a".into(),
        fence: 5,
        request_digest: [41; super::AUTHORITY_DIGEST_BYTES],
        target: "candidate/approved".into(),
        candidate: if operation.requires_candidate() {
            [43; super::AUTHORITY_DIGEST_BYTES]
        } else {
            [0; super::AUTHORITY_DIGEST_BYTES]
        },
    }
}
