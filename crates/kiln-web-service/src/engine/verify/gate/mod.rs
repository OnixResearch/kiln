//! Untrusted pull-request runs in the web service: durable blocked gates,
//! operator approval, supersession, dispatch eligibility and stored-state
//! validation. Decisions come from the pure `kiln_ci_core::untrusted` core.

mod ops;

/// Run phase of an untrusted run before an operator approves its exact commit.
pub(crate) const AWAITING_APPROVAL: &str = "awaiting_approval";
/// Error code of an unapproved run superseded by a newer commit.
pub(crate) const SUPERSEDED: &str = "untrusted_superseded";
/// Principal id prefixes of interactive operators: the operator bearer token
/// and attested tailnet bindings. Automation, webhook and embedded principals
/// hold operator capabilities internally but never approve untrusted runs.
const INTERACTIVE_OPERATOR_IDS: [&str; 1] = ["local:operator"];
const INTERACTIVE_OPERATOR_PREFIXES: [&str; 1] = ["tailscale:"];

// r[impl kiln.untrusted.approval]
/// The single approver role: an interactive operator principal.
pub(crate) fn authority(
    principal: &crate::access::Principal,
) -> kiln_ci_core::untrusted::ApproverAuthority {
    match principal.role {
        crate::engine::Role::Viewer => kiln_ci_core::untrusted::ApproverAuthority::Viewer,
        crate::engine::Role::Worker => kiln_ci_core::untrusted::ApproverAuthority::Worker,
        crate::engine::Role::Operator
            if INTERACTIVE_OPERATOR_IDS.contains(&principal.id.as_str())
                || INTERACTIVE_OPERATOR_PREFIXES
                    .iter()
                    .any(|prefix| principal.id.starts_with(prefix)) =>
        {
            kiln_ci_core::untrusted::ApproverAuthority::Operator
        }
        crate::engine::Role::Operator => kiln_ci_core::untrusted::ApproverAuthority::Automation,
    }
}

/// Stored runs must keep the gate bound to the exact source and phase.
pub(crate) fn validate_stored(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    let Some(untrusted) = &run.untrusted else {
        if run.phase == AWAITING_APPROVAL {
            return Err("stored approval phase without untrusted gate".into());
        }
        return Ok(());
    };
    let exact = run.source.exact_revision.native_id.as_str();
    let rebuilt = kiln_ci_core::untrusted::UntrustedGate::new(
        untrusted.reason,
        untrusted.pull_request,
        untrusted.head_repository.clone(),
        untrusted.source_commit.clone(),
        untrusted.satisfies_required_ci,
    )
    .map_err(|_| "stored untrusted gate rejected")?;
    if rebuilt.source_commit != exact
        || untrusted
            .approval
            .as_ref()
            .is_some_and(|approval| approval.source_commit != exact)
    {
        return Err("stored untrusted gate source conflict".into());
    }
    let is_consistent = match run.phase.as_str() {
        AWAITING_APPROVAL => {
            untrusted.state() == kiln_ci_core::untrusted::UntrustedState::AwaitingApproval
        }
        "terminal" => true,
        _ => untrusted.may_dispatch(),
    };
    if !is_consistent {
        return Err("stored untrusted gate phase conflict".into());
    }
    Ok(())
}
