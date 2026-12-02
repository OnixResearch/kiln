use radicle_cob::change::Storage as _;

fn create_and_mutate_issue(
    workspace: &kiln_web_service::work::Workspace,
    command: &serde_json::Value,
) -> super::super::helpers::TestResult<(serde_json::Value, serde_json::Value)> {
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let first = super::super::helpers::accepted(super::super::helpers::post(
        workspace, command, alice, 100,
    )?)?;
    assert_eq!(super::super::helpers::field(&first, "/created_by")?, alice);
    let comment_cmd = super::super::helpers::change(
        "comment-one",
        &first,
        serde_json::json!({"type": "comment", "body": "Please review", "mentions": [bob]}),
    )?;
    let commented = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &comment_cmd,
        alice,
        200,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&commented, "/comments/0/author")?,
        alice
    );
    let react_cmd = super::super::helpers::change(
        "reaction-one",
        &commented,
        serde_json::json!({
            "type": "react",
            "comment": "message:comment-one",
            "emoji": "👍",
            "active": true
        }),
    )?;
    let reacted = super::super::helpers::accepted(super::super::helpers::post(
        workspace, &react_cmd, bob, 250,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&reacted, "/comments/0/reactions/👍")?,
        &serde_json::json!([bob])
    );
    let update_cmd = super::super::helpers::change(
        "update-one",
        &reacted,
        serde_json::json!({"type": "update", "body": "Progress is retained", "mentions": []}),
    )?;
    let updated = super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &update_cmd,
        alice,
        300,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&updated, "/updates/0/body")?,
        "Progress is retained"
    );
    Ok((first, updated))
}

fn check_replay_and_conflicts(
    reopened: &kiln_web_service::work::Workspace,
    command: &serde_json::Value,
    first: &serde_json::Value,
    updated: &serde_json::Value,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let observed = super::super::helpers::get(
        reopened,
        super::super::helpers::text(updated, "/id")?,
        alice,
    );
    assert_eq!(observed.status, 200);
    assert_eq!(&super::super::helpers::body(&observed)?, updated);
    let replay = super::super::helpers::post(reopened, command, alice, 900)?;
    assert_eq!(replay.status, 200);
    let replay_body = super::super::helpers::body(&replay)?;
    assert_eq!(
        super::super::helpers::field(&replay_body, "/replayed")?,
        true
    );
    assert_eq!(
        super::super::helpers::field(&replay_body, "/object")?,
        first
    );
    let mut altered = command.clone();
    *altered
        .pointer_mut("/action/fields/title")
        .ok_or("fixture field absent")? = serde_json::json!("Changed duplicate payload");
    assert_eq!(
        super::super::helpers::post(reopened, &altered, alice, 900)?.status,
        409
    );
    assert_eq!(
        super::super::helpers::post(reopened, command, bob, 900)?.status,
        409
    );
    let stale_cmd = super::super::helpers::change(
        "stale",
        first,
        serde_json::json!({"type": "comment", "body": "Stale write", "mentions": []}),
    )?;
    assert_eq!(
        super::super::helpers::post(reopened, &stale_cmd, alice, 900)?.status,
        409
    );
    Ok(())
}

#[test]
fn native_signed_history_survives_restart_and_replay_returns_original_result()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let repository = fixture.repository()?;
    let original_head = repository.head()?.target();
    let original_config = std::fs::read(fixture.profile.git_directory.join("config"))?;
    let original_head_file = std::fs::read(fixture.profile.git_directory.join("HEAD"))?;
    let untouched = repository
        .find_reference("refs/foreign/preexisting")?
        .target();
    let workspace = fixture.workspace()?;
    let command = super::super::helpers::create(
        "issue-one",
        "issue",
        serde_json::json!({"title": "Durable issue", "description": "Native signed data"}),
    );
    let (first, updated) = create_and_mutate_issue(&workspace, &command)?;
    drop(workspace);
    let reopened = fixture.workspace()?;
    check_replay_and_conflicts(&reopened, &command, &first, &updated)?;

    let refs = repository
        .references_glob("refs/namespaces/*/refs/cobs/xyz.onixresearch.work.issue/*")?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(refs.len(), 1);
    let store = onix_radicle_cob_git_store::GitCobStore::new(&repository);
    let tip = refs
        .first()
        .ok_or("fixture sequence absent")?
        .target()
        .ok_or("missing native target")?;
    let entry = store.load(tip.into())?;
    assert!(entry.valid_signatures());
    let envelope: serde_json::Value = serde_json::from_slice(&entry.contents.head)?;
    assert_eq!(
        super::super::helpers::field(&envelope, "/operation/actor")?,
        super::super::helpers::ALICE
    );
    assert_ne!(entry.author().to_string(), super::super::helpers::ALICE);
    assert_eq!(repository.head()?.target(), original_head);
    assert_eq!(
        repository
            .find_reference("refs/foreign/preexisting")?
            .target(),
        untouched
    );
    assert_eq!(
        std::fs::read(fixture.profile.git_directory.join("config"))?,
        original_config
    );
    assert_eq!(
        std::fs::read(fixture.profile.git_directory.join("HEAD"))?,
        original_head_file
    );
    Ok(())
}

#[test]
fn revoking_a_writer_preserves_signed_history_and_denies_new_commands()
-> super::super::helpers::TestResult {
    let mut fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    let bob = super::super::helpers::BOB;
    let created = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::create(
            "before-revocation",
            "issue",
            serde_json::json!({"title": "Retained prior admission"}),
        ),
        alice,
        100,
    )?)?;
    drop(workspace);
    fixture
        .profile
        .write_principals
        .retain(|actor| actor != alice);
    let reopened = fixture.workspace()?;
    let id = super::super::helpers::text(&created, "/id")?;
    let observed = super::super::helpers::get(&reopened, id, bob);
    assert_eq!(observed.status, 200);
    assert_eq!(super::super::helpers::body(&observed)?, created);
    let revoked_cmd = super::super::helpers::create(
        "revoked-command",
        "issue",
        serde_json::json!({"title": "Must not be written"}),
    );
    assert_eq!(
        super::super::helpers::post(&reopened, &revoked_cmd, alice, 200)?.status,
        403
    );
    let comment_cmd = super::super::helpers::change(
        "retained-writer",
        &created,
        serde_json::json!({"type": "comment", "body": "History remains usable", "mentions": []}),
    )?;
    let commented = super::super::helpers::accepted(super::super::helpers::post(
        &reopened,
        &comment_cmd,
        bob,
        200,
    )?)?;
    assert_eq!(
        super::super::helpers::field(&commented, "/comments/0/author")?,
        bob
    );
    assert_eq!(
        super::super::helpers::field(&commented, "/fields/title")?,
        super::super::helpers::field(&created, "/fields/title")?
    );
    Ok(())
}
