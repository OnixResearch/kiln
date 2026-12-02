//! Blocking annotation gate and author feedback comparison tests.

use alloc::string::ToString;

fn assert_resolution_refusals(
    thread: &mut super::super::PlanThread,
    first: &crate::types::ContentId,
    revised: &crate::types::ContentId,
) {
    let mut by_author = super::fixtures::resolution("force", revised);
    by_author.reviewer = super::fixtures::AUTHOR.to_string();
    for (name, refused) in [
        ("old revision", super::fixtures::resolution("force", first)),
        ("advisory", super::fixtures::resolution("note", revised)),
        ("unknown", super::fixtures::resolution("absent", revised)),
        ("author", by_author),
    ] {
        assert!(
            thread
                .resolve(&super::fixtures::reviewers(), &refused)
                .is_err(),
            "{name} resolved"
        );
    }
}

fn seed_blocking_thread() -> (super::super::PlanThread, crate::types::ContentId) {
    let (mut thread, first) = super::fixtures::thread();
    assert_eq!(
        thread.gate(),
        Ok(super::super::PlanGate::Unreviewed {
            plan: first.clone()
        })
    );
    let blocking = super::fixtures::annotation(
        "force",
        &first,
        super::fixtures::region("push", None),
        super::super::PlanNote::Delete,
        true,
    );
    let advisory = super::fixtures::annotation(
        "note",
        &first,
        super::fixtures::region("types", None),
        super::fixtures::comment("Fine."),
        false,
    );
    for item in [&blocking, &advisory] {
        thread
            .annotate(&super::fixtures::reviewers(), item)
            .unwrap_or_else(|_| unreachable!());
    }
    (thread, first)
}

fn assert_post_resolution_acceptance_and_reblock(
    thread: &mut super::super::PlanThread,
    first: &crate::types::ContentId,
    revised: &crate::types::ContentId,
) {
    thread
        .resolve(
            &super::fixtures::reviewers(),
            &super::fixtures::resolution("force", revised),
        )
        .unwrap_or_else(|_| unreachable!());
    assert!(
        thread
            .resolve(
                &super::fixtures::reviewers(),
                &super::fixtures::resolution("force", revised),
            )
            .is_err(),
        "resolved twice"
    );
    assert_eq!(
        thread.gate(),
        Ok(super::super::PlanGate::Unreviewed {
            plan: revised.clone()
        })
    );
    assert!(
        thread
            .decide(
                &super::fixtures::reviewers(),
                &super::fixtures::decision(first, super::super::PlanVerdict::Accepted),
            )
            .is_err(),
        "an older revision was accepted"
    );
    assert_eq!(
        thread.decide(
            &super::fixtures::reviewers(),
            &super::fixtures::decision(revised, super::super::PlanVerdict::Accepted),
        ),
        Ok(super::super::PlanGate::Accepted {
            plan: revised.clone()
        })
    );
    // New blocking feedback after acceptance closes the gate again.
    let late = super::fixtures::annotation(
        "late",
        revised,
        super::fixtures::region("types", None),
        super::fixtures::comment("Wait."),
        true,
    );
    thread
        .annotate(&super::fixtures::reviewers(), &late)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        thread.gate(),
        Ok(super::super::PlanGate::Unresolved {
            annotations: alloc::vec!["late".to_string()],
        })
    );
}

// r[verify kiln.implementation.plan_review.scenario.blocked]
#[test]
fn acceptance_needs_every_blocking_annotation_resolved_on_the_latest_revision() {
    let work = super::fixtures::content('a');
    assert_eq!(
        super::super::PlanThread::default().gate(),
        Ok(super::super::PlanGate::NoPlan)
    );
    let (mut thread, first) = seed_blocking_thread();
    let blocked = super::super::PlanGate::Unresolved {
        annotations: alloc::vec!["force".to_string()],
    };
    assert_eq!(thread.gate(), Ok(blocked.clone()));
    assert_eq!(
        super::fixtures::code(thread.decide(
            &super::fixtures::reviewers(),
            &super::fixtures::decision(&first, super::super::PlanVerdict::Accepted),
        )),
        "implementation_plan_decision"
    );
    assert_eq!(
        thread.decide(
            &super::fixtures::reviewers(),
            &super::fixtures::decision(&first, super::super::PlanVerdict::ChangesRequested),
        ),
        Ok(blocked)
    );
    let second = super::fixtures::make_plan(
        &work,
        2,
        Some(first.clone()),
        &[("types", "Add the plan type.")],
    );
    let revised = thread
        .propose(&work, &second)
        .unwrap_or_else(|_| unreachable!());
    assert_resolution_refusals(&mut thread, &first, &revised);
    assert_post_resolution_acceptance_and_reblock(&mut thread, &first, &revised);
}

fn seed_feedback_thread(
    work: &crate::types::ContentId,
) -> (
    super::super::PlanThread,
    crate::types::ContentId,
    crate::types::ContentId,
) {
    let (mut thread, first) = super::fixtures::thread();
    let notes = [
        super::fixtures::annotation(
            "push",
            &first,
            super::fixtures::region("push", Some((0, 10))),
            super::super::PlanNote::Replace {
                text: "Push".to_string(),
            },
            true,
        ),
        super::fixtures::annotation(
            "merge",
            &first,
            super::fixtures::region("merge", None),
            super::super::PlanNote::Delete,
            true,
        ),
        super::fixtures::annotation(
            "types",
            &first,
            super::fixtures::region("types", None),
            super::fixtures::comment("Good."),
            false,
        ),
    ];
    for note in &notes {
        thread
            .annotate(&super::fixtures::reviewers(), note)
            .unwrap_or_else(|_| unreachable!());
    }
    let second = super::fixtures::make_plan(
        work,
        2,
        Some(first.clone()),
        &[
            ("types", "Add the plan type."),
            ("push", "Push each absent branch."),
            ("check", "Read every branch first."),
        ],
    );
    let revised = thread
        .propose(work, &second)
        .unwrap_or_else(|_| unreachable!());
    thread
        .resolve(
            &super::fixtures::reviewers(),
            &super::fixtures::resolution("push", &revised),
        )
        .unwrap_or_else(|_| unreachable!());
    (thread, first, revised)
}

// r[verify kiln.implementation.plan_review.scenario.revision]
#[test]
fn feedback_quotes_every_annotation_and_compares_the_revision() {
    let work = super::fixtures::content('a');
    let (thread, first, revised) = seed_feedback_thread(&work);
    let feedback = thread
        .feedback()
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        (feedback.plan.clone(), feedback.revision),
        (revised.clone(), 2)
    );
    assert_eq!(
        feedback.gate,
        super::super::PlanGate::Unresolved {
            annotations: alloc::vec!["merge".to_string()],
        }
    );
    let summary: alloc::vec::Vec<(&str, u32, &str, bool, Option<u32>)> = feedback
        .items
        .iter()
        .map(|item| {
            (
                item.annotation.as_str(),
                item.revision,
                item.quoted.as_str(),
                item.blocking,
                item.resolved_in,
            )
        })
        .collect();
    assert_eq!(
        summary,
        alloc::vec![
            ("push", 1, "Force-push", true, Some(2)),
            ("merge", 1, "Merge the stack.", true, None),
            ("types", 1, "Add the plan type.", false, None),
        ]
    );
    assert_eq!(
        feedback.comparison,
        Some(super::super::PlanComparison {
            previous: first.clone(),
            current: revised,
            kept: alloc::vec!["types".to_string()],
            changed: alloc::vec!["push".to_string()],
            added: alloc::vec!["check".to_string()],
            removed: alloc::vec!["merge".to_string()],
            reordered: false,
        })
    );
    let reordered = super::fixtures::make_plan(
        &work,
        2,
        Some(first.clone()),
        &[
            ("push", "Force-push every branch."),
            ("types", "Add the plan type."),
        ],
    );
    let original = super::fixtures::make_plan(&work, 1, None, &super::fixtures::FIRST);
    let comparison =
        super::super::compare_plans(&original, &reordered).unwrap_or_else(|_| unreachable!());
    assert!(comparison.reordered);
    assert_eq!(
        comparison.kept,
        alloc::vec!["push".to_string(), "types".to_string()]
    );
    assert_eq!(super::fixtures::identity(&original), first);
}
