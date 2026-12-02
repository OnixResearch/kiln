struct CrashFixture {
    change: serde_json::Value,
    request: serde_json::Value,
    operation_id: String,
    provider_request_ref: String,
    saved_request: git2::Oid,
}

fn rewind_sqlite_to_reserved_journal(
    fixture: &crate::codereview::env::Fixture,
    change: &serde_json::Value,
    operation_id: &str,
    revision: serde_json::Value,
    before: Vec<u8>,
) -> crate::codereview::env::TestResult {
    let connection = rusqlite::Connection::open(&fixture.profile.database)?;
    let id = crate::codereview::rpc::text(change, "/id")?;
    let journal_bytes: Vec<u8> = connection.query_row(
        "SELECT document FROM review_requests WHERE principal=?1 AND request_id='upload'",
        [crate::codereview::env::ALICE],
        |r| r.get(0),
    )?;
    let mut journal: serde_json::Value = serde_json::from_slice(&journal_bytes)?;
    let digest = crate::codereview::rpc::text(&journal, "/digest")?;
    let event = blake3::hash(&serde_json::to_vec(&serde_json::json!([
        "event",
        crate::codereview::env::ALICE,
        "upload",
        digest
    ]))?)
    .to_hex()
    .to_string();
    let mut policy = serde_json::to_value(&fixture.profile.policy)?;
    let policy_id = blake3::hash(&serde_json::to_vec(&fixture.profile.policy)?)
        .to_hex()
        .to_string();
    policy
        .as_object_mut()
        .ok_or("policy object")?
        .insert("id".into(), serde_json::json!(policy_id));
    let pending = serde_json::json!({
        "request": {"version": 1, "operation_id": operation_id, "repository_id": fixture.profile.provider.repository_id, "target_ref": crate::codereview::env::MAIN, "operation": {"kind": "register", "commit": fixture.second}, "signature": {"name": fixture.profile.signature_name, "email": fixture.profile.signature_email, "time_seconds": 1}},
        "actor": crate::codereview::env::ALICE,
        "facts": {"now_ms": 1000, "event_id": event, "policy": policy, "source": {"project": fixture.profile.project, "repository": fixture.profile.provider.repository_id, "target_ref": crate::codereview::env::MAIN, "commit": fixture.second, "base": fixture.base, "current_target": fixture.base, "immutable": true, "target_contains_commit": false, "target_is_ancestor": true, "target_ancestors": []}, "ci": [], "anchors": []},
        "completion": {"type": "register", "command": {"op": "upload", "change": id, "expected_revision": crate::codereview::rpc::field(change, "/revisions/0/id")?, "revision": revision}, "change": id},
        "origin_change": id
    });
    let map = journal.as_object_mut().ok_or("journal object")?;
    map.insert("pending".into(), pending);
    map.insert("response".into(), serde_json::Value::Null);
    // Simulate the real crash boundary: provider effect is durable, SQLite still
    // has the reserved exact request and pre-effect aggregate document.
    connection.execute("UPDATE review_state SET document=?1 WHERE id=1", [before])?;
    connection.execute(
        "UPDATE review_requests SET pending=1,document=?1 WHERE principal=?2 AND request_id='upload'",
        rusqlite::params![serde_json::to_vec(&journal)?, crate::codereview::env::ALICE],
    )?;
    Ok(())
}

fn prepare_crash_boundary(
    fixture: &crate::codereview::env::Fixture,
) -> crate::codereview::env::TestResult<CrashFixture> {
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, fixture, "create")?;
    let before: Vec<u8> = rusqlite::Connection::open(&fixture.profile.database)?.query_row(
        "SELECT document FROM review_state WHERE id=1",
        [],
        |r| r.get(0),
    )?;
    let request = crate::codereview::rpc::update(
        "upload",
        &change,
        serde_json::json!({"type": "upload", "commit": fixture.second}),
    )?;
    let uploaded = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        &workspace,
        &request,
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    let operation_id = crate::codereview::rpc::text(&uploaded, "/operation/operation_id")?;
    let uploaded_snapshot = crate::codereview::rpc::detail(
        &workspace,
        crate::codereview::rpc::field(&uploaded, "/change")?,
        crate::codereview::env::ALICE,
        &[],
    )?;
    let revision =
        crate::codereview::rpc::field(&uploaded_snapshot, "/change/revisions/1")?.clone();
    rewind_sqlite_to_reserved_journal(fixture, &change, &operation_id, revision, before)?;
    drop(workspace);
    let repository = git2::Repository::open_bare(&fixture.profile.provider.repository_path)?;
    let provider_request_ref = format!("refs/kiln/review-operations/{operation_id}/request");
    let saved_request = repository
        .find_reference(&provider_request_ref)?
        .target()
        .ok_or("request ref direct")?;
    repository.find_reference(&provider_request_ref)?.delete()?;
    Ok(CrashFixture {
        change,
        request,
        operation_id,
        provider_request_ref,
        saved_request,
    })
}

fn assert_uncertain_blocks_only_reserved_change(
    fixture: &crate::codereview::env::Fixture,
    restarted: &kiln_web_service::code_review::Workspace,
    crash: &CrashFixture,
) -> crate::codereview::env::TestResult {
    let root = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        restarted,
        "/api/code-review",
        crate::codereview::env::ALICE,
        &[],
    ))?;
    assert_eq!(
        crate::codereview::rpc::field(&root, "/changes/0/id")?,
        crate::codereview::rpc::field(&crash.change, "/id")?
    );
    let ambiguous = crate::codereview::rpc::detail(
        restarted,
        &crash.change,
        crate::codereview::env::ALICE,
        &[],
    )?;
    assert!(
        crate::codereview::rpc::field(&ambiguous, "/operations")?
            .as_array()
            .is_some_and(|ops| {
                ops.iter().any(|op| {
                    op.get("state").and_then(serde_json::Value::as_str) == Some("uncertain")
                })
            })
    );
    assert_eq!(
        crate::codereview::rpc::post(
            restarted,
            &crate::codereview::rpc::update(
                "reserved-edit",
                &crash.change,
                serde_json::json!({"type": "edit", "title": "Must not mutate reserved change", "description": ""}),
            )?,
            crate::codereview::env::ALICE,
            &[],
        )?
        .status,
        409
    );
    let unrelated = crate::codereview::rpc::create(restarted, fixture, "unrelated-create")?;
    let unrelated = crate::codereview::rpc::change_after(
        restarted,
        &unrelated,
        crate::codereview::rpc::Step {
            request: "unrelated-edit",
            action: serde_json::json!({"type": "edit", "title": "Unrelated history remains usable", "description": ""}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&unrelated, "/title")?,
        "Unrelated history remains usable"
    );
    Ok(())
}

#[test]
fn restart_reconciles_provider_applied_upload_from_reserved_journal_exactly_once()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let crash = prepare_crash_boundary(&fixture)?;
    let restarted = fixture.workspace()?;
    assert_uncertain_blocks_only_reserved_change(&fixture, &restarted, &crash)?;
    let repository = git2::Repository::open_bare(&fixture.profile.provider.repository_path)?;
    repository.reference(
        &crash.provider_request_ref,
        crash.saved_request,
        false,
        "restore exact request proof",
    )?;
    let recovered = crate::codereview::rpc::detail(
        &restarted,
        &crash.change,
        crate::codereview::env::ALICE,
        &[],
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&recovered, "/change/revisions/1/commit")?,
        &serde_json::json!(fixture.second)
    );
    assert!(
        crate::codereview::rpc::field(&recovered, "/change/revisions")?
            .as_array()
            .is_some_and(|revisions| revisions.len() == 2)
    );
    let replayed = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        &restarted,
        &crash.request,
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    assert_eq!(crate::codereview::rpc::field(&replayed, "/replayed")?, true);
    assert_eq!(
        crate::codereview::rpc::field(&replayed, "/operation/operation_id")?,
        &serde_json::json!(crash.operation_id)
    );
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.base);
    Ok(())
}
