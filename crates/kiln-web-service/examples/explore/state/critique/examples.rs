//! Exploration catalog entries for seeded code-review changes.

fn change_link(change: &serde_json::Value) -> crate::app::Result<String> {
    Ok(format!(
        "/?page=code-review&review_change={}",
        crate::state::critique::text(change, "/id")?
    ))
}

fn multiple_revisions_case(
    open: &serde_json::Value,
    open_id: &str,
    from: &str,
    to: &str,
) -> crate::app::Result<crate::app::cases::Example> {
    Ok(crate::app::cases::Example::named(
        crate::app::cases::NamedEntry {
            case_id: "case.review.multiple-revisions".into(),
            recipe: ("explore.case.review.multiple-revisions".into(), "v1".into()),
            presentation: crate::app::cases::default_presentation(),
            interaction: crate::app::cases::full_interaction(),
            subjects: vec![
                ("review_change".into(), open_id.to_owned()),
                ("from_revision".into(), from.to_owned()),
                ("to_revision".into(), to.to_owned()),
            ],
            seeder_source: include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/examples/explore/state/critique/changes.rs"
            ))
            .to_vec(),
        },
        "Code review: multiple revisions",
        change_link(open)?,
        "Inspect the review change with multiple exact revisions and interdiff using actual seeded identities.",
    ))
}

fn secondary_entries(
    r: &crate::state::critique::ChangeRecords,
) -> crate::app::Result<Vec<crate::app::cases::Example>> {
    Ok(vec![
        crate::app::cases::Example::new(
            "WIP change owned by you",
            change_link(&r.wip)?,
            "Edit title/description, mark ready, contribute another exact local commit or abandon/restore the disposable change.",
        ),
        crate::app::cases::Example::new(
            "Review dependency stack",
            change_link(&r.child)?,
            "Inspect the pinned parent revision and why an open dependency blocks submission.",
        ),
        crate::app::cases::Example::new(
            "Submitted exact-CI candidate",
            change_link(&r.merged)?,
            "Inspect approvals, exact passing simulated CI and the locally submitted candidate. The target ref belongs only to this temporary repository.",
        ),
        crate::app::cases::Example::new(
            "Abandoned change and restore",
            change_link(&r.abandoned)?,
            "Read retained history and restore the local change without deleting its earlier state.",
        ),
        crate::app::cases::Example::new(
            "Self-declared agent authorship",
            change_link(&r.agent)?,
            "Inspect the illustrative harness/model declaration. It is not authenticated model execution.",
        ),
        crate::app::cases::Example::new(
            "Review merge-queue entry",
            change_link(&r.queued)?,
            "Inspect the queue registration and exact target; dequeue it locally. No production queue worker or remote forge is involved.",
        ),
    ])
}

pub(crate) fn for_changes(
    r: &crate::state::critique::ChangeRecords,
) -> crate::app::Result<Vec<crate::app::cases::Example>> {
    let open_id = crate::state::critique::text(&r.open, "/id")?;
    let revisions = r
        .open
        .get("revisions")
        .ok_or("Review revisions absent")?
        .as_array()
        .ok_or("Revisions absent")?;
    let from =
        crate::state::critique::text(revisions.first().ok_or("First revision absent")?, "/id")?;
    let to = crate::state::critique::text(revisions.last().ok_or("Revision absent")?, "/id")?;
    let mut examples = vec![
        crate::app::cases::Example::new(
            "Code review: exact revisions, discussion and submit requirements",
            change_link(&r.open)?,
            "You are the requested reviewer. Inspect failed/missing exact CI, blocking discussion, a private draft and viewed files; publish feedback or vote. No operator source is touched.",
        ),
        crate::app::cases::Example::new(
            "Interdiff: changes since the previous revision",
            format!("/?page=code-review&review_change={open_id}&review_interdiff={from}..{to}"),
            "Compare two exact review revisions with base movement removed. Switch unified/split, whitespace and structural diff modes.",
        ),
        crate::app::cases::Example::new(
            "Structural review and line permalinks",
            format!(
                "/?page=code-review&review_change={open_id}&review_revision={to}&review_file=src%2Flib.rs&review_mode=structural"
            ),
            "Inspect syntax-aware Rust changes, exact line anchors and the retained historical discussion.",
        ),
        crate::app::cases::Example::new(
            "Awaiting my review and personal saved review queries",
            "/?page=code-review&review_view=awaiting_review",
            "The operator is an assigned reviewer. Try saved Needs discussion, notifications and the personal review filters.",
        ),
    ];
    examples.extend(secondary_entries(r)?);
    examples.push(multiple_revisions_case(&r.open, open_id, from, to)?);
    Ok(examples)
}
