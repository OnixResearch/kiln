//! Plan identity, policy validation, region quoting and step comparison.

impl super::model::PlanReviewPolicy {
    #[must_use]
    pub fn selects(&self, work: &crate::ImplementationWork) -> bool {
        self.repositories.contains(&work.repository)
    }

    pub(crate) fn validate(&self) -> crate::types::CoreResult<()> {
        let is_bounded = |values: &alloc::collections::BTreeSet<alloc::string::String>,
                          max: usize| {
            !values.is_empty()
                && values.len() <= max
                && values.iter().all(|value| is_valid_name(value))
        };
        if self.schema != super::model::PLAN_REVIEW_POLICY_SCHEMA
            || !is_bounded(&self.repositories, super::model::MAX_PLAN_REPOSITORIES)
            || !is_bounded(&self.reviewers, super::model::MAX_PLAN_REVIEWERS)
        {
            return Err(refusal(
                "implementation_plan_policy",
                "plan_review.policy",
                "plan-review policy needs bounded repositories and reviewers",
            ));
        }
        Ok(())
    }
}

impl super::model::ImplementationPlan {
    /// BLAKE3 over every field, in order.
    pub fn identity(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        let mut bytes = alloc::vec::Vec::new();
        crate::push_str(&mut bytes, super::model::PLAN_SCHEMA)?;
        crate::push_str(&mut bytes, self.work_identity.as_str())?;
        bytes.extend_from_slice(&self.revision.to_be_bytes());
        match &self.previous {
            Some(previous) => {
                bytes.push(1);
                crate::push_str(&mut bytes, previous.as_str())?;
            }
            None => bytes.push(0),
        }
        crate::push_str(&mut bytes, &self.author)?;
        let count = u32::try_from(self.steps.len()).map_err(|_| plan_refusal())?;
        bytes.extend_from_slice(&count.to_be_bytes());
        for step in &self.steps {
            crate::push_str(&mut bytes, &step.id)?;
            crate::push_str(&mut bytes, &step.text)?;
        }
        crate::content_identity(&bytes)
    }

    pub(super) fn step(&self, id: &str) -> Option<&super::model::PlanStep> {
        self.steps.iter().find(|step| step.id == id)
    }

    pub(super) fn validate(&self) -> crate::types::CoreResult<()> {
        let mut ids = alloc::collections::BTreeSet::new();
        if self.schema != super::model::PLAN_SCHEMA
            || !(1..=super::model::MAX_PLAN_REVISIONS).contains(&self.revision)
            || (self.revision == 1) != self.previous.is_none()
            || !is_valid_name(&self.author)
            || self.steps.is_empty()
            || self.steps.len() > super::model::MAX_PLAN_STEPS
            || !self.steps.iter().all(|step| {
                is_valid_name(&step.id) && is_valid_text(&step.text) && ids.insert(step.id.as_str())
            })
        {
            return Err(plan_refusal());
        }
        Ok(())
    }
}

impl super::model::PlanRegion {
    /// The region's text in `plan`, when the step and span exist there.
    pub(super) fn quote<'a>(&self, plan: &'a super::model::ImplementationPlan) -> Option<&'a str> {
        let step = plan.step(&self.step)?;
        match self.span {
            None => Some(step.text.as_str()),
            Some(span) if span.start < span.end => step
                .text
                .get(usize::try_from(span.start).ok()?..usize::try_from(span.end).ok()?),
            Some(_) => None,
        }
    }
}

pub fn compare_plans(
    previous: &super::model::ImplementationPlan,
    current: &super::model::ImplementationPlan,
) -> crate::types::CoreResult<super::model::PlanComparison> {
    let mut kept = alloc::vec::Vec::with_capacity(current.steps.len());
    let mut changed = alloc::vec::Vec::with_capacity(current.steps.len());
    let mut added = alloc::vec::Vec::with_capacity(current.steps.len());
    for step in &current.steps {
        match previous.step(&step.id) {
            Some(before) if before.text == step.text => kept.push(step.id.clone()),
            Some(_) => changed.push(step.id.clone()),
            None => added.push(step.id.clone()),
        }
    }
    let removed = previous
        .steps
        .iter()
        .filter(|step| current.step(&step.id).is_none())
        .map(|step| step.id.clone())
        .collect();
    let common = |plan: &super::model::ImplementationPlan,
                  other: &super::model::ImplementationPlan|
     -> alloc::vec::Vec<alloc::string::String> {
        plan.steps
            .iter()
            .filter(|step| other.step(&step.id).is_some())
            .map(|step| step.id.clone())
            .collect()
    };
    Ok(super::model::PlanComparison {
        previous: previous.identity()?,
        current: current.identity()?,
        kept,
        changed,
        added,
        removed,
        reordered: common(previous, current) != common(current, previous),
    })
}

pub(super) fn is_valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::model::MAX_PLAN_NAME_BYTES
        && !value.chars().any(char::is_control)
}

pub(super) fn is_valid_text(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= super::model::MAX_PLAN_TEXT_BYTES
        && !value
            .chars()
            .any(|character| character.is_control() && character != '\n')
}

pub(super) fn plan_refusal() -> crate::types::Diagnostic {
    refusal(
        "implementation_plan",
        "plan_review.plan",
        "plan needs its schema, a valid revision chain, a named author and bounded unique steps",
    )
}

pub(super) fn missing_plan() -> crate::types::Diagnostic {
    refusal(
        "implementation_plan_missing",
        "plan_review.plan",
        "the work version has no pinned plan",
    )
}

pub(super) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
