//! Operator work admission, reprioritization, budget reset, promotion, and cancellation.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn admit_work(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::WorkAdmitRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::WorkMutate,
            Some(parsed.repository.as_str()),
        )?;
        let actor = principal.display_name();
        let tenant = parsed
            .tenant
            .map(kiln_fleet_core::wire_types::TenantId::into_inner);
        let spec = kiln_implementer::OperatorWorkSpec {
            repository: parsed.repository.into_inner(),
            title: parsed.title,
            requested_outcome: parsed.requested_outcome,
            priority: parsed.priority.as_u16(),
            permitted_paths: parsed.permitted_paths,
            interactive: parsed.interactive,
            budget_attempts: parsed.budget_attempts.get(),
        };
        let mut pool = self.open("POST /v1/work/admit")?;
        let (work_id, decision, work) = crate::gateway::core::checked_out_mut(&mut pool)?
            .admit_operator_work(&spec, &actor, now_ms)
            .map_err(|error| crate::gateway::core::diag::mappers::work_mutation_error(&error))?;
        let effective_tenant = tenant
            .clone()
            .unwrap_or_else(|| work.repository.to_ascii_lowercase());
        self.record_work_meta(work_id.as_str(), tenant, actor.clone());
        let outcome = match decision {
            kiln_impl_core::AdmissionDecision::Admitted { .. } => "admitted",
            kiln_impl_core::AdmissionDecision::Duplicate { .. } => "duplicate",
            kiln_impl_core::AdmissionDecision::Superseded { .. } => "superseded",
            kiln_impl_core::AdmissionDecision::Stale { .. } => "stale",
        };
        Ok(admit_work_response(
            &work_id,
            &work,
            (&actor, &effective_tenant, outcome),
        ))
    }

    fn mutate_work_item<Req>(
        &self,
        route: &str,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        event: &str,
        mutate: impl FnOnce(
            &mut kiln_implementer::Implementer,
            &kiln_types::ContentId,
            Req,
        ) -> Result<
            kiln_implementer::WorkMutationOutcome,
            crate::gateway::core::ReplyErr,
        >,
    ) -> crate::gateway::core::Handled
    where
        Req: serde::de::DeserializeOwned,
    {
        let mut pool = self.open(route)?;
        let work_id = crate::gateway::core::diag::path_identity(id)?;
        let parsed: Req = crate::gateway::core::diag::parse_body(body)?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let repo = super::index::find_work_repository(implementer, &work_id)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::WorkMutate,
            repo.as_deref(),
        )?;
        let actor = principal.display_name();
        let out = mutate(implementer, &work_id, parsed)?;
        self.propagate_work_meta(out.work_id.as_str(), out.new_work_id.as_str());
        Ok(Self::work_mutation_response(event, &actor, out))
    }

    pub(in crate::gateway) fn reprioritize_work(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.mutate_work_item(
            "POST /v1/work/{id}/priority",
            principal,
            id,
            body,
            "api.work_reprioritized",
            |implementer, work_id, parsed: kiln_fleet_core::wire_types::WorkPriorityRequest| {
                if parsed.expected_rv.is_some() {
                    let current_rv = implementer
                        .fleet_head_rv()
                        .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                    self.check_fleet_cas(parsed.expected_rv, current_rv)?;
                }
                implementer
                    .reprioritize_work(work_id, parsed.priority.as_u16(), now_ms)
                    .map_err(|error| {
                        crate::gateway::core::diag::mappers::work_mutation_error(&error).into()
                    })
            },
        )
    }

    fn mutate_work_direct<Req>(
        &self,
        route: &str,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        event: &str,
        mutate: impl FnOnce(
            &mut kiln_implementer::Implementer,
            &kiln_types::ContentId,
            Req,
        ) -> Result<kiln_implementer::WorkMutationOutcome, String>,
    ) -> crate::gateway::core::Handled
    where
        Req: serde::de::DeserializeOwned,
    {
        self.mutate_work_item(route, principal, id, body, event, |imp, work_id, parsed| {
            mutate(imp, work_id, parsed)
                .map_err(|e| crate::gateway::core::diag::mappers::work_mutation_error(&e).into())
        })
    }

    pub(in crate::gateway) fn reset_work_budget(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.mutate_work_direct(
            "POST /v1/work/{id}/reset-budget",
            principal,
            id,
            body,
            "api.work_budget_reset",
            |imp, work_id, parsed: kiln_fleet_core::wire_types::WorkResetBudgetRequest| {
                imp.reset_work_budget(work_id, parsed.add_attempts.get(), now_ms)
            },
        )
    }

    pub(in crate::gateway) fn promote_work_fleet(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.mutate_work_direct(
            "POST /v1/work/{id}/promote-fleet",
            principal,
            id,
            body,
            "api.work_promoted_fleet",
            |imp, work_id, parsed: kiln_fleet_core::wire_types::WorkPromoteFleetRequest| {
                imp.promote_work_fleet(work_id, parsed.interactive, parsed.permitted_paths, now_ms)
            },
        )
    }

    pub(in crate::gateway) fn cancel_work(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let work_id = crate::gateway::core::diag::path_identity(id)?;
        let parsed: kiln_fleet_core::wire_types::WorkCancelRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/work/{id}/cancel")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let repo = super::index::find_work_repository(implementer, &work_id)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::WorkMutate,
            repo.as_deref(),
        )?;
        let actor = principal.display_name();
        let retired = implementer
            .cancel_work(&work_id, &parsed.reason, now_ms)
            .map_err(|error| crate::gateway::core::diag::mappers::work_mutation_error(&error))?;
        crate::log::info(
            "api.work_cancelled",
            serde_json::json!({
                "actor": actor,
                "work_id": work_id,
                "repository": retired.repository,
                "reason": parsed.reason.trim(),
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "work_id": work_id,
                "outcome": "cancelled",
                "repository": retired.repository,
                "title": retired.title,
            }),
        ))
    }

    pub(in crate::gateway) fn work_mutation_response(
        event: &str,
        actor: &str,
        out: kiln_implementer::WorkMutationOutcome,
    ) -> crate::http::Response {
        let is_interactive = out
            .work
            .permitted_effects
            .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT);
        crate::log::info(
            event,
            serde_json::json!({
                "actor": actor,
                "work_id": out.work_id,
                "new_work_id": out.new_work_id,
                "priority": out.work.priority,
                "budget_attempts": out.work.budget.attempts,
                "interactive": is_interactive,
                "revision": out.work.revision,
            }),
        );
        crate::http::Response::new(
            200,
            serde_json::json!({
                "work_id": out.work_id,
                "new_work_id": out.new_work_id,
                "priority": out.work.priority,
                "budget_attempts": out.work.budget.attempts,
                "interactive": is_interactive,
                "permitted_paths": out.work.permitted_paths,
                "revision": out.work.revision,
            }),
        )
    }
}

fn admit_work_response(
    work_id: &kiln_types::ContentId,
    work: &kiln_impl_core::ImplementationWork,
    meta: (&str, &str, &str),
) -> crate::http::Response {
    let (actor, effective_tenant, outcome) = meta;
    let is_interactive = work
        .permitted_effects
        .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT);
    crate::log::info(
        "api.work_admitted",
        serde_json::json!({
            "actor": actor,
            "work_id": work_id,
            "repository": work.repository,
            "tenant": effective_tenant,
            "outcome": outcome,
            "interactive": is_interactive,
        }),
    );
    crate::http::Response::new(
        201,
        serde_json::json!({
            "work_id": work_id,
            "outcome": outcome,
            "repository": work.repository,
            "title": work.title,
            "requested_outcome": work.requested_outcome,
            "priority": work.priority,
            "permitted_paths": work.permitted_paths,
            "interactive": is_interactive,
            "budget_attempts": work.budget.attempts,
            "revision": work.revision,
            "tenant": effective_tenant,
            "owner": actor,
        }),
    )
}
