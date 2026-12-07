/// Authorized result projection for a sealed writeback candidate (`RetrieveResult`).
/// Operations touching any path outside the holder's `EffectiveSourceScope` or
/// `ViewCeiling` are omitted without leaking hidden path names or blob digests.
/// When separate-authority full-candidate verification evidence is attached,
/// only the audience-projected `ProjectedVerificationResult` is surfaced.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct RestrictedResult {
    pub candidate_identity: kiln_types::ContentId,
    pub operations: Vec<kiln_review_core::projection::writeback::SourceOperation>,
    pub omitted_operations: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification:
        Option<kiln_review_core::projection::verifier_projection::ProjectedVerificationResult>,
}

/// Project a sealed candidate's result for an observer after admitting and
/// revalidating `SourceViewOperation::RetrieveResult` via `auth`.
///
/// # Errors
/// Returns a redacted message when `RetrieveResult` authority is denied.
pub fn retrieve_result(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    scope_path: &kiln_review_core::projection::authority::PathScope,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<RestrictedResult, String> {
    retrieve_result_with_verification(candidate, ceiling, scope_path, auth, None)
}

/// Project a sealed candidate's writeback operations and optional
/// separate-authority full-candidate verification result for a restricted
/// holder after admitting and revalidating `SourceViewOperation::RetrieveResult`.
///
/// # Errors
/// Returns a redacted message when `RetrieveResult` authority is denied, the
/// ceiling or candidate identity mismatches, or verification projection fails.
pub fn retrieve_result_with_verification(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    scope_path: &kiln_review_core::projection::authority::PathScope,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
    full_verification: Option<
        &kiln_review_core::projection::verifier_projection::FullCandidateVerification,
    >,
) -> Result<RestrictedResult, String> {
    let (manifest, definition) = candidate.view();
    if ceiling.definition() != definition {
        return Err("view ceiling does not match candidate definition".into());
    }
    let request = kiln_review_core::projection::authority::SourceAuthorityRequest {
        operation: kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
        repository: candidate.repository().clone(),
        snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
            revision: candidate.base_revision().clone(),
        },
        view_binding: manifest.clone(),
        scope: kiln_review_core::projection::authority::OriginScope::Components {
            path: scope_path.clone(),
        },
        request_digest: *blake3::hash(candidate.identity().as_str().as_bytes()).as_bytes(),
        attempt: Some(kiln_review_core::projection::authority::AttemptFence {
            attempt: candidate.attempt().clone(),
            fence: candidate.fence(),
        }),
    };
    let scope = auth.authorize(&request)?;
    let verification = match full_verification {
        Some(full) => {
            if full.candidate_identity != *candidate.identity() {
                return Err("verification result does not match sealed candidate".into());
            }
            Some(
                kiln_review_core::projection::verifier_projection::project_for_scope(
                    full,
                    ceiling,
                    &scope,
                    auth.now_unix_s,
                )
                .map_err(|refusal| format!("verification result projection denied: {refusal:?}"))?,
            )
        }
        None => None,
    };
    let (operations, omitted_operations) =
        filter_operations(candidate.operations(), ceiling, &scope)?;
    Ok(RestrictedResult {
        candidate_identity: candidate.identity().clone(),
        operations,
        omitted_operations,
        verification,
    })
}

fn filter_operations(
    candidate_ops: &[kiln_review_core::projection::writeback::SourceOperation],
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    scope: &kiln_review_core::projection::authority::EffectiveSourceScope,
) -> Result<
    (
        Vec<kiln_review_core::projection::writeback::SourceOperation>,
        usize,
    ),
    String,
> {
    let max_entries = kiln_review_core::projection::writeback::MAX_OBSERVED_FILES;
    let mut operations = Vec::new();
    let mut omitted_operations = 0usize;
    for operation in candidate_ops {
        let is_allowed = operation.changed_paths().into_iter().all(|path| {
            ceiling.allows(
                kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
                path,
            ) && scope.permits(
                kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
                path,
            )
        }) && match operation {
            kiln_review_core::projection::writeback::SourceOperation::Fork { from, .. } => {
                ceiling.allows(
                    kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
                    from,
                ) && scope.permits(
                    kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
                    from,
                )
            }
            _ => true,
        };
        if is_allowed {
            if operations.len() >= max_entries {
                return Err("projected operations exceed the observation bound".into());
            }
            operations.push(operation.clone());
        } else {
            omitted_operations = omitted_operations.saturating_add(1);
        }
    }
    Ok((operations, omitted_operations))
}
