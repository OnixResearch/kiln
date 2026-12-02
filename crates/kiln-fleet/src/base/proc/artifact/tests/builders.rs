pub(super) fn build_work(
    base_commit: &str,
    profile_id: kiln_types::ContentId,
) -> Result<kiln_impl_core::ImplementationWork, String> {
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "operator".to_owned(),
        repository: "onix/kiln".to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            kiln_types::ExternalRef::new("git", "commit", base_commit)
                .map_err(|error| format!("{error:?}"))?,
        ),
        title: "Git AI preservation".to_owned(),
        requested_outcome: "preserve valid note".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "a".to_owned(),
            statement: "verified".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["src".to_owned()],
        permitted_effects: std::collections::BTreeSet::from([
            "write_source".to_owned(),
            kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: profile_id,
        budget: kiln_impl_core::WorkBudget {
            attempts: 1,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::GitHubIssue,
            source: kiln_types::ExternalRef::new("github", "issue", "onix/kiln#106")
                .map_err(|error| format!("{error:?}"))?,
            native_id: "onix/kiln#106".to_owned(),
            version: super::harness::content('1')?,
        }],
    })
}

pub(super) fn build_plan(
    work: &kiln_impl_core::ImplementationWork,
    attempt: &kiln_impl_core::ImplementationAttempt,
) -> Result<kiln_impl_core::ImplementationDispatchPlan, String> {
    Ok(kiln_impl_core::ImplementationDispatchPlan {
        schema: kiln_impl_core::DISPATCH_PLAN_SCHEMA.to_owned(),
        work_identity: work.identity().map_err(|error| format!("{error:?}"))?,
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        workspace: kiln_impl_core::DispatchWorkspace {
            identity: super::harness::content('c')?,
            isolation: kiln_impl_core::WorkspaceIsolation::InteractiveWorktree,
            network: true,
            credentials: true,
            projection: None,
        },
        provider_profile: kiln_types::ProviderProfileId::new(
            kiln_impl_core::INTERACTIVE_PROVIDER_PROFILE,
        )
        .map_err(|error| format!("{error:?}"))?,
        permitted_paths: work.permitted_paths.clone(),
        permitted_effects: work.permitted_effects.clone(),
        controls: kiln_impl_core::DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: 60,
        token_budget: 1_000,
        invocation_budget: 1,
        expected_output: super::harness::content('d')?,
        execution: None,
    })
}
