//! State transitions and feedback projection for a plan review thread.

use alloc::string::ToString;

impl super::model::PlanThread {
    /// Pin the next revision. An identical pinned plan is returned unchanged;
    /// any other duplicate, skipped or forked revision is refused.
    // r[impl kiln.implementation.plan_review.scenario.refused]
    pub fn propose(
        &mut self,
        work_identity: &crate::types::ContentId,
        plan: &super::model::ImplementationPlan,
    ) -> crate::types::CoreResult<crate::types::ContentId> {
        plan.validate()?;
        let identity = plan.identity()?;
        if self.plans.iter().any(|pinned| pinned == plan) {
            return Ok(identity);
        }
        let is_next_revision = match self.plans.last() {
            None => plan.revision == 1,
            Some(latest) => {
                latest.revision.checked_add(1) == Some(plan.revision)
                    && plan.previous.as_ref() == Some(&latest.identity()?)
            }
        };
        if &plan.work_identity != work_identity || !is_next_revision {
            return Err(super::diff::refusal(
                "implementation_plan_revision",
                "plan_review.plan",
                "plan must be the next revision of this exact work version's thread",
            ));
        }
        self.plans.push(plan.clone());
        Ok(identity)
    }

    /// Annotate a region of the latest revision.
    pub fn annotate(
        &mut self,
        reviewers: &alloc::collections::BTreeSet<alloc::string::String>,
        annotation: &super::model::PlanAnnotation,
    ) -> crate::types::CoreResult<()> {
        let latest = self.latest_for(&annotation.plan, reviewers, &annotation.reviewer)?;
        let is_bounded_note = match &annotation.note {
            super::model::PlanNote::Comment { text: note }
            | super::model::PlanNote::Replace { text: note } => super::diff::is_valid_text(note),
            super::model::PlanNote::Delete => annotation.region.span.is_none(),
        };
        if !super::diff::is_valid_name(&annotation.id)
            || self
                .annotations
                .iter()
                .any(|other| other.id == annotation.id)
            || self.annotations.len() >= super::model::MAX_PLAN_ANNOTATIONS
            || annotation.region.quote(latest).is_none()
            || !is_bounded_note
        {
            return Err(super::diff::refusal(
                "implementation_plan_annotation",
                "plan_review.annotation",
                "annotation needs a unique id, an existing region and a bounded note",
            ));
        }
        self.annotations.push(annotation.clone());
        Ok(())
    }

    /// Resolve one unresolved blocking annotation against the latest revision.
    pub fn resolve(
        &mut self,
        reviewers: &alloc::collections::BTreeSet<alloc::string::String>,
        resolution: &super::model::PlanResolution,
    ) -> crate::types::CoreResult<()> {
        self.latest_for(&resolution.plan, reviewers, &resolution.reviewer)?;
        let is_open = self
            .annotations
            .iter()
            .any(|annotation| annotation.id == resolution.annotation && annotation.blocking)
            && !self.is_resolved(&resolution.annotation);
        if !is_open {
            return Err(super::diff::refusal(
                "implementation_plan_resolution",
                "plan_review.resolution",
                "resolution must name one unresolved blocking annotation",
            ));
        }
        self.resolutions.push(resolution.clone());
        Ok(())
    }

    /// Accept or request changes on the latest revision. Acceptance is
    /// refused while any blocking annotation is unresolved.
    pub fn decide(
        &mut self,
        reviewers: &alloc::collections::BTreeSet<alloc::string::String>,
        decision: &super::model::PlanDecision,
    ) -> crate::types::CoreResult<super::model::PlanGate> {
        self.latest_for(&decision.plan, reviewers, &decision.reviewer)?;
        if self.decisions.len() >= super::model::MAX_PLAN_DECISIONS
            || (decision.verdict == super::model::PlanVerdict::Accepted
                && !self.unresolved().is_empty())
        {
            return Err(super::diff::refusal(
                "implementation_plan_decision",
                "plan_review.decision",
                "a plan with unresolved blocking annotations cannot be accepted",
            ));
        }
        self.decisions.push(decision.clone());
        self.gate()
    }

    // r[impl kiln.implementation.plan_review.scenario.blocked]
    pub fn gate(&self) -> crate::types::CoreResult<super::model::PlanGate> {
        let Some(latest) = self.plans.last() else {
            return Ok(super::model::PlanGate::NoPlan);
        };
        let unresolved = self.unresolved();
        if !unresolved.is_empty() {
            return Ok(super::model::PlanGate::Unresolved {
                annotations: unresolved,
            });
        }
        let plan = latest.identity()?;
        let verdict = self
            .decisions
            .iter()
            .rev()
            .find(|decision| decision.plan == plan)
            .map(|decision| decision.verdict);
        Ok(match verdict {
            None => super::model::PlanGate::Unreviewed { plan },
            Some(super::model::PlanVerdict::ChangesRequested) => {
                super::model::PlanGate::ChangesRequested { plan }
            }
            Some(super::model::PlanVerdict::Accepted) => super::model::PlanGate::Accepted { plan },
        })
    }

    /// Feedback for the author: every annotation with its region, quoted
    /// text and resolution, the gate, and the latest revision's comparison.
    // r[impl kiln.implementation.plan_review.scenario.revision]
    pub fn feedback(&self) -> crate::types::CoreResult<super::model::PlanFeedback> {
        let latest = self.plans.last().ok_or_else(super::diff::missing_plan)?;
        let mut items = alloc::vec::Vec::with_capacity(self.annotations.len());
        for annotation in &self.annotations {
            let (revision, quoted) = self
                .plans
                .iter()
                .find_map(|plan| {
                    if plan.identity().ok()? != annotation.plan {
                        return None;
                    }
                    let quoted = annotation.region.quote(plan)?;
                    Some((plan.revision, quoted.to_string()))
                })
                .ok_or_else(super::diff::missing_plan)?;
            let resolved_in = self
                .resolutions
                .iter()
                .find(|resolution| resolution.annotation == annotation.id)
                .and_then(|resolution| self.revision_of(&resolution.plan));
            items.push(super::model::PlanFeedbackItem {
                annotation: annotation.id.clone(),
                revision,
                reviewer: annotation.reviewer.clone(),
                region: annotation.region.clone(),
                quoted,
                note: annotation.note.clone(),
                blocking: annotation.blocking,
                resolved_in,
            });
        }
        let comparison = match self
            .plans
            .len()
            .checked_sub(2)
            .and_then(|index| self.plans.get(index))
        {
            Some(previous) => Some(super::diff::compare_plans(previous, latest)?),
            None => None,
        };
        Ok(super::model::PlanFeedback {
            work_identity: latest.work_identity.clone(),
            plan: latest.identity()?,
            revision: latest.revision,
            gate: self.gate()?,
            items,
            comparison,
        })
    }

    /// The latest revision, when `plan` pins it and `reviewer` may act on it.
    fn latest_for(
        &self,
        plan: &crate::types::ContentId,
        reviewers: &alloc::collections::BTreeSet<alloc::string::String>,
        reviewer: &str,
    ) -> crate::types::CoreResult<&super::model::ImplementationPlan> {
        let latest = self.plans.last().ok_or_else(super::diff::missing_plan)?;
        if &latest.identity()? != plan || !reviewers.contains(reviewer) || reviewer == latest.author
        {
            return Err(super::diff::refusal(
                "implementation_plan_reviewer",
                "plan_review.reviewer",
                "only a policy reviewer other than the author may act on the latest revision",
            ));
        }
        Ok(latest)
    }

    fn is_resolved(&self, annotation: &str) -> bool {
        self.resolutions
            .iter()
            .any(|resolution| resolution.annotation == annotation)
    }

    fn unresolved(&self) -> alloc::vec::Vec<alloc::string::String> {
        self.annotations
            .iter()
            .filter(|annotation| annotation.blocking && !self.is_resolved(&annotation.id))
            .map(|annotation| annotation.id.clone())
            .collect()
    }

    fn revision_of(&self, plan: &crate::types::ContentId) -> Option<u32> {
        self.plans
            .iter()
            .find(|pinned| pinned.identity().ok().as_ref() == Some(plan))
            .map(|pinned| pinned.revision)
    }
}
