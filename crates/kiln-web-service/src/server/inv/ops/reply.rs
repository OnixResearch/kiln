//! Idempotent lifecycle readback and fail-closed remote mutation parity responses.

fn readback_json(
    action: &str,
    body: &super::gate::LifecycleActionBody,
    attempt_candidate: &kiln_core::types::ExternalRef,
    publication: &kiln_core::implementation::PublicationRecord,
    receipt: Option<serde_json::Value>,
) -> crate::engine::ApiResponse {
    let mut payload = serde_json::json!({
        "schema": super::gate::LIFECYCLE_RESULT_SCHEMA,
        "action": action,
        "work_id": body.work_id,
        "attempt_id": body.attempt_id,
        "fence": body.fence,
        "candidate_identity": attempt_candidate,
        "publication": publication,
        "already_recorded": true,
        "request_id": body.request_id,
    });
    if let (Some(receipt_value), Some(obj)) = (receipt, payload.as_object_mut()) {
        obj.insert("receipt".into(), receipt_value);
    }
    super::super::json_ok(payload)
}

pub(super) fn idempotent_lifecycle_readback(
    action: &str,
    body: &super::gate::LifecycleActionBody,
    attempt_candidate: &kiln_core::types::ExternalRef,
    publication: &kiln_core::implementation::PublicationRecord,
    implementer: &mut kiln_implementer::Implementer,
) -> Option<crate::engine::ApiResponse> {
    match action {
        "publish"
            if matches!(
                publication.phase,
                kiln_core::implementation::PublicationPhase::PullRequestPublished
                    | kiln_core::implementation::PublicationPhase::Integrated
                    | kiln_core::implementation::PublicationPhase::SourceReconciled
            ) =>
        {
            Some(readback_json(
                action,
                body,
                attempt_candidate,
                publication,
                None,
            ))
        }
        "recover-integration"
            if matches!(
                publication.phase,
                kiln_core::implementation::PublicationPhase::Integrated
                    | kiln_core::implementation::PublicationPhase::SourceReconciled
            ) =>
        {
            let receipt = implementer
                .integration_receipt(&body.attempt_id)
                .ok()
                .flatten();
            let receipt_val = serde_json::to_value(receipt).ok();
            Some(readback_json(
                action,
                body,
                attempt_candidate,
                publication,
                receipt_val,
            ))
        }
        "close-source"
            if publication.phase
                == kiln_core::implementation::PublicationPhase::SourceReconciled =>
        {
            let receipt = implementer
                .source_status_receipt(&body.attempt_id)
                .ok()
                .flatten();
            let receipt_val = serde_json::to_value(receipt).ok();
            Some(readback_json(
                action,
                body,
                attempt_candidate,
                publication,
                receipt_val,
            ))
        }
        _ => None,
    }
}

pub(super) fn provider_mutation_denied(
    action: &str,
    database: &std::path::Path,
    body: &super::gate::LifecycleActionBody,
    attempt_candidate: &kiln_core::types::ExternalRef,
) -> crate::engine::ApiResponse {
    // Fail closed before any remote GitHub or Radicle mutation: the web service
    // does not hold forge tokens or Radicle signing keys (`AGENTS.md`).
    let cli_parity = match action {
        "publish" => format!(
            "kiln-implementer publish --database {} --publication-file <publication.json> --secret-file <token>",
            database.display()
        ),
        "recover-integration" => format!(
            "kiln-implementer recover-integration --database {} --publication-file <publication.json> --landing-plan <landing.json> --secret-file <token>",
            database.display()
        ),
        "close-source" => format!(
            "kiln-implementer close-source --database {} --source-plan <source-plan.json> --secret-file <token>",
            database.display()
        ),
        _ => String::new(),
    };
    super::super::json_error_with(
        403,
        serde_json::json!({
            "code": "lifecycle_provider_mutation_unsupported",
            "message": "Remote forge/Radicle mutation authority is not configured in kiln-web-service; execute via the owning operator CLI with explicit credentials.",
            "action": action,
            "work_id": body.work_id,
            "attempt_id": body.attempt_id,
            "fence": body.fence,
            "candidate_identity": attempt_candidate,
            "cli_parity": cli_parity,
        }),
    )
}
