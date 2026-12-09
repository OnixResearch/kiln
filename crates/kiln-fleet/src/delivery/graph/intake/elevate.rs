//! Promotion of a single validated Cairn change into the durable work ledger.

struct PromoteBuildContext<'a> {
    project: &'a crate::projects::ProjectRecord,
    request: &'a super::PromoteCairnChangeRequest<'a>,
    actor: &'a str,
    verification_profile: &'a kiln_types::ContentId,
    checkout_head: Option<&'a str>,
}

fn build_work_at_revision(
    ctx: &PromoteBuildContext<'_>,
    revision: u64,
) -> Result<kiln_impl_core::ImplementationWork, super::super::fault::CairnDagError> {
    super::super::draft::build_promoted_cairn_work(
        ctx.project,
        super::super::draft::CairnPromoteWorkParams {
            change_id: ctx.request.change_id,
            summary: ctx.request.summary,
            priority: ctx.request.priority,
            permitted_paths: ctx.request.permitted_paths.clone(),
            interactive: ctx.request.interactive,
            budget_attempts: ctx.request.budget_attempts,
            base_commit: ctx.checkout_head,
            revision,
        },
        ctx.actor,
        ctx.verification_profile.clone(),
    )
}

fn select_promoted_work(
    ctx: &PromoteBuildContext<'_>,
    ledger: &kiln_impl_core::WorkLedger,
) -> Result<kiln_impl_core::ImplementationWork, super::super::fault::CairnDagError> {
    let probe = build_work_at_revision(ctx, 1)?;
    let canonical_key =
        probe
            .canonical_key()
            .map_err(|diag| super::super::fault::CairnDagError::InvalidInput {
                code: "work_invalid",
                message: format!("{}: {}", diag.code, diag.message),
            })?;
    let Some(prev) = ledger.get(&canonical_key) else {
        return Ok(probe);
    };
    let at_same_rev = build_work_at_revision(ctx, prev.revision)?;
    let is_same_identity = prev.identity().ok() == at_same_rev.identity().ok();
    if is_same_identity {
        Ok(at_same_rev)
    } else {
        build_work_at_revision(ctx, prev.revision.saturating_add(1))
    }
}

fn map_admit_error(err: String) -> super::super::fault::CairnDagError {
    if err.contains("implementation_unenrolled")
        || err.contains("work_invalid")
        || err.contains("permitted_path")
    {
        super::super::fault::CairnDagError::InvalidInput {
            code: "work_invalid",
            message: err,
        }
    } else {
        super::super::fault::CairnDagError::Internal {
            code: "cairn_promote_store",
            message: err,
        }
    }
}

/// Build the promoted [`kiln_impl_core::ImplementationWork`] using the leader's
/// local checkout git `HEAD` and current ledger state, without mutating SQLite.
///
/// # Errors
/// Returns [`super::super::fault::CairnDagError`] if actor enrollment or work
/// construction fails.
pub fn plan_promoted_cairn_work(
    project: &crate::projects::ProjectRecord,
    request: super::PromoteCairnChangeRequest<'_>,
    ledger: &kiln_impl_core::WorkLedger,
    enrolled_actors: &std::collections::BTreeSet<String>,
) -> Result<kiln_impl_core::ImplementationWork, super::super::fault::CairnDagError> {
    let checkout_head = project
        .checkout
        .as_deref()
        .and_then(super::super::shell::resolve_checkout_git_head);
    let verification_profile = match request.verification_profile.clone() {
        Some(profile) => profile,
        None => match ledger
            .current()
            .find(|existing| existing.repository == project.repository)
            .map(|existing| existing.verification_profile.clone())
        {
            Some(profile) => profile,
            None => super::super::draft::default_cairn_verification_profile()?,
        },
    };
    let actor = super::super::draft::resolve_enrolled_actor(enrolled_actors, request.caller_actor)?;
    let ctx = PromoteBuildContext {
        project,
        request: &request,
        actor: &actor,
        verification_profile: &verification_profile,
        checkout_head: checkout_head.as_deref(),
    };
    select_promoted_work(&ctx, ledger)
}

/// Admit a pre-built promoted [`kiln_impl_core::ImplementationWork`] into
/// `implementer` with zero local checkout or subprocess I/O.
///
/// # Errors
/// Returns [`super::super::fault::CairnDagError`] if work identity or admission fails.
pub fn admit_promoted_cairn_work(
    work: &kiln_impl_core::ImplementationWork,
    implementer: &mut kiln_implementer::Implementer,
) -> Result<(kiln_types::ContentId, kiln_impl_core::AdmissionDecision), super::super::fault::CairnDagError>
{
    let work_id =
        work.identity()
            .map_err(|diag| super::super::fault::CairnDagError::InvalidInput {
                code: "work_invalid",
                message: format!("{}: {}", diag.code, diag.message),
            })?;
    let decision = implementer.admit(work, None).map_err(map_admit_error)?;
    Ok((work_id, decision))
}

/// Promote one validated Cairn change into `implementer`'s durable `WorkLedger`,
/// resolving the checkout's exact git `HEAD` commit as `base` when available.
///
/// # Errors
/// Returns [`super::super::fault::CairnDagError`] if actor enrollment, work construction,
/// or ledger admission fails.
pub fn promote_cairn_change_work(
    project: &crate::projects::ProjectRecord,
    request: super::PromoteCairnChangeRequest<'_>,
    implementer: &mut kiln_implementer::Implementer,
    enrolled_actors: &std::collections::BTreeSet<String>,
) -> Result<
    (
        kiln_types::ContentId,
        kiln_impl_core::AdmissionDecision,
        kiln_impl_core::ImplementationWork,
    ),
    super::super::fault::CairnDagError,
> {
    let ledger =
        implementer
            .work()
            .map_err(|err| super::super::fault::CairnDagError::Internal {
                code: "cairn_promote_store",
                message: err,
            })?;
    let work = plan_promoted_cairn_work(project, request, &ledger, enrolled_actors)?;
    let (work_id, decision) = admit_promoted_cairn_work(&work, implementer)?;
    Ok((work_id, decision, work))
}
