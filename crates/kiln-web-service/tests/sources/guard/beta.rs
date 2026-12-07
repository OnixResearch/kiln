fn check_pinned_file_reads(
    session: &mut crate::guard::session::SignedClient<'_>,
    second_a: git2::Oid,
) -> crate::helpers::TestResult<String> {
    for target in [
        "/api/sources/kiln/file?path=src/main.rs".to_owned(),
        format!("/api/sources/kiln/file?revision={second_a}&path=src/main.rs"),
    ] {
        let resp = session.get(&target);
        assert_eq!(resp.status, 200, "{target}");
        let body = crate::helpers::value(&resp)?;
        assert_eq!(
            body.get("revision").and_then(serde_json::Value::as_str),
            Some(second_a.to_string().as_str())
        );
        assert_eq!(
            body.get("text").and_then(serde_json::Value::as_str),
            Some("fn main() { /* v2 */ }\n")
        );
    }

    let tree_resp = session.get("/api/sources/kiln/tree");
    assert_eq!(tree_resp.status, 200);
    let tree_json = crate::helpers::value(&tree_resp)?;
    assert_eq!(
        tree_json
            .get("revision")
            .and_then(serde_json::Value::as_str),
        Some(second_a.to_string().as_str())
    );
    let handle_hex = crate::guard::session::view_handle(&tree_json, "src/main.rs")?;

    let fh_omitted = session.get(&format!("/api/sources/kiln/file?handle={handle_hex}"));
    assert_eq!(fh_omitted.status, 200);
    let fh_body = crate::helpers::value(&fh_omitted)?;
    assert_eq!(
        fh_body.get("revision").and_then(serde_json::Value::as_str),
        Some(second_a.to_string().as_str())
    );
    assert_eq!(
        fh_body.get("text").and_then(serde_json::Value::as_str),
        Some("fn main() { /* v2 */ }\n")
    );
    Ok(handle_hex)
}

fn check_pinned_history_and_inventory(
    session: &mut crate::guard::session::SignedClient<'_>,
    second_a: git2::Oid,
    third_a: git2::Oid,
) -> crate::helpers::TestResult {
    let diff_omitted = session.get("/api/sources/kiln/diff");
    assert_eq!(diff_omitted.status, 200);
    assert_eq!(
        crate::helpers::value(&diff_omitted)?
            .get("revision")
            .and_then(serde_json::Value::as_str),
        Some(second_a.to_string().as_str())
    );

    let log_resp = session.get("/api/sources/kiln/log");
    assert_eq!(log_resp.status, 200);
    assert_eq!(
        crate::helpers::value(&log_resp)?
            .get("head")
            .and_then(serde_json::Value::as_str),
        Some(second_a.to_string().as_str())
    );
    assert!(
        !String::from_utf8_lossy(&log_resp.body).contains(&third_a.to_string()),
        "moved HEAD leaked in restricted_log"
    );

    let inv_resp = session.get("/api/sources");
    assert_eq!(inv_resp.status, 200);
    assert_eq!(
        crate::helpers::value(&inv_resp)?
            .pointer("/sources/0/head")
            .and_then(serde_json::Value::as_str),
        Some(second_a.to_string().as_str())
    );
    Ok(())
}

fn check_mismatched_revisions(
    session: &mut crate::guard::session::SignedClient<'_>,
    handle_hex: &str,
    first_a: git2::Oid,
    third_a: git2::Oid,
) -> crate::helpers::TestResult {
    for bad_rev in [first_a, third_a] {
        for bad_route in [
            format!("/api/sources/kiln/file?handle={handle_hex}&revision={bad_rev}"),
            format!("/api/sources/kiln/file?path=src/main.rs&revision={bad_rev}"),
            format!("/api/sources/kiln/tree?revision={bad_rev}"),
            format!("/api/sources/kiln/diff?revision={bad_rev}"),
        ] {
            let resp = session.get(&bad_route);
            crate::guard::session::assert_unavailable(&resp, &bad_route)?;
        }
    }
    let lookup_future = session.get(&format!("/api/sources/lookup?revision={third_a}"));
    assert_eq!(lookup_future.status, 200);
    assert_eq!(
        crate::helpers::value(&lookup_future)?
            .get("matches")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    Ok(())
}

fn init_three_commit_repo(
    work_a: &std::path::Path,
) -> crate::helpers::TestResult<(git2::Oid, git2::Oid, git2::Oid)> {
    let repo_a = git2::Repository::init(work_a)?;
    let first_a = crate::helpers::commit_nested(
        &repo_a,
        &[
            ("README.md", "# v1\n"),
            ("src/main.rs", "const OLD_SECRET: &str = \"REV1\";\n"),
        ],
        "rev1",
        None,
    )?;
    let second_a = crate::helpers::commit_nested(
        &repo_a,
        &[
            ("README.md", "# v2\n"),
            ("src/main.rs", "fn main() { /* v2 */ }\n"),
        ],
        "rev2",
        Some(first_a),
    )?;
    // Advance HEAD to third_a AFTER facts are pinned to second_a.
    let third_a = crate::helpers::commit_nested(
        &repo_a,
        &[
            ("README.md", "# v3\n"),
            ("src/main.rs", "const FUTURE_SECRET: &str = \"REV3\";\n"),
        ],
        "rev3",
        Some(second_a),
    )?;
    Ok((first_a, second_a, third_a))
}

fn check_read_only_fails_closed(
    browser: &kiln_web_service::sources::Browser,
    adm_a: &kiln_review_core::projection::AdmittedRepository,
    repos: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
    handle_key: &kiln_review_core::projection::disclosure::HandleKey,
) -> crate::helpers::TestResult {
    // ReadContent-only (without Discover) MUST fail closed on file?path=
    let read_only_fix = crate::guard::setup::direct_fixture(
        adm_a.identity(),
        &[(
            crate::guard::setup::path_scope("src/main.rs", false)?,
            vec![kiln_review_core::projection::authority::SourceViewOperation::ReadContent],
        )],
    );
    let mut ro_session = crate::guard::session::SignedClient::from_fixture(
        browser,
        &read_only_fix,
        repos,
        handle_key,
    );
    let ro_resp = ro_session.get("/api/sources/kiln/file?path=src/main.rs");
    crate::guard::session::assert_unavailable(&ro_resp, "read-only path")
}

#[test]
fn restricted_file_path_requires_discover_and_read_and_pins_exact_revision_against_moved_head()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let work_a = root.path().join("a/work");
    let (first_a, second_a, third_a) = init_three_commit_repo(&work_a)?;
    let browser =
        crate::helpers::restricted_browser(vec![crate::helpers::policy("kiln", "git", &work_a)])?;
    let adm_a = crate::guard::setup::enroll("kiln", &work_a)?;
    let def = crate::guard::setup::admit_def(
        "full-pinned",
        &["**"],
        &[],
        crate::guard::setup::default_mounts(),
    )?;
    let facts_a = crate::guard::setup::make_facts(
        &adm_a,
        second_a,
        b"t2",
        &[
            ("README.md", b"# v2\n"),
            ("src/main.rs", b"fn main() { /* v2 */ }\n"),
        ],
    )?;
    let cur_a = crate::guard::setup::make_currentness(
        facts_a.exact_revision.clone(),
        Some("refs/heads/main"),
    );
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
    let repos = [kiln_web_service::sources::RestrictedSourceRepo {
        policy_id: "kiln",
        admitted: &adm_a,
        definition: &def,
        facts: &facts_a,
        current: &cur_a,
    }];

    let full_fix = crate::guard::setup::direct_fixture(
        adm_a.identity(),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![
                kiln_review_core::projection::authority::SourceViewOperation::Discover,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
                kiln_review_core::projection::authority::SourceViewOperation::ReadHistory,
            ],
        )],
    );
    let mut full_session =
        crate::guard::session::SignedClient::from_fixture(&browser, &full_fix, &repos, &handle_key);
    let handle_hex = check_pinned_file_reads(&mut full_session, second_a)?;
    check_pinned_history_and_inventory(&mut full_session, second_a, third_a)?;
    check_mismatched_revisions(&mut full_session, &handle_hex, first_a, third_a)?;
    check_read_only_fails_closed(&browser, &adm_a, &repos, &handle_key)
}
