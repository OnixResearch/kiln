fn sample_test_cases() -> Vec<kiln_review_core::projection::verifier_projection::TestCaseOutcome> {
    vec![
        kiln_review_core::projection::verifier_projection::TestCaseOutcome {
            project_id: "alpha".into(),
            name: "alpha::works".into(),
            verdict: kiln_review_core::projection::verifier_projection::VerificationVerdict::Passed,
            duration_ms: 5,
            paths: vec!["projects/alpha/src/lib.rs".into()],
            message: None,
        },
        kiln_review_core::projection::verifier_projection::TestCaseOutcome {
            project_id: "beta-secret".into(),
            name: "beta::secret_failure".into(),
            verdict: kiln_review_core::projection::verifier_projection::VerificationVerdict::Failed,
            duration_ms: 8,
            paths: vec!["projects/beta/src/lib.rs".into()],
            message: Some("hidden beta panic".into()),
        },
    ]
}

fn sample_logs_and_artifacts() -> (
    Vec<kiln_review_core::projection::verifier_projection::LogChunk>,
    Vec<kiln_review_core::projection::verifier_projection::OutputArtifact>,
) {
    let logs = vec![
        kiln_review_core::projection::verifier_projection::LogChunk {
            project_id: "alpha".into(),
            stream: kiln_review_core::projection::verifier_projection::LogStream::Stdout,
            sequence: 1,
            text: "alpha ok\n".into(),
            paths: vec!["projects/alpha/src/lib.rs".into()],
        },
        kiln_review_core::projection::verifier_projection::LogChunk {
            project_id: "beta-secret".into(),
            stream: kiln_review_core::projection::verifier_projection::LogStream::Stderr,
            sequence: 2,
            text: "secret beta failure log\n".into(),
            paths: vec!["projects/beta/src/lib.rs".into()],
        },
    ];
    let artifacts = vec![
        kiln_review_core::projection::verifier_projection::OutputArtifact {
            project_id: "alpha".into(),
            name: "alpha.log".into(),
            path: Some("projects/alpha/src/lib.rs".into()),
            digest: super::harness::digest("alpha-art"),
            size_bytes: 128,
        },
        kiln_review_core::projection::verifier_projection::OutputArtifact {
            project_id: "beta-secret".into(),
            name: "beta-secret.bin".into(),
            path: Some("projects/beta/src/lib.rs".into()),
            digest: super::harness::digest("beta-art"),
            size_bytes: 2048,
        },
    ];
    (logs, artifacts)
}

fn sample_full_verification(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    alpha_scope: &kiln_review_core::projection::authority::PathScope,
) -> kiln_review_core::projection::verifier_projection::FullCandidateVerification {
    let (log_chunks, artifacts) = sample_logs_and_artifacts();
    kiln_review_core::projection::verifier_projection::FullCandidateVerification {
        schema: kiln_review_core::projection::verifier_projection::FULL_VERIFICATION_SCHEMA.into(),
        repository: candidate.repository().clone(),
        base_revision: candidate.base_revision().clone(),
        candidate_identity: candidate.identity().clone(),
        candidate_facts_identity: None,
        affected_projects: vec![
            kiln_review_core::projection::verifier_projection::ProjectVerification {
                project_id: "alpha".into(),
                scope: alpha_scope.clone(),
                verdict: kiln_review_core::projection::verifier_projection::VerificationVerdict::Passed,
            },
            kiln_review_core::projection::verifier_projection::ProjectVerification {
                project_id: "beta-secret".into(),
                scope: kiln_review_core::projection::authority::PathScope::from_path(
                    "projects/beta",
                    true,
                )
                .unwrap_or_else(|| unreachable!("path")),
                verdict: kiln_review_core::projection::verifier_projection::VerificationVerdict::Failed,
            },
        ],
        test_cases: sample_test_cases(),
        log_chunks,
        diagnostics: vec![kiln_review_core::projection::verifier_projection::ToolDiagnostic {
            project_id: "beta-secret".into(),
            severity: kiln_review_core::projection::verifier_projection::DiagnosticSeverity::Error,
            code: Some("E0425".into()),
            file_path: Some("projects/beta/src/lib.rs".into()),
            line: Some(1),
            message: "secret symbol".into(),
        }],
        artifacts,
    }
}

fn assert_projected_evidence(projected: &super::super::RestrictedResult) {
    let ver = projected
        .verification
        .as_ref()
        .unwrap_or_else(|| unreachable!("projected verification"));
    assert_eq!(ver.affected_projects().len(), 1);
    assert_eq!(
        ver.affected_projects()
            .first()
            .map(|p| p.project_id.as_str()),
        Some("alpha")
    );
    assert_eq!(ver.test_cases().len(), 1);
    assert_eq!(ver.log_chunks().len(), 1);
    assert!(ver.diagnostics().is_empty());
    assert_eq!(ver.artifacts().len(), 1);
    assert_eq!(
        ver.visible_verdict(),
        kiln_review_core::projection::verifier_projection::VerificationVerdict::Passed
    );
    assert_eq!(
        ver.external_impact(),
        kiln_review_core::projection::verifier_projection::ExternalImpact::ExternalChecksFailed
    );
    assert!(!ver.full_candidate_passed());

    let serialized = super::harness::ok(serde_json::to_string(projected));
    assert!(!serialized.contains("beta-secret"));
    assert!(!serialized.contains("projects/beta"));
    assert!(!serialized.contains("hidden beta panic"));
}

fn assert_stale_verification_rejected(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    alpha_scope: &kiln_review_core::projection::authority::PathScope,
    ctx: &mut crate::worker::source_auth::SourceAuthorization<'_>,
    mut stale_full: kiln_review_core::projection::verifier_projection::FullCandidateVerification,
) {
    // Mismatched candidate identity (e.g. C1 verification replayed onto C2) MUST fail closed.
    stale_full.candidate_identity = super::harness::digest("other-candidate");
    let err = match super::super::retrieve_result_with_verification(
        candidate,
        ceiling,
        alpha_scope,
        ctx,
        Some(&stale_full),
    ) {
        Ok(_) => unreachable!("stale verification must be rejected"),
        Err(err) => err,
    };
    assert!(err.contains("does not match sealed candidate"), "{err}");
}

#[test]
fn retrieve_result_with_verification_projects_authorized_evidence_and_redacts_hidden_failures() {
    let fixture = super::env::fixture();
    let (pin, overlay) = fixture.overlay("attempt-verifier-proj");
    super::harness::ok(std::fs::write(
        overlay.join("projects/alpha/src/lib.rs"),
        b"pub fn alpha() -> u32 { 1 }\n",
    ));
    let candidate = fixture.declared(&pin, &overlay, &[]);
    let attempt = kiln_review_core::projection::authority::AttemptFence {
        attempt: candidate.attempt().clone(),
        fence: candidate.fence(),
    };
    let current = super::harness::basalt_currentness(&candidate);
    let alpha_scope =
        kiln_review_core::projection::authority::PathScope::from_path("projects/alpha", true)
            .unwrap_or_else(|| unreachable!("path"));
    let alpha_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        candidate.repository(),
        Some(&attempt),
        &[(
            alpha_scope.clone(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult],
        )],
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let signer = alpha_fix.signer();
    let mut auth = alpha_fix.authority();
    let sign = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    let ceiling =
        kiln_review_core::projection::disclosure::ViewCeiling::from_definition(&fixture.definition);
    let full = sample_full_verification(&candidate, &alpha_scope);
    let mut ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut auth,
        profile: crate::worker::source_auth::RequestProfile::Signer(&sign),
        current: &current,
        now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
    };
    let projected = super::harness::ok(super::super::retrieve_result_with_verification(
        &candidate,
        &ceiling,
        &alpha_scope,
        &mut ctx,
        Some(&full),
    ));
    assert_projected_evidence(&projected);
    assert_stale_verification_rejected(&candidate, &ceiling, &alpha_scope, &mut ctx, full);
}
