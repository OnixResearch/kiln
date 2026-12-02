fn assert_structural_lib_rows(
    line: &serde_json::Value,
    files: &[serde_json::Value],
) -> super::env::TestResult {
    let lib = files
        .iter()
        .find(|f| f.get("path") == Some(&serde_json::json!("lib.rs")))
        .ok_or("lib.rs")?;
    assert_eq!(
        super::rpc::at(lib, "/status"),
        serde_json::json!("structural")
    );
    let rows: Vec<_> = lib
        .get("hunks")
        .and_then(serde_json::Value::as_array)
        .ok_or("hunks")?
        .iter()
        .flat_map(
            |h| match h.get("rows").and_then(serde_json::Value::as_array) {
                Some(items) => items.clone(),
                None => Vec::new(),
            },
        )
        .filter(|r| r.get("side") != Some(&serde_json::json!("both")))
        .collect();
    // Only `2` -> `3` is novel: the reformatted `a` is not shown.
    let [old, new] = rows.as_slice() else {
        return Err(format!("{rows:?}").into());
    };
    assert_eq!(
        (
            super::rpc::at(old, "/side"),
            super::rpc::at(old, "/old_line")
        ),
        (serde_json::json!("old"), serde_json::json!(2))
    );
    assert_eq!(
        (
            super::rpc::at(new, "/side"),
            super::rpc::at(new, "/new_line")
        ),
        (serde_json::json!("new"), serde_json::json!(4))
    );
    assert_line_mode_lib_coordinates(line)
}

fn assert_line_mode_lib_coordinates(line: &serde_json::Value) -> super::env::TestResult {
    let lib_line = line
        .pointer("/files")
        .and_then(serde_json::Value::as_array)
        .ok_or("files")?
        .iter()
        .find(|f| f.get("new_path") == Some(&serde_json::json!("lib.rs")))
        .ok_or("lib")?;
    let line_rows: Vec<_> = lib_line
        .pointer("/hunks/0/lines")
        .and_then(serde_json::Value::as_array)
        .ok_or("lines")?
        .clone();
    assert!(line_rows.iter().any(|l| {
        l.get("kind") == Some(&serde_json::json!("deletion"))
            && l.get("old_line") == Some(&serde_json::json!(2))
            && l.get("text")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|t| t.contains("{ 2 }"))
    }));
    assert!(line_rows.iter().any(|l| {
        l.get("kind") == Some(&serde_json::json!("addition"))
            && l.get("new_line") == Some(&serde_json::json!(4))
            && l.get("text")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|t| t.contains("{ 3 }"))
    }));
    Ok(())
}

fn assert_structural_fallbacks(
    workspace: &kiln_web_service::code_review::Workspace,
    up: &super::env::Uploaded,
    files: &[serde_json::Value],
) -> super::env::TestResult {
    let text = files
        .iter()
        .find(|f| f.get("path") == Some(&serde_json::json!("file.txt")))
        .ok_or("file.txt")?;
    assert_eq!(
        (
            super::rpc::at(text, "/status"),
            super::rpc::at(text, "/reason")
        ),
        (
            serde_json::json!("fallback"),
            serde_json::json!("unsupported_language")
        )
    );
    let inter = super::rpc::ok(super::rpc::diff(
        workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}&interdiff={}&mode=structural", up.r2, up.r1),
    ))?;
    assert!(
        inter
            .pointer("/structural/files")
            .and_then(serde_json::Value::as_array)
            .ok_or("files")?
            .iter()
            .all(|f| f.get("reason") == Some(&serde_json::json!("not_exact_comparison")))
    );
    let filtered = super::rpc::ok(super::rpc::diff(
        workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}&mode=structural&whitespace=ignore_all", up.r1),
    ))?;
    assert!(
        filtered
            .pointer("/structural/files")
            .and_then(serde_json::Value::as_array)
            .ok_or("files")?
            .iter()
            .all(|f| f.get("reason") == Some(&serde_json::json!("whitespace_filtered")))
    );
    Ok(())
}

// r[verify kiln.review.structural]
// r[verify kiln.review.structural.scenario.fallback]
// r[verify kiln.review.structural.scenario.anchors]
#[test]
fn structural_mode_shows_the_semantic_delta_with_line_mode_anchors() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let up = super::env::uploaded(&fixture, &workspace)?;
    let line = super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}", up.r1),
    ))?;
    let structural = super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}&mode=structural", up.r1),
    ))?;
    assert_eq!(
        (
            &super::rpc::at(&line, "/old_commit"),
            &super::rpc::at(&line, "/new_commit")
        ),
        (
            &super::rpc::at(&structural, "/old_commit"),
            &super::rpc::at(&structural, "/new_commit")
        )
    );
    let files = structural
        .pointer("/structural/files")
        .and_then(serde_json::Value::as_array)
        .ok_or("files")?;
    assert_structural_lib_rows(&line, files)?;
    // An anchor created from the structural row is admitted exactly like a line-mode anchor.
    let anchor = serde_json::json!({
        "revision": up.r1,
        "base_commit": super::rpc::at(&structural, "/old_commit"),
        "file": "lib.rs",
        "side": "revision",
        "start_line": 4,
        "end_line": 4
    });
    super::rpc::ok(super::rpc::act(
        &workspace,
        &up.id,
        "draft",
        super::env::BOB,
        serde_json::json!({"type": "save_draft", "anchor": anchor, "thread": null, "body": "Why 3?", "blocking": false}),
    )?)?;
    let drafts = super::rpc::at(
        &super::rpc::detail(&workspace, &up.id, super::env::BOB)?,
        "/drafts",
    );
    assert_eq!(super::rpc::at(&drafts, "/0/anchor"), anchor);
    assert_structural_fallbacks(&workspace, &up, files)
}

fn read_state_doc(connection: &rusqlite::Connection) -> super::env::TestResult<String> {
    let bytes: Vec<u8> =
        connection.query_row("SELECT document FROM review_state WHERE id=1", [], |row| {
            row.get(0)
        })?;
    Ok(String::from_utf8(bytes)?)
}

// r[verify kiln.review.hunks.scenario.replay]
#[test]
fn legacy_file_markers_in_stored_state_replay_byte_identically() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let created = super::rpc::ok(super::rpc::post(
        &workspace,
        &serde_json::json!({
            "request_id": "create", "change_id": null, "expected_version": null,
            "action": {"type": "create", "commit": fixture.rev1.to_string(), "target_ref": super::env::MAIN, "title": "Legacy", "description": "", "wip": false}
        }),
        super::env::ALICE,
    )?)?;
    let id = super::rpc::str_at(&created, "/change/id")?;
    let r1 = super::rpc::str_at(
        &super::rpc::detail(&workspace, &id, super::env::ALICE)?,
        "/change/revisions/0/id",
    )?;
    let connection = rusqlite::Connection::open(fixture.temp.path().join("review.sqlite"))?;
    let text = read_state_doc(&connection)?;
    assert!(!text.contains("reviewed_hunks"));
    assert!(!text.contains("last_viewed"));
    let legacy_marker = format!(
        "\"reviewed\":[{{\"actor\":\"{}\",\"revision\":\"{r1}\",\"file\":\"file.txt\"}}]",
        super::env::BOB
    );
    let legacy = text.replacen("\"reviewed\":[]", &legacy_marker, 1);
    connection.execute(
        "UPDATE review_state SET document=?1 WHERE id=1",
        [legacy.as_bytes()],
    )?;
    super::rpc::ok(super::rpc::act(
        &workspace,
        &id,
        "attention",
        super::env::ALICE,
        serde_json::json!({"type": "set_attention", "principal": super::env::ALICE, "attention": true}),
    )?)?;
    let after = read_state_doc(&connection)?;
    assert!(after.contains(&legacy_marker));
    assert!(!after.contains("reviewed_hunks"));
    let view = super::rpc::ok(super::rpc::diff(
        &workspace,
        &id,
        super::env::BOB,
        &format!("revision={r1}"),
    ))?;
    let file = super::rpc::file_progress(&view, "file.txt")?;
    assert_eq!(
        super::rpc::at(file, "/viewed"),
        super::rpc::at(file, "/total")
    );
    Ok(())
}
