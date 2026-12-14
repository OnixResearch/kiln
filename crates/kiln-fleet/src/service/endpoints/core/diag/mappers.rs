//! Domain error to HTTP response mappers.

pub(in crate::gateway) fn project_error_response(
    error: crate::projects::ProjectError,
) -> crate::http::Response {
    match error {
        crate::projects::ProjectError::Invalid { code, message } => {
            crate::http::Response::error(400, code, message)
        }
        crate::projects::ProjectError::NotFound { code, message } => {
            crate::http::Response::error(404, code, message)
        }
        crate::projects::ProjectError::Internal { code, message } => {
            crate::http::Response::error(500, code, message)
        }
    }
}

pub(in crate::gateway) fn cairn_error_response(
    error: crate::cairn_lifecycle::CairnError,
) -> crate::http::Response {
    match error {
        crate::cairn_lifecycle::CairnError::Invalid { code, message } => {
            crate::http::Response::error(400, code, message)
        }
        crate::cairn_lifecycle::CairnError::Forbidden { code, message } => {
            crate::http::Response::error(403, code, message)
        }
        crate::cairn_lifecycle::CairnError::NotFound { code, message } => {
            crate::http::Response::error(404, code, message)
        }
        crate::cairn_lifecycle::CairnError::Conflict { code, message } => {
            crate::http::Response::error(409, code, message)
        }
        crate::cairn_lifecycle::CairnError::CasConflict {
            code,
            message,
            expected_blake3,
            current_blake3,
        } => crate::http::Response::new(
            409,
            serde_json::json!({
                "code": code,
                "error": message,
                "expected_blake3": expected_blake3,
                "current_blake3": current_blake3,
            }),
        ),
        crate::cairn_lifecycle::CairnError::Internal { code, message } => {
            crate::http::Response::error(500, code, message)
        }
    }
}

pub(in crate::gateway) fn pane_conflict_response(
    conflict: &kiln_fleet_core::multi_user::PaneControlConflict,
) -> crate::http::Response {
    crate::http::Response::new(
        409,
        serde_json::json!({
            "code": "fleet_pane_control_conflict",
            "error": conflict.message(),
            "machine": conflict.machine,
            "pane_id": conflict.pane_id,
            "holder": conflict.holder,
            "holder_machine": conflict.holder_machine,
            "fence": conflict.fence,
            "expires_ms": conflict.expires_ms,
            "capacity_exhausted": conflict.capacity_exhausted,
        }),
    )
}

pub(in crate::gateway) fn hc_connection_error_response(
    error: crate::hc_connections::HcConnectionError,
) -> crate::http::Response {
    match error {
        crate::hc_connections::HcConnectionError::Invalid { code, message } => {
            crate::http::Response::error(400, code, message)
        }
        crate::hc_connections::HcConnectionError::Forbidden { code, message } => {
            crate::http::Response::error(403, code, message)
        }
        crate::hc_connections::HcConnectionError::NotFound { code, message } => {
            crate::http::Response::error(404, code, message)
        }
        crate::hc_connections::HcConnectionError::Conflict {
            code,
            message,
            expected_rv: Some(expected),
            current_rv: Some(current),
        } => crate::http::Response::new(
            409,
            serde_json::json!({
                "code": code,
                "error": message,
                "expected_rv": expected,
                "current_rv": current,
            }),
        ),
        crate::hc_connections::HcConnectionError::Conflict { code, message, .. } => {
            crate::http::Response::error(409, code, message)
        }
        crate::hc_connections::HcConnectionError::Unavailable { code, message } => {
            crate::http::Response::error(503, code, message)
        }
        crate::hc_connections::HcConnectionError::Internal { code, message } => {
            crate::http::Response::error(500, code, message)
        }
    }
}

pub(in crate::gateway) fn merge_train_error_response(
    error: crate::merge_train::MergeTrainStoreError,
) -> crate::http::Response {
    match error {
        crate::merge_train::MergeTrainStoreError::Domain(domain_err) => {
            let status = match domain_err {
                kiln_review_core::merge_train::MergeTrainError::EntryNotFound { .. }
                | kiln_review_core::merge_train::MergeTrainError::BatchNotFound { .. } => 404,
                ref other if other.is_conflict() => 409,
                _ => 400,
            };
            let code = format!("merge_train_{}", domain_err.code());
            crate::http::Response::error(status, &code, domain_err.to_string())
        }
        crate::merge_train::MergeTrainStoreError::Storage(message) => {
            crate::http::Response::error(500, "fleet_merge_train_store", message)
        }
    }
}

pub(in crate::gateway) fn slurm_error_response(
    error: crate::slurm::SlurmError,
) -> crate::http::Response {
    crate::http::Response::error(error.status(), error.code(), error.message())
}

pub(in crate::gateway) fn cairn_dag_error_response(
    error: crate::cairn_dag_slurm::CairnDagError,
) -> crate::http::Response {
    crate::http::Response::error(error.status(), error.code(), error.message())
}

fn mapped_store_error(
    error: &str,
    fallback_code: &str,
    classify: impl FnOnce(Option<&str>) -> u16,
) -> crate::http::Response {
    let code = crate::store::error_code(error);
    crate::http::Response::error(classify(code), code.unwrap_or(fallback_code), error)
}

pub(in crate::gateway) fn live_policy_error(error: &str) -> crate::http::Response {
    mapped_store_error(error, "live_policy_error", |code| match code {
        Some(
            "live_policy_invalid_patch"
            | "live_policy_override_cap"
            | "live_policy_no_source_path"
            | "live_policy_disk_reload",
        ) => 400,
        Some("live_policy_generation_overflow") => 409,
        _ => 500,
    })
}

pub(in crate::gateway) fn remediation_apply_error(error: &str) -> crate::http::Response {
    let code = crate::store::error_code(error);
    match code {
        Some(other) if other.starts_with("remediation_") => {
            crate::http::Response::error(400, other, error)
        }
        Some("fleet_remediation_limit" | "fleet_remediation_exists") => {
            crate::http::Response::error(409, code.unwrap_or("fleet_remediation"), error)
        }
        _ => super::store_error(error),
    }
}

pub(in crate::gateway) fn autoscale_error(error: &str) -> crate::http::Response {
    mapped_store_error(error, "autoscaler_error", |code| match code {
        Some(
            "autoscaler_invalid_spec"
            | "autoscaler_invalid_observation"
            | "autoscaler_pool_id"
            | "autoscaler_path"
            | "autoscaler_config"
            | "autoscaler_scale_up",
        ) => 400,
        Some(
            "compute_provisioner_unavailable"
            | "compute_provisioner_mismatch"
            | "autoscaler_capacity"
            | "autoscaler_scale_down"
            | "slurm_max_in_flight",
        ) => 409,
        Some("slurm_not_configured") => 501,
        Some(other)
            if other.starts_with("slurm_sbatch_") || other.starts_with("slurm_scancel_") =>
        {
            502
        }
        _ => 500,
    })
}

pub(in crate::gateway) fn workload_identity_error(error: &str) -> crate::http::Response {
    mapped_store_error(error, "workload_identity", |code| match code {
        Some(
            "workload_identity_audience"
            | "workload_identity_pr_denied"
            | "workload_identity_revoked"
            | "workload_identity_revocation_untrusted",
        ) => 403,
        Some(other) if other.starts_with("workload_identity_") => 400,
        _ => 500,
    })
}

pub(in crate::gateway) fn pr_approval_diagnostic_error(
    diagnostic: kiln_types::Diagnostic,
) -> crate::http::Response {
    let status = match diagnostic.code.as_str() {
        "fleet_pr_approval_forbidden" => 403,
        "fleet_pr_approval_already_decided" | "fleet_pr_approval_candidate_mismatch" => 409,
        _ => 400,
    };
    crate::http::Response::error(status, &diagnostic.code, diagnostic.message)
}

pub(in crate::gateway) fn work_mutation_error(error: &str) -> crate::http::Response {
    let code = crate::store::error_code(error);
    match code {
        Some("work_not_found") => crate::http::Response::error(404, "fleet_work_not_found", error),
        Some("work_budget_maxed" | "work_revision_overflow") => {
            crate::http::Response::error(409, code.unwrap_or("fleet_work_conflict"), error)
        }
        Some(
            "work_priority_invalid"
            | "work_budget_invalid"
            | "work_cancel_reason_invalid"
            | "work_invalid",
        ) => crate::http::Response::error(400, code.unwrap_or("fleet_work_invalid"), error),
        Some(other) if other.starts_with("implementation_") => {
            crate::http::Response::error(400, other, error)
        }
        _ => super::store_error(error),
    }
}
