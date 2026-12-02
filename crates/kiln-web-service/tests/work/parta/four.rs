use radicle_cob::change::Storage as _;

const MAX_CAUSAL_OPERATIONS: usize = 64;

fn spawn_comment_writer(
    fixture: &super::super::helpers::Fixture,
    barrier: std::sync::Arc<std::sync::Barrier>,
    record: &serde_json::Value,
    number: usize,
) -> super::super::helpers::TestResult<std::thread::JoinHandle<u16>> {
    let workspace = fixture.workspace()?;
    let command = serde_json::to_vec(&super::super::helpers::change(
        &format!("race-{number}"),
        record,
        serde_json::json!({"type": "comment", "body": format!("writer {number}"), "mentions": []}),
    )?)?;
    Ok(std::thread::spawn(move || {
        barrier.wait();
        workspace
            .response(
                "POST",
                "/api/work/commands",
                &command,
                kiln_web_service::engine::Role::Operator,
                super::super::helpers::ALICE,
                200,
            )
            .status
    }))
}

#[test]
fn competing_workspaces_never_overwrite_an_exact_head() -> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let first_workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    let record = super::super::helpers::accepted(super::super::helpers::post(
        &first_workspace,
        &super::super::helpers::create(
            "race-root",
            "issue",
            serde_json::json!({"title": "Concurrent"}),
        ),
        alice,
        100,
    )?)?;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let writers = [
        spawn_comment_writer(&fixture, std::sync::Arc::clone(&barrier), &record, 0)?,
        spawn_comment_writer(&fixture, barrier, &record, 1)?,
    ];
    let mut statuses = [0_u16; 2];
    for (slot, writer) in statuses.iter_mut().zip(writers) {
        *slot = writer.join().map_err(|_| "fixture writer panicked")?;
    }
    assert_eq!(statuses.iter().filter(|status| **status == 200).count(), 1);
    assert!(
        statuses
            .iter()
            .all(|status| [200, 409, 503].contains(status))
    );
    let observed = super::super::helpers::get(
        &first_workspace,
        super::super::helpers::text(&record, "/id")?,
        alice,
    );
    assert_eq!(observed.status, 200);
    assert_eq!(
        super::super::helpers::field(&super::super::helpers::body(&observed)?, "/comments")?
            .as_array()
            .ok_or("comments missing")?
            .len(),
        1
    );
    Ok(())
}

fn create_team_project_milestone(
    workspace: &kiln_web_service::work::Workspace,
) -> super::super::helpers::TestResult<[serde_json::Value; 3]> {
    let alice = super::super::helpers::ALICE;
    let team = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            "causal-team",
            "team",
            serde_json::json!({"title": "Team", "workflow": ["backlog", "doing", "done"]}),
        ),
        alice,
        500,
    )?)?;
    let project = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            "causal-project",
            "project",
            serde_json::json!({"title": "Project", "team": super::super::helpers::field(&team, "/id")?}),
        ),
        alice,
        500,
    )?)?;
    let milestone = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            "causal-milestone",
            "milestone",
            serde_json::json!({"title": "Milestone", "project": super::super::helpers::field(&project, "/id")?}),
        ),
        alice,
        500,
    )?)?;
    Ok([team, project, milestone])
}

fn create_causal_chain(
    workspace: &kiln_web_service::work::Workspace,
) -> super::super::helpers::TestResult<(serde_json::Value, serde_json::Value)> {
    let alice = super::super::helpers::ALICE;
    let [team, project, milestone] = create_team_project_milestone(workspace)?;
    let issue = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            "causal-issue",
            "issue",
            serde_json::json!({
                "title": "Related issue",
                "team": super::super::helpers::field(&team, "/id")?,
                "project": super::super::helpers::field(&project, "/id")?,
                "milestone": super::super::helpers::field(&milestone, "/id")?,
                "status": "doing"
            }),
        ),
        alice,
        500,
    )?)?;
    let issue_id = super::super::helpers::field(&issue, "/id")?;
    let private = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            "causal-personal",
            "personal",
            serde_json::json!({
                "title": "My selections",
                "personal": {
                    "watched": [issue_id], "favorites": [issue_id],
                    "read": {}, "reminders": {}
                }
            }),
        ),
        alice,
        500,
    )?)?;
    Ok((issue, private))
}

fn check_causal_sequence(repository: &git2::Repository) -> super::super::helpers::TestResult {
    let references =
        repository.references_glob("refs/namespaces/*/refs/cobs/xyz.onixresearch.work.*/*")?;
    let store = onix_radicle_cob_git_store::GitCobStore::new(repository);
    let mut ordered = Vec::new();
    for reference in references {
        if ordered.len() >= MAX_CAUSAL_OPERATIONS {
            return Err("exceeded causal operation test bound".into());
        }
        let reference = reference?;
        let head = reference.target().ok_or("target missing")?;
        let entry = store.load(head.into())?;
        let envelope: serde_json::Value = serde_json::from_slice(&entry.contents.head)?;
        ordered.push((
            super::super::helpers::field(&envelope, "/sequence")?
                .as_u64()
                .ok_or("sequence missing")?,
            head.to_string(),
            super::super::helpers::field(&envelope, "/previous_operation_head")?.clone(),
        ));
    }
    ordered.sort_by_key(|event| event.0);
    assert_eq!(
        ordered.first().ok_or("fixture sequence absent")?.2,
        serde_json::Value::Null
    );
    for pair in ordered.windows(2) {
        let prev = pair.first().ok_or("fixture sequence absent")?;
        let next = pair.get(1).ok_or("fixture sequence absent")?;
        assert_eq!(next.0, prev.0.saturating_add(1));
        assert_eq!(next.2, prev.1);
    }
    Ok(())
}

#[test]
fn same_millisecond_cross_object_dependencies_replay_in_signed_causal_order()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    let (issue, private) = create_causal_chain(&workspace)?;
    assert_eq!(
        super::super::helpers::field(&private, "/fields/personal/watched")?,
        &serde_json::json!([super::super::helpers::field(&issue, "/id")?])
    );
    let before = workspace.response(
        "GET",
        "/api/work",
        &[],
        kiln_web_service::engine::Role::Viewer,
        alice,
        500,
    );
    assert_eq!(before.status, 200);
    drop(workspace);
    let reopened = fixture.workspace()?;
    let after = reopened.response(
        "GET",
        "/api/work",
        &[],
        kiln_web_service::engine::Role::Viewer,
        alice,
        500,
    );
    assert_eq!(after.status, 200);
    assert_eq!(
        super::super::helpers::body(&after)?,
        super::super::helpers::body(&before)?
    );
    check_causal_sequence(&fixture.repository()?)?;
    Ok(())
}
