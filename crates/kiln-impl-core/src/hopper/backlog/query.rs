//! Ranking, eligibility, cycle detection, and plan-review queries on the work ledger.

use alloc::string::ToString;

impl super::store::WorkLedger {
    /// Ready work ordered by reviewed priority, then canonical identity.
    #[must_use]
    pub fn ranked(&self) -> alloc::vec::Vec<super::model::RankedWork> {
        let mut ready: alloc::vec::Vec<super::model::RankedWork> = self
            .current
            .values()
            .filter_map(|work| {
                let identity = work.identity().ok()?;
                let key = work.canonical_key().ok()?;
                matches!(
                    self.eligibility(work, &identity).ok()?,
                    super::model::Eligibility::Ready
                )
                .then_some(super::model::RankedWork {
                    identity,
                    canonical_key: key,
                    priority: work.priority,
                    terminal_policy: work.terminal_policy,
                })
            })
            .collect();
        ready.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.canonical_key.cmp(&right.canonical_key))
        });
        ready
    }

    /// Every retained work unit with its visible blocked reasons.
    pub fn eligibility_of(
        &self,
        canonical_key: &crate::types::ContentId,
    ) -> Option<super::model::Eligibility> {
        let work = self.get(canonical_key)?;
        let identity = work.identity().ok()?;
        self.eligibility(work, &identity).ok()
    }

    /// Apply one plan-review command. Acceptance records a decision only; a
    /// claim still needs ready work through the existing admission path. A
    /// refused command leaves the thread unchanged.
    // r[impl kiln.implementation.plan_review]
    pub fn apply_plan_review(
        &mut self,
        command: &crate::PlanReviewCommand,
    ) -> crate::types::CoreResult<crate::PlanReviewResult> {
        let work = match command {
            crate::PlanReviewCommand::Configure { policy } => {
                if let Some(policy) = policy {
                    policy.validate()?;
                }
                self.plan_review = policy.clone();
                return Ok(crate::PlanReviewResult::Configured);
            }
            crate::PlanReviewCommand::Propose { plan } => &plan.work_identity,
            crate::PlanReviewCommand::Annotate { work, .. }
            | crate::PlanReviewCommand::Resolve { work, .. }
            | crate::PlanReviewCommand::Decide { work, .. } => work,
        };
        let reviewers = self.selecting_reviewers(work)?;
        let mut thread = self
            .plan_threads
            .get(work.as_str())
            .cloned()
            .unwrap_or_default();
        let result = match command {
            crate::PlanReviewCommand::Configure { .. } => crate::PlanReviewResult::Configured,
            crate::PlanReviewCommand::Propose { plan } => crate::PlanReviewResult::Proposed {
                plan: thread.propose(work, plan)?,
            },
            crate::PlanReviewCommand::Annotate { annotation, .. } => {
                thread.annotate(&reviewers, annotation)?;
                crate::PlanReviewResult::Reviewed {
                    gate: thread.gate()?,
                }
            }
            crate::PlanReviewCommand::Resolve { resolution, .. } => {
                thread.resolve(&reviewers, resolution)?;
                crate::PlanReviewResult::Reviewed {
                    gate: thread.gate()?,
                }
            }
            crate::PlanReviewCommand::Decide { decision, .. } => {
                crate::PlanReviewResult::Reviewed {
                    gate: thread.decide(&reviewers, decision)?,
                }
            }
        };
        self.plan_threads.insert(work.as_str().to_string(), thread);
        Ok(result)
    }

    #[must_use]
    pub fn plan_review_policy(&self) -> Option<&crate::PlanReviewPolicy> {
        self.plan_review.as_ref()
    }

    #[must_use]
    pub fn plan_thread(&self, work: &crate::types::ContentId) -> Option<&crate::PlanThread> {
        self.plan_threads.get(work.as_str())
    }

    /// Feedback on the latest plan of one work version, for its author.
    pub fn plan_feedback(
        &self,
        work: &crate::types::ContentId,
    ) -> crate::types::CoreResult<crate::PlanFeedback> {
        self.plan_threads
            .get(work.as_str())
            .ok_or_else(|| {
                super::refusal(
                    "implementation_plan_missing",
                    "plan_review.work",
                    "the work version has no plan-review thread",
                )
            })?
            .feedback()
    }

    /// Reviewers of a configured policy that selects this exact current work.
    fn selecting_reviewers(
        &self,
        work: &crate::types::ContentId,
    ) -> crate::types::CoreResult<alloc::collections::BTreeSet<alloc::string::String>> {
        let policy = self.plan_review.as_ref().ok_or_else(|| {
            super::refusal(
                "implementation_plan_review_disabled",
                "plan_review.policy",
                "plan review is not configured",
            )
        })?;
        let is_selected = self.current.values().any(|current| {
            policy.selects(current) && current.identity().is_ok_and(|identity| &identity == work)
        });
        if !is_selected {
            return Err(super::refusal(
                "implementation_plan_work",
                "plan_review.work",
                "plan review needs a current work version that the policy selects",
            ));
        }
        Ok(policy.reviewers.clone())
    }

    pub(super) fn eligibility(
        &self,
        work: &super::model::ImplementationWork,
        identity: &crate::types::ContentId,
    ) -> crate::types::CoreResult<super::model::Eligibility> {
        let mut reasons = alloc::vec::Vec::with_capacity(work.dependencies.len().saturating_add(3));
        if work.acceptance.is_empty() {
            reasons.push(super::model::BlockReason::NoAcceptanceObligations);
        }
        for dependency in &work.dependencies {
            if dependency == &work.identity()? {
                reasons.push(super::model::BlockReason::DependencyCycle);
            } else if !self.current.values().any(|candidate| {
                candidate
                    .identity()
                    .is_ok_and(|candidate_identity| &candidate_identity == dependency)
            }) {
                reasons.push(super::model::BlockReason::MissingDependency {
                    identity: dependency.clone(),
                });
            }
        }
        if self.reaches_cycle(work)? {
            reasons.push(super::model::BlockReason::DependencyCycle);
        }
        if let Some(policy) = &self.plan_review
            && policy.selects(work)
        {
            let is_accepted = match self.plan_threads.get(identity.as_str()) {
                Some(thread) => matches!(thread.gate()?, crate::PlanGate::Accepted { .. }),
                None => false,
            };
            if !is_accepted {
                reasons.push(super::model::BlockReason::PlanNotAccepted);
            }
        }
        reasons.sort();
        reasons.dedup();
        Ok(if reasons.is_empty() {
            super::model::Eligibility::Ready
        } else {
            super::model::Eligibility::Blocked { reasons }
        })
    }

    fn reaches_cycle(
        &self,
        work: &super::model::ImplementationWork,
    ) -> crate::types::CoreResult<bool> {
        let mut pending: alloc::vec::Vec<crate::types::ContentId> = work.dependencies.clone();
        let mut seen = alloc::collections::BTreeSet::new();
        let start = work.identity()?;
        while let Some(identity) = pending.pop() {
            if identity == start {
                return Ok(true);
            }
            if !seen.insert(identity.as_str().to_string()) {
                continue;
            }
            if let Some(dependency) = self.current.values().find(|candidate| {
                candidate
                    .identity()
                    .is_ok_and(|candidate_identity| candidate_identity == identity)
            }) {
                pending.extend(dependency.dependencies.iter().cloned());
            }
        }
        Ok(false)
    }
}
