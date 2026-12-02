/// Bundled request parameters for dispatch recovery HTTP handling.
#[derive(Debug)]
pub struct ResponseRequest<'a> {
    pub database: Option<&'a std::path::Path>,
    pub config: Option<&'a super::RecoveryConfig>,
    pub method: &'a str,
    pub target: &'a str,
    pub role: crate::engine::Role,
    pub principal: &'a str,
    pub post_body: &'a [u8],
}

fn recovery_status_label(
    transport_route: &str,
    attempt: &kiln_core::implementation::ImplementationAttempt,
    is_started: bool,
    has_exact_seal: bool,
) -> &'static str {
    if transport_route == "native_worker" {
        return "different_transport_route";
    }
    if attempt.phase.is_terminal() {
        return "terminal_attempt";
    }
    if attempt.workflow.is_some() {
        return "workflow_observed";
    }
    if !is_started {
        return "no_transport_intent";
    }
    if !has_exact_seal {
        return "missing_exact_request_seal";
    }
    "retained_transport_intent"
}

fn validate_plan_and_binding(
    work: Option<&kiln_core::implementation::WorkLedger>,
    attempt: &kiln_core::implementation::ImplementationAttempt,
    plan: Option<&kiln_core::implementation::ImplementationDispatchPlan>,
) -> Result<(), &'static str> {
    let dispatch = attempt.dispatch.as_ref();
    if let Some(binding) = attempt.dispatch_request_binding.as_ref() {
        let reserved = dispatch.ok_or("dispatch_recovery_malformed")?;
        binding
            .validate_for(
                &attempt.identity,
                attempt.fence,
                &reserved.plan,
                &binding.request_digest,
            )
            .map_err(|_| "dispatch_recovery_malformed")?;
    }
    if let Some(plan) = plan {
        let work = work
            .into_iter()
            .flat_map(|ledger| ledger.current().chain(ledger.superseded().iter()))
            .find(|work| {
                work.identity()
                    .is_ok_and(|identity| identity == attempt.work_identity)
            })
            .ok_or("dispatch_recovery_malformed")?;
        let digest = kiln_core::implementation::admit_dispatch_plan(work, attempt, plan)
            .map_err(|_| "dispatch_recovery_malformed")?;
        if dispatch.is_none_or(|reserved| {
            reserved.plan != digest || reserved.provider_profile != plan.provider_profile
        }) {
            return Err("dispatch_recovery_malformed");
        }
    }
    Ok(())
}

pub(super) fn observation(
    work: Option<&kiln_core::implementation::WorkLedger>,
    ledger: &kiln_core::implementation::AttemptLedger,
    attempt: &kiln_core::implementation::ImplementationAttempt,
) -> Result<serde_json::Value, &'static str> {
    let is_started = ledger.dispatch_requires_recovery(&attempt.identity);
    let dispatch = attempt.dispatch.as_ref();
    let binding = attempt.dispatch_request_binding.as_ref();
    let plan = ledger.dispatch_plan(&attempt.identity);
    validate_plan_and_binding(work, attempt, plan)?;
    let transport_route = match plan {
        Some(plan) if plan.execution.is_none() => "original_lattice",
        Some(_) => "native_worker",
        None => "unknown",
    };
    let has_exact_seal = binding.is_some() && transport_route == "original_lattice";
    let recovery_status =
        recovery_status_label(transport_route, attempt, is_started, has_exact_seal);
    let transport_state = if is_started {
        "started"
    } else if dispatch.is_some() {
        "reserved"
    } else {
        "not_reserved"
    };
    Ok(serde_json::json!({
        "schema": super::SCHEMA,
        "attempt": attempt.identity,
        "fence": attempt.fence,
        "work_identity": attempt.work_identity,
        "phase": attempt.phase,
        "lease_until_ms": attempt.lease_until_ms,
        "transport_state": transport_state,
        "transport_route": transport_route,
        "request_binding": binding.as_ref().map(|binding| serde_json::json!({
            "plan": binding.plan,
            "request_digest": binding.request_digest,
            "seal": binding.seal,
        })),
        "workflow": attempt.workflow,
        "recovery_status": recovery_status,
        "non_claims": super::NON_CLAIMS,
    }))
}

fn parse_post_command(
    req: &ResponseRequest<'_>,
) -> Result<Option<super::RecoveryCommand>, crate::engine::ApiResponse> {
    if req.method != "POST" {
        return Ok(None);
    }
    if req.config.is_none() {
        return Err(super::error(503, "dispatch_recovery_input_not_configured"));
    }
    if req.post_body.is_empty() || req.post_body.len() > super::MAX_POST_BYTES {
        return Err(super::error(400, "dispatch_recovery_command_invalid"));
    }
    serde_json::from_slice::<super::RecoveryCommand>(req.post_body)
        .map(Some)
        .map_err(|_| super::error(400, "dispatch_recovery_command_invalid"))
}

fn check_admitted(
    config: &super::RecoveryConfig,
    database: &std::path::Path,
    work: Option<&kiln_core::implementation::WorkLedger>,
    ledger: &kiln_core::implementation::AttemptLedger,
    attempt: &kiln_core::implementation::ImplementationAttempt,
) -> bool {
    let ctx = super::admit::AdmissionContext {
        config,
        database,
        work,
        ledger,
        attempt,
    };
    super::admit::recovery_admitted(&ctx, kiln_implementer::current_unix_ms())
        && kiln_implementer::Implementer::open_read_only(
            database,
            config.profile.enrollment.clone(),
        )
        .and_then(|mut owner| owner.dispatch_record(&attempt.identity))
        .is_ok_and(|record| {
            record.is_some_and(|record| {
                record.transport_started
                    && record.launch.is_none()
                    && record.request.is_none()
                    && record.attempt == *attempt
            })
        })
}

/// HTTPS shell must authenticate and same-origin-admit the request first. The
/// configured principal is a second, exact grant; operator role alone is not
/// authority to use another operator's pinned Lattice request.
pub fn handle(req: &ResponseRequest<'_>) -> crate::engine::ApiResponse {
    if req.role != crate::engine::Role::Operator {
        return super::error(403, "dispatch_recovery_forbidden");
    }
    if req.method != "GET" && req.method != "POST" {
        return super::error(405, "dispatch_recovery_method_invalid");
    }
    if req
        .config
        .is_some_and(|config| config.profile.principal != req.principal)
    {
        return super::error(403, "dispatch_recovery_forbidden");
    }
    let Some((identity, fence)) = super::admit::exact_query(req.target) else {
        return super::error(400, "dispatch_recovery_query_invalid");
    };
    let Some(database) = req.database else {
        return super::error(503, "dispatch_recovery_input_not_configured");
    };
    if req
        .config
        .is_some_and(|config| config.profile.database.as_path() != database)
    {
        return super::error(503, "dispatch_recovery_database_mismatch");
    }
    let command = match parse_post_command(req) {
        Ok(command) => command,
        Err(reply) => return reply,
    };
    let (work, ledger) =
        match kiln_implementer::observation::ImplementationObservation::open(database)
            .and_then(|obs| obs.dispatch_recovery_ledgers())
        {
            Ok((work, Some(ledger))) => (work, ledger),
            Ok((_, None)) => return super::error(404, "dispatch_recovery_attempt_not_found"),
            Err(kiln_provider_api::inventory::InventoryReadFailure::MalformedObservation) => {
                return super::error(503, "dispatch_recovery_malformed");
            }
            Err(_) => return super::error(503, "dispatch_recovery_unavailable"),
        };
    let Some(attempt) = ledger.get(&identity).filter(|a| a.fence == fence) else {
        return super::error(404, "dispatch_recovery_attempt_not_found");
    };
    let is_admitted = req
        .config
        .is_some_and(|config| check_admitted(config, database, work.as_ref(), &ledger, attempt));
    if let Some(command) = command {
        return super::view::execute_command(req.config, database, attempt, &command, is_admitted);
    }
    let state = super::view::RenderState {
        config: req.config,
        database,
        work: work.as_ref(),
        ledger: &ledger,
        attempt,
        is_admitted,
    };
    super::view::render_observation(&state)
}
