//! Linear revision pinning and annotation region validation tests.

use alloc::string::ToString;

fn refused_proposals(
    work: &crate::types::ContentId,
    first: crate::types::ContentId,
    second_identity: crate::types::ContentId,
) -> [(&'static str, super::super::ImplementationPlan); 10] {
    let mut duplicate_steps = super::fixtures::make_plan(
        work,
        3,
        Some(second_identity.clone()),
        &super::fixtures::FIRST,
    );
    if let Some(step) = duplicate_steps.steps.get_mut(1) {
        step.id = "types".to_string();
    }
    let oversized_text = "x".repeat(super::super::MAX_PLAN_TEXT_BYTES + 1);
    let mut bad_schema = super::fixtures::make_plan(
        work,
        3,
        Some(second_identity.clone()),
        &super::fixtures::FIRST,
    );
    bad_schema.schema = "kiln.other.v1".to_string();
    [
        (
            "fork",
            super::fixtures::make_plan(work, 2, Some(first.clone()), &[("other", "Other.")]),
        ),
        (
            "skip",
            super::fixtures::make_plan(
                work,
                4,
                Some(second_identity.clone()),
                &super::fixtures::FIRST,
            ),
        ),
        (
            "wrong previous",
            super::fixtures::make_plan(work, 3, Some(first.clone()), &super::fixtures::FIRST),
        ),
        (
            "other work",
            super::fixtures::make_plan(
                &super::fixtures::content('b'),
                3,
                Some(second_identity.clone()),
                &super::fixtures::FIRST,
            ),
        ),
        (
            "first with previous",
            super::fixtures::make_plan(work, 1, Some(first), &super::fixtures::FIRST),
        ),
        ("duplicate steps", duplicate_steps),
        (
            "no steps",
            super::fixtures::make_plan(work, 3, Some(second_identity.clone()), &[]),
        ),
        (
            "blank step",
            super::fixtures::make_plan(work, 3, Some(second_identity.clone()), &[("types", "  ")]),
        ),
        (
            "oversized step",
            super::fixtures::make_plan(
                work,
                3,
                Some(second_identity),
                &[("types", oversized_text.as_str())],
            ),
        ),
        ("schema", bad_schema),
    ]
}

// r[verify kiln.implementation.plan_review.scenario.refused]
#[test]
fn plans_are_pinned_into_one_linear_thread_per_work_version() {
    let work = super::fixtures::content('a');
    let (mut thread, first) = super::fixtures::thread();
    let again = super::fixtures::make_plan(&work, 1, None, &super::fixtures::FIRST);
    assert_eq!(thread.propose(&work, &again), Ok(first.clone()));
    assert_eq!(thread.plans.len(), 1);
    let second = super::fixtures::make_plan(
        &work,
        2,
        Some(first.clone()),
        &[("types", "Add the plan type.")],
    );
    let second_identity = thread
        .propose(&work, &second)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_ne!(second_identity, first);
    let before = thread.clone();
    for (name, candidate) in refused_proposals(&work, first, second_identity) {
        assert!(thread.propose(&work, &candidate).is_err(), "{name} pinned");
        assert_eq!(thread, before, "{name} changed the thread");
    }
}

fn make_note_case(
    id: &str,
    plan: &crate::types::ContentId,
    step: &str,
    span: Option<(u32, u32)>,
    note: super::super::PlanNote,
) -> super::super::PlanAnnotation {
    super::fixtures::annotation(id, plan, super::fixtures::region(step, span), note, false)
}

fn comment_case(
    id: &str,
    plan: &crate::types::ContentId,
    step: &str,
    span: Option<(u32, u32)>,
) -> super::super::PlanAnnotation {
    make_note_case(id, plan, step, span, super::fixtures::comment("?"))
}

fn refused_annotations(
    first: &crate::types::ContentId,
    whole: super::super::PlanAnnotation,
) -> [(&'static str, super::super::PlanAnnotation); 10] {
    let mut by_author = make_note_case(
        "author",
        first,
        "push",
        None,
        super::fixtures::comment("Mine."),
    );
    by_author.reviewer = super::fixtures::AUTHOR.to_string();
    let mut outsider = by_author.clone();
    outsider.id = "outsider".to_string();
    outsider.reviewer = "someone".to_string();
    let partial_delete = super::fixtures::annotation(
        "partial",
        first,
        super::fixtures::region("push", Some((0, 5))),
        super::super::PlanNote::Delete,
        true,
    );
    let empty_replace = super::super::PlanNote::Replace {
        text: alloc::string::String::new(),
    };
    let blank = make_note_case("blank", first, "push", None, super::fixtures::comment(" "));
    let replace = make_note_case("replace", first, "push", None, empty_replace);
    [
        ("duplicate id", whole),
        (
            "missing step",
            comment_case("missing", first, "absent", None),
        ),
        (
            "span past the end",
            comment_case("past", first, "types", Some((0, 99))),
        ),
        (
            "empty span",
            comment_case("empty", first, "types", Some((3, 3))),
        ),
        ("partial deletion", partial_delete),
        ("blank comment", blank),
        ("empty replacement", replace),
        (
            "unknown plan",
            comment_case("unknown", &super::fixtures::content('c'), "push", None),
        ),
        ("plan author", by_author),
        ("reviewer outside the policy", outsider),
    ]
}

fn assert_unicode_and_stale_annotation_refusals(
    thread: &mut super::super::PlanThread,
    first: &crate::types::ContentId,
) {
    // A span must end on a character boundary.
    let mut accented = super::super::PlanThread::default();
    let unicode = super::fixtures::make_plan(
        &super::fixtures::content('a'),
        1,
        None,
        &[("step", "Résumé the work.")],
    );
    let pinned = accented
        .propose(&super::fixtures::content('a'), &unicode)
        .unwrap_or_else(|_| unreachable!());
    let split = make_note_case(
        "split",
        &pinned,
        "step",
        Some((0, 2)),
        super::fixtures::comment("?"),
    );
    assert!(
        accented
            .annotate(&super::fixtures::reviewers(), &split)
            .is_err()
    );
    // Only the latest revision is annotated.
    let second = super::fixtures::make_plan(
        &super::fixtures::content('a'),
        2,
        Some(first.clone()),
        &[("types", "Add the plan type.")],
    );
    thread
        .propose(&super::fixtures::content('a'), &second)
        .unwrap_or_else(|_| unreachable!());
    let stale = make_note_case("stale", first, "push", None, super::fixtures::comment("?"));
    assert!(
        thread
            .annotate(&super::fixtures::reviewers(), &stale)
            .is_err()
    );
}

// r[verify kiln.implementation.plan_review.scenario.refused]
#[test]
fn annotations_name_an_existing_region_of_the_latest_plan() {
    let (mut thread, first) = super::fixtures::thread();
    let whole = make_note_case(
        "whole",
        &first,
        "push",
        None,
        super::fixtures::comment("Why?"),
    );
    let span = super::fixtures::annotation(
        "span",
        &first,
        super::fixtures::region("push", Some((0, 10))),
        super::super::PlanNote::Replace {
            text: "Push".to_string(),
        },
        true,
    );
    let delete = super::fixtures::annotation(
        "delete",
        &first,
        super::fixtures::region("merge", None),
        super::super::PlanNote::Delete,
        true,
    );
    for accepted in [&whole, &span, &delete] {
        assert_eq!(
            thread.annotate(&super::fixtures::reviewers(), accepted),
            Ok(())
        );
    }
    let before = thread.clone();
    for (name, candidate) in refused_annotations(&first, whole) {
        assert!(
            thread
                .annotate(&super::fixtures::reviewers(), &candidate)
                .is_err(),
            "{name} admitted"
        );
        assert_eq!(thread, before, "{name} changed the thread");
    }
    assert_unicode_and_stale_annotation_refusals(&mut thread, &first);
}
