fn spawn_status_racer(
    fixture: &super::super::helpers::Fixture,
    barrier: std::sync::Arc<std::sync::Barrier>,
    resolved: &serde_json::Value,
    number: usize,
    status: &str,
) -> super::super::helpers::TestResult<std::thread::JoinHandle<u16>> {
    let racer = fixture.workspace()?;
    let command = serde_json::to_vec(&super::super::helpers::set_status(
        &format!("race-{number}"),
        resolved,
        status,
    )?)?;
    Ok(std::thread::spawn(move || {
        barrier.wait();
        racer
            .response(
                "POST",
                "/api/work/commands",
                &command,
                kiln_web_service::engine::Role::Operator,
                super::super::helpers::ALICE,
                800,
            )
            .status
    }))
}

fn check_concurrent_moves(
    fixture: &super::super::helpers::Fixture,
    workspace: &kiln_web_service::work::Workspace,
    card: &serde_json::Value,
    resolved: &serde_json::Value,
) -> super::super::helpers::TestResult {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let writers = [
        spawn_status_racer(
            fixture,
            std::sync::Arc::clone(&barrier),
            resolved,
            0,
            "backlog",
        )?,
        spawn_status_racer(fixture, barrier, resolved, 1, "triage")?,
    ];
    let mut statuses = [0_u16; 2];
    for (slot, writer) in statuses.iter_mut().zip(writers) {
        *slot = writer.join().map_err(|_| "fixture writer panicked")?;
    }
    assert_eq!(
        statuses.iter().filter(|status| **status == 200).count(),
        1,
        "{statuses:?}"
    );
    assert!(
        statuses
            .iter()
            .all(|status| [200, 409, 503].contains(status))
    );
    let settled = super::super::helpers::body(&super::super::helpers::get(
        workspace,
        super::super::helpers::text(card, "/id")?,
        super::super::helpers::ALICE,
    ))?;
    let repository = fixture.repository()?;
    let head = repository.find_commit(git2::Oid::from_str(super::super::helpers::text(
        &settled, "/head",
    )?)?)?;
    assert_eq!(
        head.parent_id(0)?.to_string(),
        super::super::helpers::text(resolved, "/head")?
    );
    assert!(
        ["backlog", "triage"].contains(&super::super::helpers::text(&settled, "/fields/status")?)
    );
    Ok(())
}

// r[verify kiln.work.kanban.move.scenario.stale]
#[test]
fn stale_and_concurrent_moves_never_overwrite_a_newer_head() -> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let made = super::super::kit::board_fixture(&workspace)?;
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let card = made.review.clone();
    let mut fields = super::super::helpers::field(&card, "/fields")?.clone();
    super::super::helpers::set(
        &mut fields,
        "/title",
        serde_json::json!("Review docs (renamed)"),
    )?;
    let renamed = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::change(
            "bob-rename",
            &card,
            serde_json::json!({"type": "edit", "fields": fields}),
        )?,
        bob,
        500,
    )?)?;
    let stale = super::super::helpers::post(
        &workspace,
        &super::super::helpers::set_status("alice-stale", &card, "completed")?,
        alice,
        600,
    )?;
    assert_eq!(stale.status, 409);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&stale)?, "/code")?,
        "work_head_conflict"
    );
    let current = super::super::helpers::body(&super::super::helpers::get(
        &workspace,
        super::super::helpers::text(&card, "/id")?,
        alice,
    ))?;
    assert_eq!(
        super::super::helpers::field(&current, "/head")?,
        super::super::helpers::field(&renamed, "/head")?
    );
    assert_eq!(
        super::super::helpers::field(&current, "/fields/status")?,
        "review"
    );
    let resolved = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::set_status("alice-resolved", &current, "completed")?,
        alice,
        700,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&resolved, "/fields/title")?,
        "Review docs (renamed)"
    );
    check_concurrent_moves(&fixture, &workspace, &card, &resolved)?;
    Ok(())
}
