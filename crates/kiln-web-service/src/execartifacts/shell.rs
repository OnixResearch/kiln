/// Bundled HTTP request parameters for `GET /api/implementation/execution-artifacts`.
#[derive(Debug)]
pub struct ArtifactHttpRequest<'a> {
    pub database: Option<&'a std::path::Path>,
    pub profile: Option<&'a super::ExecutionArtifactsProfile>,
    pub method: &'a str,
    pub target: &'a str,
    pub role: crate::engine::Role,
    pub is_restricted_projection: bool,
    pub body: &'a [u8],
}

fn json_error(
    status: u16,
    code: &'static str,
    obs_status: Option<&'static str>,
) -> crate::engine::ApiResponse {
    let body = match obs_status {
        Some(obs) => serde_json::json!({
            "code": code,
            "status": obs,
            "message": "Request could not be admitted"
        }),
        None => serde_json::json!({
            "code": code,
            "message": "Request could not be admitted"
        }),
    };
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: body.to_string().into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", "no-store".to_owned())],
    }
}

fn json_ok(view: &super::ExecutionArtifactsView) -> crate::engine::ApiResponse {
    match serde_json::to_vec(view) {
        Ok(body) if body.len() <= super::MAX_RESPONSE_BYTES => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        Ok(_) => json_error(503, "execution_artifacts_oversized", Some("unavailable")),
        Err(_) => json_error(503, "execution_artifacts_malformed", Some("unavailable")),
    }
}

fn lookup_exact_attempt(
    ledger: &kiln_core::implementation::AttemptLedger,
    query: &super::ArtifactQuery,
) -> Result<kiln_core::implementation::ImplementationAttempt, super::AdmissionError> {
    let Some(attempt) = ledger.get(&query.attempt) else {
        return Err(super::AdmissionError {
            status: 404,
            code: "execution_artifacts_attempt_not_found",
        });
    };
    if attempt.fence != query.fence || attempt.work_identity != query.work {
        return Err(super::AdmissionError {
            status: 409,
            code: "execution_artifacts_identity_mismatch",
        });
    }
    Ok(attempt.clone())
}

/// Serve `GET /api/implementation/execution-artifacts?attempt=...&fence=...&work=...`.
#[must_use]
pub fn handle(req: &ArtifactHttpRequest<'_>) -> crate::engine::ApiResponse {
    let query = match super::gate::admit_request(
        req.method,
        req.body,
        req.role,
        req.is_restricted_projection,
        req.target,
    ) {
        Ok(query) => query,
        Err(err) => return json_error(err.status, err.code, None),
    };
    let (Some(database), Some(profile)) = (req.database, req.profile) else {
        return json_error(
            503,
            "execution_artifacts_not_configured",
            Some("unavailable"),
        );
    };
    if profile.implementation_database.as_path() != database {
        return json_error(
            503,
            "execution_artifacts_database_mismatch",
            Some("unavailable"),
        );
    }
    let Ok(now_ms) = crate::engine::host_time_ms() else {
        return json_error(503, "clock_unavailable", Some("unavailable"));
    };
    let (_, ledger) = match kiln_implementer::observation::ImplementationObservation::open(database)
        .and_then(|obs| obs.dispatch_recovery_ledgers())
    {
        Ok((_, Some(ledger))) => ((), ledger),
        Ok((_, None)) => return json_error(404, "execution_artifacts_attempt_not_found", None),
        Err(kiln_provider_api::inventory::InventoryReadFailure::MalformedObservation) => {
            return json_error(503, "execution_artifacts_malformed", Some("unavailable"));
        }
        Err(_) => return json_error(503, "execution_artifacts_unavailable", Some("unavailable")),
    };
    let attempt = match lookup_exact_attempt(&ledger, &query) {
        Ok(attempt) => attempt,
        Err(err) => return json_error(err.status, err.code, Some("unavailable")),
    };
    evaluate_for_attempt(&attempt, profile, now_ms)
}

fn evaluate_for_attempt(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    profile: &super::ExecutionArtifactsProfile,
    now_ms: u64,
) -> crate::engine::ApiResponse {
    match super::gate::select_admitted_route(profile, attempt) {
        super::RouteSelection::Unavailable { reason } => json_ok(
            &super::build::unconfigured_or_unobserved_view(super::build::UnobservedSpec {
                attempt,
                status: "unavailable",
                reason,
                execution: None,
                now_ms,
                freshness_window_ms: profile.bounds.freshness_window_ms,
            }),
        ),
        super::RouteSelection::Unsupported { execution, reason } => json_ok(
            &super::build::unconfigured_or_unobserved_view(super::build::UnobservedSpec {
                attempt,
                status: "unsupported",
                reason,
                execution: Some(execution),
                now_ms,
                freshness_window_ms: profile.bounds.freshness_window_ms,
            }),
        ),
        super::RouteSelection::UnsafeIdentity => {
            json_error(503, "execution_artifacts_unsafe_path", Some("unavailable"))
        }
        super::RouteSelection::Admitted {
            route, filename, ..
        } => read_and_project(attempt, profile, route, &filename, now_ms),
    }
}

fn read_and_project(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    profile: &super::ExecutionArtifactsProfile,
    route: &super::AdmittedArtifactRoute,
    filename: &str,
    now_ms: u64,
) -> crate::engine::ApiResponse {
    let bytes = match super::fs::read_bounded_artifact(
        &route.artifact_directory,
        filename,
        profile.bounds.max_artifact_bytes,
    ) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return json_ok(&super::build::unconfigured_or_unobserved_view(
                super::build::UnobservedSpec {
                    attempt,
                    status: "unavailable",
                    reason: "artifact_absent",
                    execution: attempt.workflow.clone(),
                    now_ms,
                    freshness_window_ms: profile.bounds.freshness_window_ms,
                },
            ));
        }
        Err(super::fs::ReadArtifactError::UnsafePath) => {
            return json_error(503, "execution_artifacts_unsafe_path", Some("unavailable"));
        }
        Err(super::fs::ReadArtifactError::Oversized) => {
            return json_error(503, "execution_artifacts_oversized", Some("unavailable"));
        }
        Err(super::fs::ReadArtifactError::Io) => {
            return json_error(503, "execution_artifacts_unavailable", Some("unavailable"));
        }
    };
    match super::build::project_artifact(&bytes, attempt, route, now_ms, &profile.bounds) {
        Ok(view) => json_ok(&view),
        Err(super::ProjectionError::IdentityMismatch) => json_error(
            409,
            "execution_artifacts_identity_mismatch",
            Some("unavailable"),
        ),
        Err(super::ProjectionError::Malformed) => {
            json_error(503, "execution_artifacts_malformed", Some("unavailable"))
        }
        Err(super::ProjectionError::Oversized) => {
            json_error(503, "execution_artifacts_oversized", Some("unavailable"))
        }
    }
}
