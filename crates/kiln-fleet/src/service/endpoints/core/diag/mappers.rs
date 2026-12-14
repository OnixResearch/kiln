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

enum StatusRule {
    Exact(&'static str, u16),
    Prefix(&'static str, u16),
}

fn mapped_store_error_rules(
    error: &str,
    fallback_code: &str,
    rules: &[StatusRule],
) -> crate::http::Response {
    let code = crate::store::error_code(error);
    let status = code
        .and_then(|actual| {
            rules.iter().find_map(|rule| match *rule {
                StatusRule::Exact(expected, status) if actual == expected => Some(status),
                StatusRule::Prefix(prefix, status) if actual.starts_with(prefix) => Some(status),
                _ => None,
            })
        })
        .unwrap_or(500);
    crate::http::Response::error(status, code.unwrap_or(fallback_code), error)
}

fn mapped_store_error_or_default(
    error: &str,
    classify: impl FnOnce(&str) -> Option<(u16, &str)>,
) -> crate::http::Response {
    match crate::store::error_code(error).and_then(classify) {
        Some((status, code)) => crate::http::Response::error(status, code, error),
        None => super::store_error(error),
    }
}

const LIVE_POLICY_RULES: &[StatusRule] = &[
    StatusRule::Exact("live_policy_invalid_patch", 400),
    StatusRule::Exact("live_policy_override_cap", 400),
    StatusRule::Exact("live_policy_no_source_path", 400),
    StatusRule::Exact("live_policy_disk_reload", 400),
    StatusRule::Exact("live_policy_generation_overflow", 409),
];

const AUTOSCALE_RULES: &[StatusRule] = &[
    StatusRule::Exact("autoscaler_invalid_spec", 400),
    StatusRule::Exact("autoscaler_invalid_observation", 400),
    StatusRule::Exact("autoscaler_pool_id", 400),
    StatusRule::Exact("autoscaler_path", 400),
    StatusRule::Exact("autoscaler_config", 400),
    StatusRule::Exact("autoscaler_scale_up", 400),
    StatusRule::Exact("compute_provisioner_unavailable", 409),
    StatusRule::Exact("compute_provisioner_mismatch", 409),
    StatusRule::Exact("autoscaler_capacity", 409),
    StatusRule::Exact("autoscaler_scale_down", 409),
    StatusRule::Exact("slurm_max_in_flight", 409),
    StatusRule::Exact("slurm_not_configured", 501),
    StatusRule::Prefix("slurm_sbatch_", 502),
    StatusRule::Prefix("slurm_scancel_", 502),
];

const WORKLOAD_IDENTITY_RULES: &[StatusRule] = &[
    StatusRule::Exact("workload_identity_audience", 403),
    StatusRule::Exact("workload_identity_pr_denied", 403),
    StatusRule::Exact("workload_identity_revoked", 403),
    StatusRule::Exact("workload_identity_revocation_untrusted", 403),
    StatusRule::Prefix("workload_identity_", 400),
];

pub(in crate::gateway) fn live_policy_error(error: &str) -> crate::http::Response {
    mapped_store_error_rules(error, "live_policy_error", LIVE_POLICY_RULES)
}

pub(in crate::gateway) fn remediation_apply_error(error: &str) -> crate::http::Response {
    mapped_store_error_or_default(error, |code| match code {
        other if other.starts_with("remediation_") => Some((400, other)),
        "fleet_remediation_limit" | "fleet_remediation_exists" => Some((409, code)),
        _ => None,
    })
}

pub(in crate::gateway) fn autoscale_error(error: &str) -> crate::http::Response {
    mapped_store_error_rules(error, "autoscaler_error", AUTOSCALE_RULES)
}

pub(in crate::gateway) fn workload_identity_error(error: &str) -> crate::http::Response {
    mapped_store_error_rules(error, "workload_identity", WORKLOAD_IDENTITY_RULES)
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
    mapped_store_error_or_default(error, |code| match code {
        "work_not_found" => Some((404, "fleet_work_not_found")),
        "work_budget_maxed" | "work_revision_overflow" => Some((409, code)),
        "work_priority_invalid"
        | "work_budget_invalid"
        | "work_cancel_reason_invalid"
        | "work_invalid" => Some((400, code)),
        other if other.starts_with("implementation_") => Some((400, other)),
        _ => None,
    })
}
