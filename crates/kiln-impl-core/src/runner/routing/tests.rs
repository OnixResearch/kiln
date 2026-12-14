mod lifecycle;
mod profiles;
mod seal;

use alloc::string::ToString;

pub(super) use crate::test_support::content_id as content;

pub(super) fn work() -> crate::ImplementationWork {
    crate::test_support::sample_work(
        "Dispatch work",
        "onix/kiln#45",
        "crates/kiln-core",
        Some(
            crate::types::ExternalRef::new("git", "commit", "base")
                .unwrap_or_else(|_| unreachable!()),
        ),
    )
}

pub(super) fn plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
) -> super::ImplementationDispatchPlan {
    super::ImplementationDispatchPlan {
        schema: super::DISPATCH_PLAN_SCHEMA.to_string(),
        work_identity: work.identity().unwrap_or_else(|_| unreachable!()),
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        workspace: super::DispatchWorkspace {
            identity: content('d'),
            isolation: super::WorkspaceIsolation::IsolatedSnapshot,
            network: false,
            credentials: false,
            projection: None,
        },
        provider_profile: crate::types::ProviderProfileId::new("lattice-implementation")
            .unwrap_or_else(|_| unreachable!()),
        permitted_paths: alloc::vec!["crates/kiln-core".to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        controls: super::DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: 60,
        token_budget: 10_000,
        invocation_budget: 10,
        expected_output: content('e'),
        execution: None,
    }
}

pub(super) fn interactive_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
) -> super::ImplementationDispatchPlan {
    let mut plan = plan(work, attempt);
    plan.workspace.isolation = super::WorkspaceIsolation::InteractiveWorktree;
    plan.workspace.network = true;
    plan.workspace.credentials = true;
    plan.provider_profile =
        crate::types::ProviderProfileId::new(super::INTERACTIVE_PROVIDER_PROFILE)
            .unwrap_or_else(|_| unreachable!());
    plan
}

pub(super) fn interactive_work() -> crate::ImplementationWork {
    let mut work = work();
    work.permitted_effects
        .insert(super::INTERACTIVE_AGENT_EFFECT.to_string());
    work
}
