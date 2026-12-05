pub(crate) fn post_fleet_redirect(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    path: &str,
    payload: &[u8],
    action_label: &str,
) -> crate::engine::ApiResponse {
    match context
        .fleet
        .map(|client| client.call("POST", path, Some(payload)))
    {
        Some(Ok(reply)) if (200..300).contains(&reply.status) => {
            crate::cockpit::redirect_to_cockpit_with_modules(modules)
        }
        reply => super::feedback::cockpit_fleet_rejection_redirect(modules, action_label, reply),
    }
}

pub(crate) fn handle_drain_machine(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    machine: &str,
    is_draining: bool,
) -> crate::engine::ApiResponse {
    let body = serde_json::json!({
        "draining": is_draining,
        "reason": "cockpit operator action",
    })
    .to_string();
    post_fleet_redirect(
        context,
        modules,
        &format!("/v1/machines/{machine}/drain"),
        body.as_bytes(),
        "drain update",
    )
}

pub(crate) fn handle_pause_machine(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    machine: &str,
    is_pause: bool,
) -> crate::engine::ApiResponse {
    let (path, payload) = if is_pause {
        (
            format!("/v1/machines/{machine}/pause"),
            serde_json::json!({ "reason": "cockpit operator pause" }).to_string(),
        )
    } else {
        (format!("/v1/machines/{machine}/resume"), "{}".to_owned())
    };
    match context
        .fleet
        .map(|client| client.call("POST", &path, Some(payload.as_bytes())))
    {
        Some(Ok(reply)) if (200..300).contains(&reply.status) => {
            crate::cockpit::redirect_to_cockpit_with_modules(modules)
        }
        Some(Ok(reply)) if reply.status == 409 => {
            let msg = match super::feedback::fleet_reply_error_detail(&reply.body) {
                Some(detail) => format!(
                    "Pause/resume refused (409 disruption budget or degraded host): {detail}"
                ),
                None => "Pause/resume refused (409 disruption budget or degraded host)".to_owned(),
            };
            super::feedback::cockpit_notice_redirect(modules, msg)
        }
        reply => super::feedback::cockpit_fleet_rejection_redirect(modules, "pause update", reply),
    }
}

pub(crate) fn handle_finalizer_clear(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    attempt: &str,
    key: String,
    reason: String,
) -> crate::engine::ApiResponse {
    let body = serde_json::json!({ "key": key, "reason": reason }).to_string();
    post_fleet_redirect(
        context,
        modules,
        &format!("/v1/finalizers/{attempt}/force-clear"),
        body.as_bytes(),
        "finalizer force-clear",
    )
}

pub(crate) fn handle_claim_renew(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    identity: &str,
    fence: u64,
) -> crate::engine::ApiResponse {
    let body = serde_json::json!({ "fence": fence, "lease_minutes": 30u64 }).to_string();
    post_fleet_redirect(
        context,
        modules,
        &format!("/v1/claims/{identity}/renew"),
        body.as_bytes(),
        "claim renewal",
    )
}

pub(crate) fn handle_claim_release(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    identity: &str,
    fence: u64,
) -> crate::engine::ApiResponse {
    let body = serde_json::json!({
        "fence": fence,
        "note": "released from web cockpit",
    })
    .to_string();
    post_fleet_redirect(
        context,
        modules,
        &format!("/v1/claims/{identity}/release"),
        body.as_bytes(),
        "claim release",
    )
}

pub(crate) fn handle_merge_train_pause(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    actor: &str,
    reason: Option<String>,
) -> crate::engine::ApiResponse {
    let body = match reason {
        Some(reason) => serde_json::json!({ "actor": actor, "reason": reason }),
        None => serde_json::json!({ "actor": actor }),
    }
    .to_string();
    post_fleet_redirect(
        context,
        modules,
        "/v1/merge-train/pause",
        body.as_bytes(),
        "merge train pause",
    )
}

pub(crate) fn handle_merge_train_dequeue(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    actor: &str,
    pr_number: u64,
    reason: Option<String>,
) -> crate::engine::ApiResponse {
    let body = match reason {
        Some(reason) => serde_json::json!({
            "pr_number": pr_number,
            "actor": actor,
            "reason": reason,
        }),
        None => serde_json::json!({
            "pr_number": pr_number,
            "actor": actor,
        }),
    }
    .to_string();
    post_fleet_redirect(
        context,
        modules,
        "/v1/merge-train/dequeue",
        body.as_bytes(),
        "merge train dequeue",
    )
}

pub(crate) fn handle_merge_train_move_top(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    actor: &str,
    pr_number: u64,
) -> crate::engine::ApiResponse {
    let body = serde_json::json!({
        "pr_number": pr_number,
        "new_position": 1,
        "actor": actor,
    })
    .to_string();
    post_fleet_redirect(
        context,
        modules,
        "/v1/merge-train/reorder",
        body.as_bytes(),
        "merge train reorder",
    )
}

pub(crate) fn handle_cairn_sync_all(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
) -> crate::engine::ApiResponse {
    let req = kiln_core::fleet::wire_types::ProjectsSyncCairnsRequest {
        repository: None,
        include_incomplete: false,
    };
    let payload = serde_json::to_vec(&req).unwrap_or_else(|_| b"{}".to_vec());
    let notice = match context
        .fleet
        .map(|client| client.call("POST", "/v1/projects/sync-cairns", Some(&payload)))
    {
        Some(Ok(reply)) => super::feedback::format_cairn_sync_notice(&reply),
        _ => "Fleet coordinator unavailable for Cairn sync".to_owned(),
    };
    super::feedback::cockpit_notice_redirect(modules, notice)
}

pub(crate) fn handle_slurm_launch(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    req: kiln_core::fleet::wire_types::SlurmCairnDagLaunchRequest,
) -> crate::engine::ApiResponse {
    let notice = match serde_json::to_vec(&req) {
        Ok(payload) => match context
            .fleet
            .map(|client| client.call("POST", "/v1/slurm/cairn-dag/launch", Some(&payload)))
        {
            Some(Ok(reply)) => super::feedback::format_slurm_cairn_dag_notice(&reply),
            _ => "Fleet coordinator unavailable for Slurm Cairn DAG launch".to_owned(),
        },
        Err(_) => "Failed to encode Slurm Cairn DAG launch request".to_owned(),
    };
    super::feedback::cockpit_notice_redirect(modules, notice)
}

pub(crate) fn handle_egglog_verify(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    payload: &str,
) -> crate::engine::ApiResponse {
    let verify = crate::egglog_verify::response("POST", payload.as_bytes());
    let pretty = serde_json::from_slice::<serde_json::Value>(&verify.body)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| String::from_utf8_lossy(&verify.body).into_owned());
    super::view::render_cockpit_page_with_modules(
        context,
        super::view::CockpitPageInput {
            modules,
            can_mutate: true,
            notice: None,
            egglog_payload: Some(payload),
            egglog_result: Some(&pretty),
        },
    )
}

pub(crate) fn handle_mantle_canary(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
) -> crate::engine::ApiResponse {
    let notice = match context.mantle.run_canary(context.fleet) {
        Ok(status) => match status.last_build {
            Some(build) => format!(
                "Mantle canary {}: {} ({})",
                build.outcome, build.plan, build.cache
            ),
            None => "Mantle canary completed".to_owned(),
        },
        Err((status, code)) => format!("Mantle canary failed ({status}): {code}"),
    };
    super::feedback::cockpit_notice_redirect(modules, notice)
}

pub(crate) fn handle_mantle_build(
    context: &crate::server::boot::runtime::Context<'_>,
    modules: &crate::cockpit::CockpitModules,
    project: &str,
) -> crate::engine::ApiResponse {
    let notice = match context.mantle.run_project_build(project, context.fleet) {
        Ok(status) => match status.last_build {
            Some(build) => format!(
                "Mantle build {project}: {} ({})",
                build.outcome, build.cache
            ),
            None => format!("Mantle build {project} completed"),
        },
        Err((status, code)) => format!("Mantle build {project} failed ({status}): {code}"),
    };
    super::feedback::cockpit_notice_redirect(modules, notice)
}
