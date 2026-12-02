//! Exploration catalog entries for seeded work, planning, triage, and saved views.

fn primary_entries(
    r: &crate::state::work::SeededRecords,
) -> crate::app::Result<Vec<crate::app::cases::Example>> {
    let id = crate::state::work::record_id;
    let detail = crate::state::work::detail_href;
    Ok(vec![
        crate::app::cases::Example::new(
            "Issues: discussion, mentions, reactions and exact CI",
            detail("work", &r.issue)?,
            "Open the issue, follow its failing CI run, add a comment or reaction, edit fields and inspect its retained history.",
        ),
        crate::app::cases::Example::new(
            "My inbox: assignments, mentions, watching and due reminders",
            "/?page=inbox",
            "The synthetic operator has unread assigned/mentioned/watched work and a due reminder. Mark an item read or change its attention preferences.",
        ),
        crate::app::cases::Example::new(
            "Planning: initiative to project to milestone and cycle",
            "/?page=planning",
            "Browse all planning kinds and their related issues; planning projects remain distinct from CI projects.",
        ),
        crate::app::cases::Example::new(
            "Requests & triage: incoming, accepted and declined",
            detail("triage", &r.request)?,
            "Triage the nightly-digest request. Its original customer and source remain retained.",
        ),
        crate::app::cases::Example::new(
            "Saved views: private, shared and favorites",
            "/?page=workviews",
            "Open a private list or shared board, modify filters and save your own local view.",
        ),
        crate::app::cases::Example::new(
            "Status board: custom lanes and safe card moves",
            format!("/?page=work&work_view={}", id(&r.board)?),
            "Move a card with Move… or M; custom review/blocked lanes belong to the example team. A move is not CI completion.",
        ),
        crate::app::cases::Example::new(
            "CI-project board: linked and unlinked work",
            format!("/?page=work&work_view={}", id(&r.ci_board)?),
            "Group issues by their actual retained run links. Unlinked issues stay in a separate lane; no CI fact is invented.",
        ),
        crate::app::cases::Example::new(
            "Private saved list",
            format!("/?page=work&work_view={}", id(&r.private)?),
            "Inspect the synthetic operator's assigned work, sorted by priority.",
        ),
    ])
}

fn planning_entries(
    r: &crate::state::work::SeededRecords,
) -> crate::app::Result<Vec<crate::app::cases::Example>> {
    let id = crate::state::work::record_id;
    let planning_items = [
        (
            "Initiative and its planning relationships",
            "initiative",
            &r.initiative,
            "Open the initiative and follow its project and issue relationships.",
        ),
        (
            "Planning project, milestone and progress",
            "project",
            &r.project,
            "Inspect due dates, progress and linked planning objects.",
        ),
        (
            "Milestone and child issues",
            "milestone",
            &r.milestone,
            "Browse the release milestone and its linked issues.",
        ),
        (
            "Current cycle and team workflow",
            "cycle",
            &r.cycle,
            "Inspect the two-week cycle and its associated work.",
        ),
        (
            "Team with custom workflow statuses",
            "team",
            &r.team,
            "Inspect and edit the example team's review and blocked states.",
        ),
    ];
    planning_items
        .into_iter()
        .map(|(title, kind, record, note)| {
            Ok(crate::app::cases::Example::new(
                title,
                format!("/?page=planning&work_kind={kind}&work_id={}", id(record)?),
                note,
            ))
        })
        .collect()
}

fn issue_entries(
    r: &crate::state::work::SeededRecords,
) -> crate::app::Result<Vec<crate::app::cases::Example>> {
    let detail = crate::state::work::detail_href;
    let issue_items = [
        (
            "Issue relationships: parent and subissue",
            &r.child,
            "Follow the parent issue, milestone and failing CI result.",
        ),
        (
            "Blocked issue and dependency",
            &r.blocked,
            "Inspect its blocker, due reminder and project relationship.",
        ),
        (
            "Completed issue with passing CI",
            &r.completed,
            "Planning completion and retained CI success remain separate facts.",
        ),
        (
            "Snoozed issue with due date",
            &r.snoozed,
            "Inspect a snoozed issue without losing its future due date.",
        ),
        (
            "Duplicate issue keeps its canonical relationship",
            &r.duplicate,
            "Follow the original issue rather than dropping duplicate history.",
        ),
        (
            "Attention preferences and favorites",
            &r.personal,
            "Inspect watched items, favorite views and a retained due reminder.",
        ),
    ];
    issue_items
        .into_iter()
        .map(|(title, record, note)| {
            Ok(crate::app::cases::Example::new(
                title,
                detail("work", record)?,
                note,
            ))
        })
        .collect()
}

pub(crate) fn build(
    r: &crate::state::work::SeededRecords,
) -> crate::app::Result<Vec<crate::app::cases::Example>> {
    let detail = crate::state::work::detail_href;
    let mut examples = primary_entries(r)?;
    examples.extend(planning_entries(r)?);
    examples.extend(issue_entries(r)?);
    examples.push(crate::app::cases::Example::new(
        "Accepted request retains its original source",
        detail("triage", &r.accepted_request)?,
        "Inspect ownership and planning linkage after triage.",
    ));
    examples.push(crate::app::cases::Example::new(
        "Declined request retains its reason",
        detail("triage", &r.declined)?,
        "Read why unknown cannot be silently relabeled as failure.",
    ));
    Ok(examples)
}
