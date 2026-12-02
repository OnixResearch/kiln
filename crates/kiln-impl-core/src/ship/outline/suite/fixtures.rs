//! Shared fixtures for plan review unit tests.

use alloc::string::ToString;

pub(super) const REVIEWER: &str = "reviewer";
pub(super) const AUTHOR: &str = "agent";
pub(super) const REPOSITORY: &str = "onix/kiln";

pub(super) const FIRST: [(&str, &str); 3] = [
    ("types", "Add the plan type."),
    ("push", "Force-push every branch."),
    ("merge", "Merge the stack."),
];

pub(super) fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

pub(super) fn code<T: core::fmt::Debug>(
    result: crate::types::CoreResult<T>,
) -> alloc::string::String {
    match result {
        Ok(value) => alloc::format!("ok {value:?}"),
        Err(error) => error.code,
    }
}

pub(super) fn reviewers() -> alloc::collections::BTreeSet<alloc::string::String> {
    alloc::collections::BTreeSet::from([REVIEWER.to_string()])
}

pub(super) fn steps(pairs: &[(&str, &str)]) -> alloc::vec::Vec<super::super::PlanStep> {
    pairs
        .iter()
        .map(|(id, text)| super::super::PlanStep {
            id: (*id).to_string(),
            text: (*text).to_string(),
        })
        .collect()
}

pub(super) fn make_plan(
    work: &crate::types::ContentId,
    revision: u32,
    previous: Option<crate::types::ContentId>,
    pairs: &[(&str, &str)],
) -> super::super::ImplementationPlan {
    super::super::ImplementationPlan {
        schema: super::super::PLAN_SCHEMA.to_string(),
        work_identity: work.clone(),
        revision,
        previous,
        author: AUTHOR.to_string(),
        steps: steps(pairs),
    }
}

pub(super) fn identity(plan: &super::super::ImplementationPlan) -> crate::types::ContentId {
    plan.identity().unwrap_or_else(|_| unreachable!())
}

pub(super) fn region(step: &str, span: Option<(u32, u32)>) -> super::super::PlanRegion {
    super::super::PlanRegion {
        step: step.to_string(),
        span: span.map(|(start, end)| super::super::TextSpan { start, end }),
    }
}

pub(super) fn annotation(
    id: &str,
    plan: &crate::types::ContentId,
    region: super::super::PlanRegion,
    note: super::super::PlanNote,
    blocking: bool,
) -> super::super::PlanAnnotation {
    super::super::PlanAnnotation {
        id: id.to_string(),
        plan: plan.clone(),
        reviewer: REVIEWER.to_string(),
        region,
        note,
        blocking,
    }
}

pub(super) fn comment(text: &str) -> super::super::PlanNote {
    super::super::PlanNote::Comment {
        text: text.to_string(),
    }
}

pub(super) fn decision(
    plan: &crate::types::ContentId,
    verdict: super::super::PlanVerdict,
) -> super::super::PlanDecision {
    super::super::PlanDecision {
        plan: plan.clone(),
        reviewer: REVIEWER.to_string(),
        verdict,
    }
}

pub(super) fn resolution(
    annotation: &str,
    plan: &crate::types::ContentId,
) -> super::super::PlanResolution {
    super::super::PlanResolution {
        annotation: annotation.to_string(),
        plan: plan.clone(),
        reviewer: REVIEWER.to_string(),
    }
}

/// A thread holding revision 1 of `FIRST` for the work identity `content('a')`.
pub(super) fn thread() -> (super::super::PlanThread, crate::types::ContentId) {
    let mut thread = super::super::PlanThread::default();
    let first = make_plan(&content('a'), 1, None, &FIRST);
    let identity = thread
        .propose(&content('a'), &first)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    (thread, identity)
}
