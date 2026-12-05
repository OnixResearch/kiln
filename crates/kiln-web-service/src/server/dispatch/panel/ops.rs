pub(crate) fn route_cockpit_get(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
    cockpit_query: Option<&str>,
) -> crate::engine::ApiResponse {
    let Some(principal) = principal else {
        return crate::server::dispatch::bridge::denied(
            request,
            context,
            None,
            401,
            "unauthorized",
        );
    };
    if principal.role == crate::engine::Role::Worker {
        return crate::server::dispatch::bridge::denied(
            request,
            context,
            Some(principal),
            403,
            "fleet_read_only",
        );
    }
    let modules = crate::cockpit::CockpitModules::from_query(cockpit_query);
    let notice = crate::cockpit::extract_notice_token(cockpit_query)
        .and_then(super::feedback::lookup_cockpit_notice);
    super::view::render_cockpit_page_with_modules(
        context,
        super::view::CockpitPageInput {
            modules: &modules,
            can_mutate: principal.role == crate::engine::Role::Operator,
            notice: notice.as_deref(),
            egglog_payload: None,
            egglog_result: None,
        },
    )
}

pub(crate) fn route_cockpit_post(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
) -> crate::engine::ApiResponse {
    let Some(principal) = principal else {
        return crate::server::dispatch::bridge::denied(
            request,
            context,
            None,
            401,
            "unauthorized",
        );
    };
    if principal.role != crate::engine::Role::Operator {
        return crate::server::dispatch::bridge::denied(
            request,
            context,
            Some(principal),
            403,
            "operator_required",
        );
    }
    if crate::server::wire::framing::header(request, "origin")
        != Some(context.profile.origin.as_str())
    {
        return crate::server::dispatch::bridge::denied(
            request,
            context,
            Some(principal),
            403,
            "origin_required",
        );
    }
    let action_modules = crate::cockpit::parse_action_modules(&request.body);
    match crate::cockpit::parse_action(&request.body) {
        Ok(action) => dispatch_cockpit_action(action, context, principal, &action_modules),
        Err(code) => super::feedback::cockpit_notice_redirect(&action_modules, code.to_owned()),
    }
}

fn dispatch_cockpit_action(
    action: crate::cockpit::Action,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
    modules: &crate::cockpit::CockpitModules,
) -> crate::engine::ApiResponse {
    let actor = cockpit_merge_train_actor(principal);
    match action {
        crate::cockpit::Action::DrainMachine {
            machine,
            draining: is_draining,
        } => super::handlers::handle_drain_machine(context, modules, &machine, is_draining),
        crate::cockpit::Action::PauseMachine {
            machine,
            pause: is_pause,
        } => super::handlers::handle_pause_machine(context, modules, &machine, is_pause),
        crate::cockpit::Action::FinalizerForceClear {
            attempt,
            key,
            reason,
        } => super::handlers::handle_finalizer_clear(context, modules, &attempt, key, reason),
        crate::cockpit::Action::ClaimRenew { identity, fence } => {
            super::handlers::handle_claim_renew(context, modules, &identity, fence)
        }
        crate::cockpit::Action::ClaimRelease { identity, fence } => {
            super::handlers::handle_claim_release(context, modules, &identity, fence)
        }
        crate::cockpit::Action::DispatchPause => super::handlers::post_fleet_redirect(
            context,
            modules,
            "/v1/dispatch/pause",
            br#"{"reason":"cockpit operator pause"}"#,
            "dispatch pause",
        ),
        crate::cockpit::Action::DispatchResume => super::handlers::post_fleet_redirect(
            context,
            modules,
            "/v1/dispatch/resume",
            b"{}",
            "dispatch resume",
        ),
        other => dispatch_delivery_action(other, context, &actor, modules),
    }
}

fn dispatch_delivery_action(
    action: crate::cockpit::Action,
    context: &crate::server::boot::runtime::Context<'_>,
    actor: &str,
    modules: &crate::cockpit::CockpitModules,
) -> crate::engine::ApiResponse {
    let actor_body = serde_json::json!({ "actor": actor }).to_string();
    match action {
        crate::cockpit::Action::MergeTrainPause { reason } => {
            super::handlers::handle_merge_train_pause(context, modules, actor, reason)
        }
        crate::cockpit::Action::MergeTrainResume => super::handlers::post_fleet_redirect(
            context,
            modules,
            "/v1/merge-train/resume",
            actor_body.as_bytes(),
            "merge train resume",
        ),
        crate::cockpit::Action::MergeTrainFlush => super::handlers::post_fleet_redirect(
            context,
            modules,
            "/v1/merge-train/flush",
            actor_body.as_bytes(),
            "merge train flush",
        ),
        crate::cockpit::Action::MergeTrainDequeue { pr_number, reason } => {
            super::handlers::handle_merge_train_dequeue(context, modules, actor, pr_number, reason)
        }
        crate::cockpit::Action::MergeTrainMoveTop { pr_number } => {
            super::handlers::handle_merge_train_move_top(context, modules, actor, pr_number)
        }
        crate::cockpit::Action::CairnSyncAll => {
            super::handlers::handle_cairn_sync_all(context, modules)
        }
        crate::cockpit::Action::SlurmLaunchCairnDag {
            repository,
            root_change_id,
            agent_kind,
            partition,
            dry_run: is_dry_run,
        } => super::handlers::handle_slurm_launch(
            context,
            modules,
            kiln_core::fleet::wire_types::SlurmCairnDagLaunchRequest {
                repository,
                root_change_id,
                agent_kind: Some(agent_kind),
                partition,
                cpus: None,
                memory_mb: None,
                time_limit_minutes: None,
                dry_run: is_dry_run,
            },
        ),
        crate::cockpit::Action::EgglogVerify { payload } => {
            super::handlers::handle_egglog_verify(context, modules, &payload)
        }
        crate::cockpit::Action::MantleCanary => {
            super::handlers::handle_mantle_canary(context, modules)
        }
        crate::cockpit::Action::MantleBuild { project } => {
            super::handlers::handle_mantle_build(context, modules, &project)
        }
        crate::cockpit::Action::DrainMachine { .. }
        | crate::cockpit::Action::PauseMachine { .. }
        | crate::cockpit::Action::FinalizerForceClear { .. }
        | crate::cockpit::Action::ClaimRenew { .. }
        | crate::cockpit::Action::ClaimRelease { .. }
        | crate::cockpit::Action::DispatchPause
        | crate::cockpit::Action::DispatchResume => {
            crate::cockpit::redirect_to_cockpit_with_modules(modules)
        }
    }
}

fn cockpit_merge_train_actor(principal: &crate::access::Principal) -> String {
    const MAX_ACTOR_SUFFIX_CHARS: usize = 100;
    let sanitized = |raw: &str| -> Option<String> {
        let trimmed: String = raw
            .trim()
            .chars()
            .filter(|ch| !ch.is_control())
            .take(MAX_ACTOR_SUFFIX_CHARS)
            .collect();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("anonymous")
            || trimmed.eq_ignore_ascii_case("anon")
            || trimmed.eq_ignore_ascii_case("unknown")
        {
            None
        } else {
            Some(trimmed)
        }
    };
    let ident = sanitized(&principal.label)
        .or_else(|| sanitized(&principal.id))
        .unwrap_or_else(|| "operator".to_owned());
    format!("cockpit:{ident}")
}
