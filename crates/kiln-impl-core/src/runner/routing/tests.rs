mod lifecycle;
mod profiles;
mod seal;

use alloc::string::ToString;

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn work() -> crate::ImplementationWork {
    crate::ImplementationWork {
        schema: crate::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision: 1,
        actor: "operator".to_string(),
        repository: "onix/kiln".to_string(),
        project: "kiln".to_string(),
        base: Some(
            crate::types::ExternalRef::new("git", "commit", "base")
                .unwrap_or_else(|_| unreachable!()),
        ),
        title: "Dispatch work".to_string(),
        requested_outcome: "implement".to_string(),
        acceptance: alloc::vec![crate::AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: alloc::vec::Vec::new(),
        permitted_paths: alloc::vec!["crates/kiln-core".to_string()],
        permitted_effects: alloc::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: content('9'),
        budget: crate::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::SourceRef {
            kind: crate::WorkSourceKind::GitHubIssue,
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#45")
                .unwrap_or_else(|_| unreachable!()),
            native_id: "onix/kiln#45".to_string(),
            version: content('1'),
        }],
    }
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
