fn assert_conflicted_rebase_fallback(
    fixture: &super::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    up: &super::env::Uploaded,
) -> super::env::TestResult {
    let base3 = super::env::commit(
        &fixture.repository,
        Some(up.base2),
        &[
            (
                "file.txt",
                &super::env::lines(&[(2, "target-2"), (9, "target-9")]),
            ),
            ("other.txt", "target moved\n"),
            ("lib.rs", super::env::LIB_BASE),
        ],
    )?;
    fixture.move_main(base3)?;
    let rev3 = super::env::commit(
        &fixture.repository,
        Some(base3),
        &[
            (
                "file.txt",
                &super::env::lines(&[(2, "author-2b"), (9, "target-9")]),
            ),
            ("other.txt", "target moved\n"),
            ("lib.rs", super::env::LIB_BASE),
        ],
    )?;
    super::rpc::ok(super::rpc::act(
        workspace,
        &up.id,
        "upload-3",
        super::env::ALICE,
        serde_json::json!({"type": "upload", "commit": rev3.to_string()}),
    )?)?;
    let r3 = super::rpc::str_at(
        &super::rpc::detail(workspace, &up.id, super::env::ALICE)?,
        "/change/revisions/2/id",
    )?;
    let conflicted = super::rpc::ok(super::rpc::diff(
        workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={r3}&interdiff={}", up.r2),
    ))?;
    assert_eq!(
        super::rpc::at(&conflicted, "/interdiff/reason"),
        serde_json::json!("conflicted_rebase")
    );
    assert_eq!(
        super::rpc::at(&conflicted, "/exact_old_side"),
        serde_json::json!(true)
    );
    assert_eq!(
        super::rpc::at(&conflicted, "/old_commit"),
        serde_json::json!(up.rev2.to_string())
    );
    Ok(())
}

fn assert_malformed_queries_rejected(
    workspace: &kiln_web_service::code_review::Workspace,
    up: &super::env::Uploaded,
) {
    let cases = [
        (
            format!("revision={}&interdiff={}", up.r1, up.r2),
            "review_interdiff_order",
        ),
        (
            format!("revision={}&change=wnloytsvxwxwxtpqyuwxutmotlmslszv", up.r2),
            "review_comparison_invalid",
        ),
        (
            format!("revision={}&interdiff={}&change=NOTANID", up.r2, up.r1),
            "review_change_id_invalid",
        ),
        (
            format!("revision={}&interdiff={}&base={}", up.r2, up.r1, up.r1),
            "review_comparison_invalid",
        ),
        (
            format!("revision={}&mode=semantic", up.r2),
            "review_mode_invalid",
        ),
    ];
    for (query, code) in cases {
        let (http_status, body) = super::rpc::status(&super::rpc::diff(
            workspace,
            &up.id,
            super::env::BOB,
            &query,
        ));
        assert_eq!(
            (http_status, super::rpc::at(&body, "/code")),
            (400, serde_json::json!(code)),
            "{query}"
        );
    }
}

fn assert_no_change_id_fallback(
    fixture: &super::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    up: &super::env::Uploaded,
) -> super::env::TestResult {
    let narrowed = super::rpc::ok(super::rpc::diff(
        workspace,
        &up.id,
        super::env::BOB,
        &format!(
            "revision={}&interdiff={}&change=wnloytsvxwxwxtpqyuwxutmotlmslszv",
            up.r2, up.r1
        ),
    ))?;
    assert_eq!(
        super::rpc::at(&narrowed, "/interdiff/status"),
        serde_json::json!("unavailable")
    );
    assert_eq!(
        super::rpc::at(&narrowed, "/interdiff/reason"),
        serde_json::json!("no_change_ids")
    );
    assert_eq!(
        super::rpc::at(&narrowed, "/interdiff/fallback"),
        serde_json::json!("exact_commit_comparison")
    );
    assert_eq!(
        super::rpc::at(&narrowed, "/old_commit"),
        serde_json::json!(fixture.rev1.to_string())
    );
    assert_eq!(
        super::rpc::at(&narrowed, "/new_commit"),
        serde_json::json!(up.rev2.to_string())
    );
    Ok(())
}

// r[verify kiln.review.interdiff.scenario.rebased]
// r[verify kiln.review.interdiff.scenario.unavailable]
// r[verify kiln.review.interdiff.scenario.narrowed]
#[test]
fn interdiff_shows_only_the_authors_delta_and_falls_back_explicitly() -> super::env::TestResult {
    let fixture = super::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let up = super::env::uploaded(&fixture, &workspace)?;
    let inter = super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}&interdiff={}", up.r2, up.r1),
    ))?;
    assert_eq!(
        super::rpc::at(&inter, "/interdiff/status"),
        serde_json::json!("exact")
    );
    assert_eq!(
        super::rpc::at(&inter, "/exact_old_side"),
        serde_json::json!(false)
    );
    assert_eq!(
        super::rpc::changed(&inter),
        vec![
            "file.txt:deletion:author-15",
            "file.txt:addition:author-15-edited",
            "file.txt:deletion:l19",
            "file.txt:addition:author-19"
        ]
    );
    let plain = super::rpc::changed(&super::rpc::ok(super::rpc::diff(
        &workspace,
        &up.id,
        super::env::BOB,
        &format!("revision={}&base={}", up.r2, up.r1),
    ))?);
    assert!(plain.contains(&"other.txt:addition:target moved".to_string()));
    assert!(plain.contains(&"file.txt:addition:target-9".to_string()));
    assert_no_change_id_fallback(&fixture, &workspace, &up)?;
    assert_conflicted_rebase_fallback(&fixture, &workspace, &up)?;
    assert_malformed_queries_rejected(&workspace, &up);
    Ok(())
}
