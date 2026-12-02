//! Synthetic code-review change lifecycle seeding.

fn finalize_open_record(
    writer: &mut crate::state::critique::store::Writer<'_>,
    open: &serde_json::Value,
    passed_rev: &str,
) -> crate::app::Result<serde_json::Value> {
    let actor = crate::app::ACTOR;
    let revision = open
        .get("revisions")
        .ok_or("Review revisions absent")?
        .as_array()
        .and_then(|items| items.last())
        .ok_or("Current review revision absent")?;
    let draft_anchor = serde_json::json!({
        "revision": revision.get("id"),
        "base_commit": passed_rev,
        "file": "src/lib.rs",
        "side": "revision",
        "start_line": 1,
        "end_line": 1
    });
    let drafted = writer.command(
        Some(open),
        serde_json::json!({
            "type": "save_draft",
            "anchor": draft_anchor,
            "thread": null,
            "body": "Private draft: explain why this version is correct before publishing approval.",
            "blocking": false
        }),
        actor,
    )?;
    let open = drafted.get("change").ok_or("Review change absent")?.clone();
    let open = writer.change(
        &open,
        serde_json::json!({"type": "mark_reviewed", "file": "README.md", "reviewed": true}),
        actor,
    )?;
    writer.command(
        None,
        serde_json::json!({
            "type": "save_view",
            "name": "Needs discussion",
            "query": {"kind": "unresolved", "text": "", "status": "open"}
        }),
        actor,
    )?;
    Ok(open)
}

fn seed_open(
    writer: &mut crate::state::critique::store::Writer<'_>,
    passed_rev: &str,
    failed_rev: &str,
    next_rev: &str,
) -> crate::app::Result<serde_json::Value> {
    let target = crate::state::critique::TARGET_REF;
    let peer = crate::state::critique::PEER_PRINCIPAL;
    let actor = crate::app::ACTOR;
    let open = writer.create(&crate::state::critique::store::CreateSpec {
        commit: failed_rev,
        target,
        title: "Explain the version mismatch",
        is_wip: false,
        actor: peer,
    })?;
    let open = writer.change(
        &open,
        serde_json::json!({"type": "set_reviewer", "principal": actor, "role": "reviewer"}),
        peer,
    )?;
    let anchor = serde_json::json!({
        "revision": crate::state::critique::text(&open, "/revisions/0/id")?,
        "base_commit": passed_rev,
        "file": "src/lib.rs",
        "side": "revision",
        "start_line": 1,
        "end_line": 1
    });
    let open = writer.change(
        &open,
        serde_json::json!({
            "type": "start_thread",
            "anchor": anchor,
            "body": "Please make the manifest and version agree. The linked failing run illustrates the regression.",
            "blocking": true
        }),
        actor,
    )?;
    let thread = crate::state::critique::text(&open, "/threads/0/id")?.to_owned();
    let open = writer.change(
        &open,
        serde_json::json!({
            "type": "reply",
            "thread": thread,
            "body": "I retained the exact source and will upload a corrected revision."
        }),
        peer,
    )?;
    let open = writer.change(
        &open,
        serde_json::json!({"type": "upload", "commit": next_rev}),
        peer,
    )?;
    let open = writer.change(
        &open,
        serde_json::json!({"type": "vote", "value": "needs_revision"}),
        actor,
    )?;
    finalize_open_record(writer, &open, passed_rev)
}

fn seed_dependent_child(
    writer: &mut crate::state::critique::store::Writer<'_>,
    open: &serde_json::Value,
    next_rev: &str,
) -> crate::app::Result<serde_json::Value> {
    let actor = crate::app::ACTOR;
    let child = writer.create(&crate::state::critique::store::CreateSpec {
        commit: next_rev,
        target: crate::state::critique::TARGET_REF,
        title: "Dependent: document the revised version",
        is_wip: false,
        actor,
    })?;
    let current = open
        .get("revisions")
        .ok_or("Review revisions absent")?
        .as_array()
        .and_then(|items| items.last())
        .ok_or("Current revision absent")?;
    writer.change(
        &child,
        serde_json::json!({
            "type": "set_dependencies",
            "dependencies": [{
                "change": crate::state::critique::text(open, "/id")?,
                "revision": crate::state::critique::text(current, "/id")?
            }]
        }),
        actor,
    )
}

fn seed_secondary_records(
    writer: &mut crate::state::critique::store::Writer<'_>,
    open: &serde_json::Value,
    failed_rev: &str,
    next_rev: &str,
) -> crate::app::Result<(
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
)> {
    let target = crate::state::critique::TARGET_REF;
    let actor = crate::app::ACTOR;
    let wip = writer.create(&crate::state::critique::store::CreateSpec {
        commit: failed_rev,
        target,
        title: "Draft: release-note rendering",
        is_wip: true,
        actor,
    })?;
    let child = seed_dependent_child(writer, open, next_rev)?;
    let abandoned = writer.create(&crate::state::critique::store::CreateSpec {
        commit: failed_rev,
        target,
        title: "Abandoned: hide unknown outcomes",
        is_wip: false,
        actor,
    })?;
    let abandoned = writer.change(&abandoned, serde_json::json!({"type": "abandon"}), actor)?;
    let agent = writer
        .command(
            None,
            serde_json::json!({
                "type": "create",
                "commit": next_rev,
                "target_ref": target,
                "title": "Agent-authored example: readable evidence",
                "description": "Self-declared illustrative harness/model metadata, not a real model run.",
                "wip": true,
                "authorship": {"kind": "agent", "harness": "example-harness", "model": "example-model"}
            }),
            actor,
        )?
        .get("change")
        .ok_or("Review change absent")?
        .clone();
    Ok((wip, child, abandoned, agent))
}

pub(crate) fn seed_workspace(
    root: &std::path::Path,
    ci: &[kiln_core::change_review::CiFact],
) -> crate::app::Result<(
    kiln_web_service::code_review::Workspace,
    crate::state::critique::ChangeRecords,
)> {
    let passed = ci
        .iter()
        .find(|fact| fact.project == "checks" && fact.success && fact.full_run)
        .ok_or("Passing exact CI example absent")?;
    let failed = ci
        .iter()
        .find(|fact| {
            fact.project == "checks" && fact.checks.iter().any(|check| check.outcome == "fail")
        })
        .ok_or("Failed exact CI example absent")?;
    let next = ci
        .iter()
        .find(|fact| fact.project == "docs" && fact.success)
        .ok_or("Second review revision absent")?;
    let (workspace, base) = crate::state::critique::store::open_workspace(root, &passed.revision)?;
    let mut writer = crate::state::critique::store::Writer {
        workspace: &workspace,
        ci,
        sequence: 0,
        time: i64::try_from(crate::app::now_ms()?)? - 3_600_000,
    };
    let merged = crate::state::critique::store::seed_merged(&mut writer, &passed.revision)?;
    let open = seed_open(
        &mut writer,
        &passed.revision,
        &failed.revision,
        &next.revision,
    )?;
    let (wip, child, abandoned, agent) =
        seed_secondary_records(&mut writer, &open, &failed.revision, &next.revision)?;
    let queued = crate::state::critique::store::seed_queued(&mut writer, &passed.revision, base)?;
    Ok((
        workspace,
        crate::state::critique::ChangeRecords {
            open,
            wip,
            child,
            merged,
            abandoned,
            agent,
            queued,
        },
    ))
}
