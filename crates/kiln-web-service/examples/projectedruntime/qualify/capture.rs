pub(super) fn record_writeback(
    prep: &super::PreparedCase,
    corpus: &super::super::types::Corpus,
) -> super::super::types::Result<serde_json::Value> {
    let mut attempt_authority = prep.attempt_fixture.authority();
    let attempt_signer = prep.attempt_fixture.signer();
    let sign_attempt = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| -> std::result::Result<
        kiln_impl_core::authority::AuthorityProfile,
        String,
    > {
        attempt_signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|error| error.message)
    };
    let observe_request = kiln_review_core::projection::authority::SourceAuthorityRequest {
        operation: kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
        repository: prep.admitted.identity().clone(),
        snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
            revision: prep.snapshot_revision.clone(),
        },
        view_binding: prep.pin.manifest.clone(),
        scope: kiln_review_core::projection::authority::OriginScope::Components {
            path: kiln_review_core::projection::authority::PathScope::root(),
        },
        request_digest: *blake3::hash(prep.pin.overlay.as_str().as_bytes()).as_bytes(),
        attempt: Some(prep.attempt_fence.clone()),
    };
    let observed = {
        let mut attempt_auth = kiln_web_service::worker::source_auth::SourceAuthorization {
            authority: &mut attempt_authority,
            profile: kiln_web_service::worker::source_auth::RequestProfile::Signer(&sign_attempt),
            current: &prep.source_current,
            now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
        };
        kiln_web_service::worker::writeback::observe(
            &prep.overlay,
            &observe_request,
            &mut attempt_auth,
        )?
    };
    let captured = kiln_review_core::projection::writeback::capture(
        &prep.definition,
        &prep.write,
        &prep.pin,
        &observed,
        &[],
        kiln_review_core::projection::writeback::CurrentAttempt {
            source: &prep.source,
            fence: prep.attempt.fence,
        },
    )
    .map_err(super::super::repo::diagnostics)?;
    match captured {
        kiln_review_core::projection::writeback::Captured::Sealed(sealed) => {
            let mut attempt_auth = kiln_web_service::worker::source_auth::SourceAuthorization {
                authority: &mut attempt_authority,
                profile: kiln_web_service::worker::source_auth::RequestProfile::Signer(
                    &sign_attempt,
                ),
                current: &prep.source_current,
                now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
            };
            seal_and_facts(prep, corpus, &sealed, &mut attempt_auth)
        }
        kiln_review_core::projection::writeback::Captured::Conflict(conflict) => {
            Ok(serde_json::json!({"conflict": conflict}))
        }
    }
}

fn seal_and_facts(
    prep: &super::PreparedCase,
    corpus: &super::super::types::Corpus,
    sealed: &kiln_review_core::projection::writeback::SealedCandidate,
    attempt_auth: &mut kiln_web_service::worker::source_auth::SourceAuthorization<'_>,
) -> super::super::types::Result<serde_json::Value> {
    let ceiling = kiln_review_core::projection::disclosure::ViewCeiling::from_definition(&prep.definition);
    let sealed_commit = kiln_web_service::worker::writeback::seal(
        &prep.repository,
        &prep.overlay,
        &prep.source,
        sealed,
        attempt_auth,
    )?;
    let restricted_result = kiln_web_service::worker::writeback::retrieve_result(
        sealed,
        &ceiling,
        &kiln_review_core::projection::authority::PathScope::root(),
        attempt_auth,
    )?;
    let projects = corpus
        .projects
        .iter()
        .map(
            |project| -> super::super::types::Result<kiln_ci_core::monorepo::ProjectInput> {
                Ok(kiln_ci_core::monorepo::ProjectInput {
                    project_id: project.id.clone(),
                    scope: Some(
                        kiln_ci_core::monorepo::admit_scope(&project.id, &project.scope)
                            .map_err(|e| format!("{e:?}"))?,
                    ),
                })
            },
        )
        .collect::<super::super::types::Result<Vec<_>>>()?;
    let graphs = vec![prep.graph.clone()];
    let facts = kiln_review_core::projection::writeback::candidate_facts(
        sealed,
        Some(&prep.build_plan),
        &projects,
        &graphs,
    )
    .map_err(super::super::repo::diagnostics)?;
    Ok(serde_json::json!({
        "sealed": sealed,
        "sealed_commit": sealed_commit.to_string(),
        "restricted_result": restricted_result,
        "facts": facts
    }))
}
