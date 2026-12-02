fn without_highlight(value: &serde_json::Value) -> serde_json::Value {
    let mut copy = value.clone();
    if let Some(object) = copy.as_object_mut() {
        object.remove("highlight");
    }
    copy
}

/// The first token of the line at `index`, as `[start, end, class]`.
fn first_token(value: &serde_json::Value, index: usize) -> Option<&serde_json::Value> {
    value.pointer(&format!("/highlight/lines/{index}/0"))
}

fn check_additive_highlight(
    browser: &kiln_web_service::sources::Browser,
    second: git2::Oid,
) -> crate::helpers::TestResult {
    for route in [
        "/api/sources/kiln/file?path=src/main.rs".to_owned(),
        format!("/api/sources/kiln/diff?revision={second}"),
    ] {
        let plain = browser.response("GET", &route, &[], kiln_web_service::engine::Role::Viewer);
        assert_eq!(plain.status, 200, "{route}");
        let plain_value = crate::helpers::value(&plain)?;
        assert_eq!(plain_value.get("highlight"), None, "{route}");
        let highlighted = crate::helpers::get(browser, &format!("{route}&highlight=1"))?;
        let stripped = without_highlight(&highlighted);
        assert_eq!(stripped, plain_value, "{route}: other fields unchanged");
        assert_eq!(
            serde_json::to_vec(&stripped)?,
            plain.body,
            "{route}: the plain response is the same object, byte for byte"
        );
        assert_eq!(
            highlighted.pointer("/highlight/schema"),
            Some(&serde_json::json!("kiln.highlight.v1"))
        );
        assert_eq!(
            highlighted.pointer("/highlight/status"),
            Some(&serde_json::json!("highlighted")),
            "{route}"
        );
    }
    Ok(())
}

fn check_highlighted_diff_tokens(
    browser: &kiln_web_service::sources::Browser,
    second: git2::Oid,
) -> crate::helpers::TestResult {
    let diff = crate::helpers::get(
        browser,
        &format!("/api/sources/kiln/diff?revision={second}&highlight=1"),
    )?;
    let text = diff
        .get("diff")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing diff text")?;
    let rows: Vec<&str> = text
        .strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .collect();
    assert_eq!(
        diff.pointer("/highlight/language"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(
        diff.pointer("/highlight/lines")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(rows.len())
    );
    for (index, row) in rows.iter().enumerate() {
        if row.starts_with("+fn main") || row.starts_with("-fn main") {
            assert_eq!(
                first_token(&diff, index),
                Some(&serde_json::json!([1, 3, "keyword"])),
                "{row}"
            );
        }
        if row.starts_with("diff --git") || row.starts_with("@@") || row.starts_with("+++") {
            assert_eq!(
                diff.pointer(&format!("/highlight/lines/{index}")),
                Some(&serde_json::json!([])),
                "{row}"
            );
        }
    }
    Ok(())
}

// r[verify kiln.highlight.api]
#[test]
fn source_file_and_diff_highlighting_is_opt_in_and_additive() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let (_repository, _first, second) = crate::helpers::git_fixture(root.path())?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "kiln",
        "git",
        &root.path().join("work"),
    )])?;

    check_additive_highlight(&browser, second)?;

    let file = crate::helpers::get(
        &browser,
        "/api/sources/kiln/file?path=src/main.rs&highlight=1",
    )?;
    assert_eq!(
        file.pointer("/highlight/language"),
        Some(&serde_json::json!("rust"))
    );
    assert_eq!(
        first_token(&file, 0),
        Some(&serde_json::json!([0, 2, "keyword"]))
    );
    assert_eq!(
        file.pointer("/highlight/lines")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1),
        "a trailing newline starts no extra line"
    );

    check_highlighted_diff_tokens(&browser, second)?;

    for bad in ["2", "true", "", "01", "1%00"] {
        crate::helpers::rejects(
            &browser,
            &format!("/api/sources/kiln/file?path=src/main.rs&highlight={bad}"),
            400,
            "query_invalid",
        )?;
        crate::helpers::rejects(
            &browser,
            &format!("/api/sources/kiln/diff?highlight={bad}"),
            400,
            "query_invalid",
        )?;
    }
    crate::helpers::rejects(
        &browser,
        "/api/sources/kiln/tree?highlight=1",
        400,
        "query_invalid",
    )?;
    crate::helpers::rejects(
        &browser,
        "/api/sources/kiln/log?highlight=1",
        400,
        "query_invalid",
    )?;
    Ok(())
}

// r[verify kiln.highlight.api]
#[test]
fn unsupported_and_binary_source_files_report_explicit_skips() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let repository = git2::Repository::init(root.path().join("work"))?;
    let head = crate::helpers::commit(
        &repository,
        &[("notes.txt", "plain words\n"), ("logo.rs", "fn\0binary")],
        "Skips",
        None,
    )?;
    crate::helpers::set_main_head(&repository, head)?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "skips",
        "git",
        &root.path().join("work"),
    )])?;

    let notes = crate::helpers::get(
        &browser,
        "/api/sources/skips/file?path=notes.txt&highlight=1",
    )?;
    assert_eq!(notes.get("text"), Some(&serde_json::json!("plain words\n")));
    assert_eq!(
        notes.get("highlight"),
        Some(&serde_json::json!({
            "schema": "kiln.highlight.v1",
            "language": null,
            "status": "skipped",
            "reason": "unsupported_language",
            "lines": []
        }))
    );
    let binary = crate::helpers::get(&browser, "/api/sources/skips/file?path=logo.rs&highlight=1")?;
    assert_eq!(binary.get("binary"), Some(&serde_json::json!(true)));
    assert_eq!(binary.get("text"), None);
    assert_eq!(
        binary.get("highlight"),
        Some(&serde_json::json!({
            "schema": "kiln.highlight.v1",
            "language": "rust",
            "status": "skipped",
            "reason": "binary",
            "lines": []
        }))
    );
    Ok(())
}
