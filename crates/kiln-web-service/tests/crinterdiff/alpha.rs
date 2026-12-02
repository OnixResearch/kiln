fn assert_carry_forward_markers(
    workspace: &kiln_web_service::code_review::Workspace,
    up: &super::env::Uploaded,
) -> super::env::TestResult {
    let bob = super::rpc::detail(workspace, &up.id, super::env::BOB)?;
    // file.txt line 2 and lib.rs (identical hunks) carry forward; the edited line 15 hunk (merged
    // with the new line 19 edit) does not.
    let carried: Vec<_> = bob
        .pointer("/change/reviewed_hunks")
        .and_then(serde_json::Value::as_array)
        .ok_or("markers")?
        .iter()
        .map(|m| {
            let file = m
                .get("file")
                .and_then(serde_json::Value::as_str)
                .map_or_else(String::new, str::to_owned);
            (file, super::rpc::at(m, "/revision"))
        })
        .collect();
    assert_eq!(carried.len(), 2, "{carried:?}");
    assert!(
        carried
            .iter()
            .all(|(_, revision)| revision == &serde_json::json!(up.r2))
    );
    assert_eq!(
        carried
            .iter()
            .filter(|(file, _)| file == "file.txt")
            .count(),
        1
    );
    assert_eq!(
        super::rpc::at(&bob, "/change/last_viewed"),
        serde_json::json!(up.r1)
    );
    // Private: the author sees none of Bob's markers.
    assert_eq!(
        super::rpc::at(
            &super::rpc::detail(workspace, &up.id, super::env::ALICE)?,
            "/change/reviewed_hunks"
        ),
        serde_json::json!([])
    );
    Ok(())
}

fn assert_hunk_toggle_and_unmark(
    workspace: &kiln_web_service::code_review::Workspace,
    up: &super::env::Uploaded,
    digest: &str,
) -> super::env::TestResult {
    super::rpc::ok(super::rpc::act(
        workspace,
        &up.id,
        "hunk-on",
        super::env::BOB,
        serde_json::json!({"type": "mark_hunk", "file": "file.txt", "hunk_digest": digest, "reviewed": true}),
    )?)?;
    let view = super::rpc::ok(super::rpc::diff(
        workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}", up.r2),
    ))?;
    assert_eq!(
        super::rpc::at(super::rpc::file_progress(&view, "file.txt")?, "/viewed"),
        serde_json::json!(2)
    );
    let (code, body) = super::rpc::status(&super::rpc::act(
        workspace,
        &up.id,
        "forged",
        super::env::BOB,
        serde_json::json!({"type": "mark_hunk", "file": "file.txt", "hunk_digest": "0".repeat(64), "reviewed": true}),
    )?);
    assert_eq!(
        (code, super::rpc::at(&body, "/code")),
        (409, serde_json::json!("invalid_hunk"))
    );
    let (code, _) = super::rpc::status(&super::rpc::act(
        workspace,
        &up.id,
        "malformed",
        super::env::BOB,
        serde_json::json!({"type": "mark_hunk", "file": "file.txt", "hunk_digest": "not-hex", "reviewed": true}),
    )?);
    assert_eq!(code, 400);
    // Unmark the file: every hunk of it is dropped, other files stay.
    super::rpc::ok(super::rpc::act(
        workspace,
        &up.id,
        "unmark",
        super::env::BOB,
        serde_json::json!({"type": "mark_reviewed", "file": "file.txt", "reviewed": false}),
    )?)?;
    let bob = super::rpc::detail(workspace, &up.id, super::env::BOB)?;
    assert!(
        bob.pointer("/change/reviewed_hunks")
            .and_then(serde_json::Value::as_array)
            .ok_or("markers")?
            .iter()
            .all(|m| m.get("file") == Some(&serde_json::json!("lib.rs")))
    );
    Ok(())
}

// r[verify kiln.review.hunks.scenario.carry_forward]
#[test]
fn upload_carries_forward_only_unchanged_hunks_and_reports_progress() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let up = super::env::uploaded(&fixture, &workspace)?;
    assert_carry_forward_markers(&workspace, &up)?;
    let view = super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}&base=base", up.r2),
    ))?;
    assert_eq!(
        super::rpc::at(&view, "/review_hunks/exact_base"),
        serde_json::json!(true)
    );
    assert_eq!(
        super::rpc::at(&view, "/review_hunks/last_viewed/number"),
        serde_json::json!(1)
    );
    let file = super::rpc::file_progress(&view, "file.txt")?;
    assert_eq!(
        (
            super::rpc::at(file, "/total"),
            super::rpc::at(file, "/viewed"),
            super::rpc::at(file, "/new_since_viewed")
        ),
        (
            serde_json::json!(2),
            serde_json::json!(1),
            serde_json::json!(1)
        )
    );
    assert_eq!(
        super::rpc::at(file, "/hunks/0/viewed"),
        serde_json::json!(true)
    );
    assert_eq!(
        super::rpc::at(file, "/hunks/0/new_since_viewed"),
        serde_json::json!(false)
    );
    // Toggle one hunk off and on through its digest; a forged digest is refused.
    let digest = super::rpc::str_at(file, "/hunks/1/digest")?;
    assert_hunk_toggle_and_unmark(&workspace, &up, &digest)
}

fn assert_invalid_commit_ranges(
    fixture: &super::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    up: &super::env::Uploaded,
) {
    let queries = [
        format!(
            "revision={}&commits={}..{}",
            up.r1, fixture.rev1, fixture.middle
        ),
        format!(
            "revision={}&commits={}..{}",
            up.r1, fixture.middle, fixture.middle
        ),
        format!("revision={}&commits=main..{}", up.r1, fixture.rev1),
    ];
    for query in queries {
        let (_, body) = super::rpc::status(&super::rpc::diff(
            workspace,
            &up.id,
            super::env::BOB,
            &query,
        ));
        assert_eq!(
            super::rpc::at(&body, "/code"),
            serde_json::json!("review_commits_invalid"),
            "{query}"
        );
    }
}

// r[verify kiln.review.commit_range]
#[test]
fn commit_ranges_inside_a_revision_are_exact_and_bounded_to_its_commits() -> super::env::TestResult
{
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let up = super::env::uploaded(&fixture, &workspace)?;
    let view = super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}", up.r1),
    ))?;
    let commits: Vec<_> = view
        .pointer("/revision_commits/commits")
        .and_then(serde_json::Value::as_array)
        .ok_or("commits")?
        .iter()
        .map(|c| super::rpc::at(c, "/commit"))
        .collect();
    assert_eq!(
        commits,
        vec![
            serde_json::json!(fixture.middle.to_string()),
            serde_json::json!(fixture.rev1.to_string())
        ]
    );
    let range = super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!(
            "revision={}&commits={}..{}",
            up.r1, fixture.middle, fixture.rev1
        ),
    ))?;
    assert!(
        super::rpc::changed(&range)
            .iter()
            .all(|row| !row.contains("author-2"))
    );
    assert!(super::rpc::changed(&range).contains(&"file.txt:addition:author-15".to_string()));
    assert_eq!(
        super::rpc::at(&range, "/commit_range/anchorable"),
        serde_json::json!(true)
    );
    let first = super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!(
            "revision={}&commits={}..{}",
            up.r1, fixture.base1, fixture.middle
        ),
    ))?;
    assert_eq!(
        super::rpc::changed(&first),
        vec!["file.txt:deletion:l2", "file.txt:addition:author-2"]
    );
    assert_eq!(
        super::rpc::at(&first, "/commit_range/anchorable"),
        serde_json::json!(false)
    );
    assert_invalid_commit_ranges(&fixture, &workspace, &up);
    Ok(())
}
