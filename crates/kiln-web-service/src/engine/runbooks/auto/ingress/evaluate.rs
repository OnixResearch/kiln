pub(super) struct UntrustedInfo {
    pub(super) reason: kiln_ci_core::untrusted::UntrustedReason,
    pub(super) number: u64,
    pub(super) head_repository: String,
    pub(super) exact: String,
}

pub(super) struct TriggerPlan {
    pub(super) revision: Option<String>,
    pub(super) candidate: Option<String>,
    pub(super) group: Vec<crate::automation::TriggerProfile>,
    pub(super) evaluation: Option<crate::monorepo::Evaluation>,
    pub(super) head: Option<(String, String)>,
    pub(super) untrusted_event: Option<UntrustedInfo>,
    pub(super) decisions: Vec<Option<kiln_ci_core::trigger_filter::FilterDecision>>,
    pub(super) pull_request_number: Option<u64>,
}

impl TriggerPlan {
    pub(super) fn ignored(
        registration: crate::automation::TriggerProfile,
        body_identity: String,
    ) -> Self {
        Self {
            revision: None,
            candidate: Some(body_identity),
            group: vec![registration],
            evaluation: None,
            head: None,
            untrusted_event: None,
            decisions: Vec::new(),
            pull_request_number: None,
        }
    }
}

struct GroupContext<'a> {
    project: &'a crate::profile::ProjectProfile,
    repository: &'a git2::Repository,
    group: &'a [crate::automation::TriggerProfile],
    exact: &'a str,
}

struct ChangeAnalysis {
    evaluation: Option<crate::monorepo::Evaluation>,
    head: Option<(String, String)>,
    decisions: Vec<Option<kiln_ci_core::trigger_filter::FilterDecision>>,
}

fn untrusted_info(
    event: &kiln_adapter_github::events::VerifiedEvent,
    exact: &str,
) -> Option<UntrustedInfo> {
    // r[impl kiln.untrusted.blocked]
    // Untrusted pull requests reach here only after trigger selection;
    // their runs are created blocked, bound to the exact commit.
    let (
        Some(reason),
        kiln_adapter_github::events::EventSelector::PullRequest {
            number,
            head_repository,
            ..
        },
    ) = (event.untrusted(), event.selector())
    else {
        return None;
    };
    Some(UntrustedInfo {
        reason,
        number: *number,
        head_repository: format!("{}/{}", head_repository.owner, head_repository.name),
        exact: exact.to_owned(),
    })
}

impl crate::engine::Engine {
    fn open_verified_commit(
        &self,
        registration: &crate::automation::TriggerProfile,
        event: &kiln_adapter_github::events::VerifiedEvent,
    ) -> Result<
        Result<
            (&crate::profile::ProjectProfile, git2::Repository, String),
            crate::engine::ApiResponse,
        >,
        String,
    > {
        let project = self
            .profile
            .projects
            .iter()
            .find(|p| p.id == registration.project_id)
            .ok_or("automation project missing")?;
        let repository = git2::Repository::open(&project.repository_path)
            .map_err(|_| "automation source unavailable")?;
        let current_id = repository
            .revparse_single(&registration.reference)
            .and_then(|v| v.peel_to_commit())
            .map_err(|_| "automation reference unavailable")?
            .id()
            .to_string();
        if current_id != event.revision().to_ascii_lowercase() {
            return crate::engine::api::error(409, "trigger_source_stale").map(Err);
        }
        Ok(Ok((project, repository, current_id)))
    }

    fn resolve_event_base(
        &self,
        ctx: &GroupContext<'_>,
        selector: &kiln_adapter_github::events::EventSelector,
    ) -> (Option<String>, Option<(String, String)>) {
        match selector {
            kiln_adapter_github::events::EventSelector::Push { reference } => {
                let head_key = super::super::head_key(ctx.project, reference);
                let base = self.state.automation.heads.get(&head_key).cloned();
                (base, Some((head_key, ctx.exact.to_owned())))
            }
            kiln_adapter_github::events::EventSelector::PullRequest { base_reference, .. } => (
                super::matchers::pull_request_base(ctx.repository, ctx.exact, base_reference),
                None,
            ),
        }
    }

    fn analyze_group_changes(
        &self,
        ctx: &GroupContext<'_>,
        event: &kiln_adapter_github::events::VerifiedEvent,
    ) -> Result<ChangeAnalysis, String> {
        let projects = ctx
            .group
            .iter()
            .map(|trigger| {
                self.profile
                    .projects
                    .iter()
                    .find(|p| p.id == trigger.project_id)
                    .ok_or("automation project missing")
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (base, head) = self.resolve_event_base(ctx, event.selector());
        // One diff serves project scopes and trigger path filters.
        let has_scoped_project = projects.iter().any(|p| p.scope.is_some());
        let changed =
            if has_scoped_project || crate::automod::filters::needs_changed_files(ctx.group) {
                crate::monorepo::changed_files(
                    ctx.repository,
                    base.as_deref(),
                    ctx.exact,
                    crate::monorepo::CHANGED_BOUNDS,
                )
            } else {
                kiln_ci_core::monorepo::ChangedFiles::Exact(std::collections::BTreeSet::new())
            };
        // Repositories without scoped projects keep today's behaviour exactly.
        let evaluation = if has_scoped_project {
            Some(crate::monorepo::evaluate_changed(
                &ctx.project.repository_path,
                &projects,
                &changed,
                ctx.exact,
            )?)
        } else {
            None
        };
        // r[impl kiln.triggers.evaluate]
        // Filters decide before any run, skip record or untrusted gate.
        let decisions = ctx
            .group
            .iter()
            .map(|trigger| {
                crate::automod::filters::decide(
                    trigger,
                    event.selector(),
                    event.pull_request_action(),
                    &changed,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ChangeAnalysis {
            evaluation,
            head,
            decisions,
        })
    }

    pub(super) fn inspect_trigger_event(
        &self,
        profile: &crate::automation::AutomationProfile,
        registration: &crate::automation::TriggerProfile,
        state: &crate::automation::RegistrationState,
        event: &kiln_adapter_github::events::VerifiedEvent,
    ) -> Result<Result<TriggerPlan, crate::engine::ApiResponse>, String> {
        let pull_request_number = match event.selector() {
            kiln_adapter_github::events::EventSelector::PullRequest { number, .. } => Some(*number),
            kiln_adapter_github::events::EventSelector::Push { .. } => None,
        };
        let is_selected = crate::automod::filters::selects(registration, state, event.selector());
        if !is_selected {
            return crate::engine::api::error(403, "trigger_source_unregistered").map(Err);
        }
        let (project, repository, exact) = match self.open_verified_commit(registration, event)? {
            Ok(triple) => triple,
            Err(response) => return Ok(Err(response)),
        };
        let mut group = Vec::with_capacity(profile.triggers.len());
        group.push(registration.clone());
        group.extend(super::matchers::sibling_triggers(
            profile,
            &self.state.automation.settings,
            &self.profile.projects,
            registration,
            event.selector(),
        )?);
        let analysis = self.analyze_group_changes(
            &GroupContext {
                project,
                repository: &repository,
                group: &group,
                exact: &exact,
            },
            event,
        )?;
        Ok(Ok(TriggerPlan {
            revision: Some(event.revision().to_owned()),
            candidate: Some(event.candidate_identity().as_str().to_string()),
            group,
            evaluation: analysis.evaluation,
            head: analysis.head,
            untrusted_event: untrusted_info(event, &exact),
            decisions: analysis.decisions,
            pull_request_number,
        }))
    }
}
