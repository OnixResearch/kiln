//! Canonical Cairn implementation work fixtures admitted alongside the synthetic campaign.

/// The planning task's budget allows one attempt, so its failure is final.
const PLAN_ATTEMPTS: u8 = 1;
const TASK_ATTEMPTS: u8 = 2;
const ATTEMPT_MINUTES: u32 = 30;
const TASK_PRIORITY: u8 = 1;

/// One synthetic Cairn task as canonical implementation work.
fn build_item(
    native_id: &str,
    revision: u64,
    dependencies: Vec<kiln_core::types::ContentId>,
    attempts: u8,
) -> crate::app::Result<kiln_core::implementation::ImplementationWork> {
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.to_string(),
        revision,
        actor: crate::app::ACTOR.into(),
        repository: crate::state::camp::REPOSITORY.into(),
        project: "synthetic-cairn".into(),
        base: None,
        title: format!("Synthetic Cairn task {native_id}"),
        requested_outcome: "Synthetic implementation; no provider is contacted".into(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: format!("{native_id}#checks"),
            statement: "The synthetic task's checks pass".into(),
        }],
        dependencies,
        permitted_paths: vec!["synthetic".into()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_string()]),
        verification_profile: crate::state::camp::identity("synthetic-verification-profile")?,
        budget: kiln_core::implementation::WorkBudget {
            attempts,
            minutes_per_attempt: ATTEMPT_MINUTES,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: TASK_PRIORITY,
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: crate::state::camp::core_ok(kiln_core::types::ExternalRef::new(
                "cairn", "task", native_id,
            ))?,
            native_id: native_id.into(),
            version: crate::state::camp::identity(&format!(
                "synthetic-cairn-snapshot:{native_id}:{revision}"
            ))?,
        }],
    })
}

/// Canonical Cairn task work beside the synthetic campaign: A (planning) fails
/// its one attempt, B (assurance) depends on A's exact work identity, and C
/// (ready) is claimed at revision 1, superseded by revision 2 and claimed again
/// while the campaign member still binds revision 1. D (lifecycle) stays a
/// completion-only selection without canonical work.
pub(crate) struct Fixture {
    pub(crate) plan: kiln_core::implementation::ImplementationWork,
    pub(crate) review: kiln_core::implementation::ImplementationWork,
    pub(crate) build_v1: kiln_core::implementation::ImplementationWork,
    pub(crate) build_v2: kiln_core::implementation::ImplementationWork,
}

impl Fixture {
    pub(crate) fn new() -> crate::app::Result<Self> {
        let plan = build_item("synthetic-planning/task-plan", 1, Vec::new(), PLAN_ATTEMPTS)?;
        let review = build_item(
            "synthetic-assurance/task-review",
            1,
            vec![crate::state::camp::core_ok(plan.identity())?],
            TASK_ATTEMPTS,
        )?;
        Ok(Self {
            plan,
            review,
            build_v1: build_item("synthetic-ready/task-build", 1, Vec::new(), TASK_ATTEMPTS)?,
            build_v2: build_item("synthetic-ready/task-build", 2, Vec::new(), TASK_ATTEMPTS)?,
        })
    }

    /// Admit and drive the work through the real canonical owner. Admission
    /// order decides each claim: the failed plan's budget is spent, and the
    /// review task is admitted last so nothing claims it.
    pub(crate) fn seed(&self, database: &std::path::Path) -> crate::app::Result {
        let now = crate::app::now_ms()?;
        let mut implementer = kiln_implementer::Implementer::open_with_local_operator(
            database,
            kiln_core::implementation::Enrollment {
                repositories: std::collections::BTreeSet::from([
                    crate::state::camp::REPOSITORY.to_string()
                ]),
                actors: std::collections::BTreeSet::from([crate::app::ACTOR.to_string()]),
            },
            "example-operator",
        )?;
        let claim = |imp: &mut kiln_implementer::Implementer,
                     work: &kiln_core::implementation::ImplementationWork|
         -> crate::app::Result<_> {
            let attempt = imp
                .claim_next(now, kiln_core::implementation::DEFAULT_LEASE_MS)?
                .ok_or("synthetic work was not claimed")?;
            if attempt.work_identity != crate::state::camp::core_ok(work.identity())? {
                return Err("synthetic claim selected other work".into());
            }
            Ok(attempt)
        };
        implementer.admit(&self.plan, None)?;
        let plan = claim(&mut implementer, &self.plan)?;
        implementer.fail(
            &plan.identity,
            plan.fence,
            now,
            kiln_core::implementation::FailureClass::Implementation,
            "synthetic plan attempt failed its own checks",
        )?;
        implementer.admit(&self.build_v1, None)?;
        claim(&mut implementer, &self.build_v1)?;
        implementer.admit_with_supersession(
            &self.build_v2,
            None,
            kiln_core::implementation::SupersessionRule::AbortActive,
            now,
        )?;
        claim(&mut implementer, &self.build_v2)?;
        implementer.admit(&self.review, None)?;
        Ok(())
    }
}
