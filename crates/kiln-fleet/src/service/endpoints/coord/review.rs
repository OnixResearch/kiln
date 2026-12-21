//! Pull-request approval listing and decision endpoints.

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovePrBody {
    #[serde(default = "crate::runtime::default_none")]
    expected_candidate_id: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    candidate_id: Option<String>,
    #[serde(default = "crate::runtime::default_none", rename = "approve")]
    should_approve: Option<bool>,
    #[serde(default = "crate::runtime::default_none")]
    reason: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    repository: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pull_request_number: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    revision: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    author: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    association: Option<kiln_fleet_core::tokens::AuthorAssociation>,
}

struct PrApprovalContext<'a> {
    machine: &'a str,
    approver_role: kiln_fleet_core::tokens::TokenRole,
    now_ms: u64,
}

fn decide_existing_approval(
    implementer: &mut kiln_implementer::Implementer,
    existing: &kiln_fleet_core::tokens::PrApprovalRecord,
    parsed: &ApprovePrBody,
    ctx: &PrApprovalContext<'_>,
) -> crate::gateway::core::Handled {
    let expected_candidate = parsed
        .expected_candidate_id
        .as_deref()
        .or(parsed.candidate_id.as_deref())
        .ok_or_else(|| {
            crate::gateway::core::err_reply(
                400,
                "fleet_pr_approval_candidate",
                "expected_candidate_id is required to decide a PR approval",
            )
        })?;
    let should_approve = parsed.should_approve.unwrap_or(true);
    let decided = kiln_fleet_core::tokens::decide_pr_approval(
        existing,
        &kiln_fleet_core::tokens::DecidePrApprovalInput {
            approver: ctx.machine,
            approver_role: ctx.approver_role,
            expected_candidate_id: expected_candidate,
            approve: should_approve,
            reason: parsed.reason.as_deref(),
            now_ms: ctx.now_ms,
        },
    )
    .map_err(crate::gateway::core::diag::mappers::pr_approval_diagnostic_error)?;
    implementer
        .upsert_pr_approval(&decided)
        .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
    crate::log::info(
        "api.pr_approval_decided",
        serde_json::json!({
            "actor": ctx.machine,
            "approval_id": decided.approval_id,
            "status": decided.status,
            "candidate_id": decided.candidate_id,
        }),
    );
    Ok(crate::http::Response::new(
        200,
        serde_json::json!({ "approval": decided }),
    ))
}

fn apply_initial_decision(
    created: kiln_fleet_core::tokens::PrApprovalRecord,
    candidate_id: &str,
    parsed: &ApprovePrBody,
    ctx: &PrApprovalContext<'_>,
) -> Result<kiln_fleet_core::tokens::PrApprovalRecord, crate::gateway::core::ReplyErr> {
    let Some(should_approve) = parsed.should_approve else {
        return Ok(created);
    };
    let expected_candidate = parsed
        .expected_candidate_id
        .as_deref()
        .unwrap_or(candidate_id);
    kiln_fleet_core::tokens::decide_pr_approval(
        &created,
        &kiln_fleet_core::tokens::DecidePrApprovalInput {
            approver: ctx.machine,
            approver_role: ctx.approver_role,
            expected_candidate_id: expected_candidate,
            approve: should_approve,
            reason: parsed.reason.as_deref(),
            now_ms: ctx.now_ms,
        },
    )
    .map_err(|diagnostic| {
        crate::gateway::core::diag::mappers::pr_approval_diagnostic_error(diagnostic).into()
    })
}

struct NewApprovalFields<'a> {
    repository: &'a str,
    pull_request_number: u64,
    candidate_id: &'a str,
    revision: &'a str,
    author: &'a str,
}

fn create_new_approval(
    implementer: &mut kiln_implementer::Implementer,
    parsed: &ApprovePrBody,
    ctx: &PrApprovalContext<'_>,
) -> Option<crate::gateway::core::Handled> {
    let (
        Some(repository),
        Some(pull_request_number),
        Some(candidate_id),
        Some(revision),
        Some(author),
    ) = (
        parsed.repository.as_deref(),
        parsed.pull_request_number,
        parsed.candidate_id.as_deref(),
        parsed.revision.as_deref(),
        parsed.author.as_deref(),
    )
    else {
        return None;
    };
    let fields = NewApprovalFields {
        repository,
        pull_request_number,
        candidate_id,
        revision,
        author,
    };
    Some(record_new_approval(implementer, &fields, parsed, ctx))
}

fn record_new_approval(
    implementer: &mut kiln_implementer::Implementer,
    fields: &NewApprovalFields<'_>,
    parsed: &ApprovePrBody,
    ctx: &PrApprovalContext<'_>,
) -> crate::gateway::core::Handled {
    if !matches!(
        ctx.approver_role,
        kiln_fleet_core::tokens::TokenRole::Admin | kiln_fleet_core::tokens::TokenRole::RepoWriter
    ) {
        return Err(crate::gateway::core::err_reply(
            403,
            "fleet_pr_approval_forbidden",
            "approver role must be admin or repo_writer",
        ));
    }
    let association = parsed
        .association
        .unwrap_or(kiln_fleet_core::tokens::AuthorAssociation::Contributor);
    let created = kiln_fleet_core::tokens::create_pr_approval(
        &kiln_fleet_core::tokens::CreatePrApprovalInput {
            repository: fields.repository,
            pull_request_number: fields.pull_request_number,
            candidate_id: fields.candidate_id,
            revision: fields.revision,
            author: fields.author,
            association,
            now_ms: ctx.now_ms,
        },
    )
    .map_err(crate::gateway::core::diag::mappers::pr_approval_diagnostic_error)?;
    let final_record = apply_initial_decision(created, fields.candidate_id, parsed, ctx)?;
    implementer
        .upsert_pr_approval(&final_record)
        .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
    crate::log::info(
        "api.pr_approval_recorded",
        serde_json::json!({
            "actor": ctx.machine,
            "approval_id": final_record.approval_id,
            "status": final_record.status,
            "candidate_id": final_record.candidate_id,
        }),
    );
    Ok(crate::http::Response::new(
        201,
        serde_json::json!({ "approval": final_record }),
    ))
}

fn enforce_approval_repo_scope(
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    repository: &str,
) -> Result<(), crate::gateway::core::ReplyErr> {
    if principal.token_id.is_none() || principal.is_admin() {
        return Ok(());
    }
    let trimmed = repository.trim();
    let permitted = !trimmed.is_empty()
        && principal
            .allowed_repos
            .iter()
            .any(|pattern| kiln_fleet_core::tokens::repo_matches_scope(trimmed, pattern));
    if !permitted {
        return Err(crate::gateway::core::err_reply(
            403,
            "fleet_token_repo_denied",
            format!(
                "api token `{}` is not authorized to approve PRs for repository `{repository}`",
                principal.display_name()
            ),
        ));
    }
    Ok(())
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn list_approvals(&self) -> crate::gateway::core::Handled {
        self.json_store_query("GET /v1/approvals", "approvals", |imp| {
            imp.list_pr_approvals()
        })
    }

    pub(in crate::gateway) fn approve_pr(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: ApprovePrBody = crate::gateway::core::diag::parse_body(body)?;
        // Never allow a bearer API token to inherit operator-machine Admin privilege
        // from `principal.machine` (e.g. loopback or operator Tailscale host).
        let approver_role = if principal.token_id.is_some() {
            principal.role
        } else if self.is_effective_operator(principal.machine.as_str()) {
            kiln_fleet_core::tokens::TokenRole::Admin
        } else {
            kiln_fleet_core::tokens::TokenRole::ReadOnly
        };
        let actor = if principal.token_id.is_some() {
            principal.display_name()
        } else {
            principal.machine.clone()
        };
        let mut pool = self.open("POST /v1/approvals/{id}/approve")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let approvals = implementer
            .list_pr_approvals()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let ctx = PrApprovalContext {
            machine: actor.as_str(),
            approver_role,
            now_ms,
        };
        if let Some(existing) = approvals
            .into_iter()
            .find(|record| record.approval_id == id)
        {
            enforce_approval_repo_scope(principal, &existing.repository)?;
            return decide_existing_approval(implementer, &existing, &parsed, &ctx);
        }
        if let Some(repository) = parsed.repository.as_deref() {
            enforce_approval_repo_scope(principal, repository)?;
        }
        if let Some(outcome) = create_new_approval(implementer, &parsed, &ctx) {
            return outcome;
        }
        Err(crate::gateway::core::err_reply(
            404,
            "fleet_pr_approval_unknown",
            "no such PR approval record",
        ))
    }
}
