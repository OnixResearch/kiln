fn check_git_inventory(
    browser: &kiln_web_service::sources::Browser,
    second: git2::Oid,
) -> crate::helpers::TestResult {
    let inventory = crate::helpers::get(browser, "/api/sources")?;
    assert_eq!(
        inventory
            .get("configured")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let sources = inventory
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .ok_or("fixture member absent")?;
    assert_eq!(sources.len(), 1);
    let source = sources.first().ok_or("fixture absent")?;
    assert_eq!(
        source.get("status").and_then(serde_json::Value::as_str),
        Some("available")
    );
    assert_eq!(
        source
            .get("revision_scope")
            .and_then(serde_json::Value::as_str),
        Some("revision")
    );
    assert_eq!(
        source.get("head").and_then(serde_json::Value::as_str),
        Some(second.to_string().as_str())
    );
    Ok(())
}

fn check_git_log(
    browser: &kiln_web_service::sources::Browser,
    first: git2::Oid,
    second: git2::Oid,
) -> crate::helpers::TestResult {
    let log = crate::helpers::get(browser, "/api/sources/kiln/log?limit=1")?;
    let entries = log
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or("fixture member absent")?;
    assert_eq!(entries.len(), 1);
    let entry = entries.first().ok_or("fixture absent")?;
    assert_eq!(
        entry.get("id").and_then(serde_json::Value::as_str),
        Some(second.to_string().as_str())
    );
    assert_eq!(
        entry.get("summary").and_then(serde_json::Value::as_str),
        Some("Second fixture commit")
    );
    assert_eq!(
        entry
            .get("recorded_at_ms")
            .and_then(serde_json::Value::as_i64),
        Some(1_700_000_000_000)
    );
    assert!(
        log.get("next_cursor")
            .and_then(serde_json::Value::as_str)
            .is_some()
    );

    let older = crate::helpers::get(browser, "/api/sources/kiln/log?limit=1&cursor=1")?;
    assert_eq!(
        older
            .pointer("/entries/0/id")
            .and_then(serde_json::Value::as_str),
        Some(first.to_string().as_str()),
        "cursor is a bounded offset, not a revision selector"
    );
    Ok(())
}

fn check_git_tree_and_files(
    browser: &kiln_web_service::sources::Browser,
    first: git2::Oid,
    second: git2::Oid,
) -> crate::helpers::TestResult {
    let tree = crate::helpers::get(browser, &format!("/api/sources/kiln/tree?revision={first}"))?;
    let names: Vec<_> = tree
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or("fixture member absent")?
        .iter()
        .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
        .collect();
    assert_eq!(names, ["README.md", "src"]);

    let nested = crate::helpers::get(
        browser,
        &format!("/api/sources/kiln/tree?revision={first}&path=src"),
    )?;
    assert_eq!(
        nested
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    let head_file = crate::helpers::get(browser, "/api/sources/kiln/file?path=src/main.rs")?;
    assert_eq!(
        head_file
            .get("revision")
            .and_then(serde_json::Value::as_str),
        Some(second.to_string().as_str())
    );
    assert_eq!(
        head_file.get("text").and_then(serde_json::Value::as_str),
        Some("fn main() { println!(); }\n")
    );
    assert_eq!(
        head_file.get("binary").and_then(serde_json::Value::as_bool),
        Some(false)
    );

    let exact = crate::helpers::get(
        browser,
        &format!("/api/sources/kiln/file?revision={first}&path=src/main.rs"),
    )?;
    assert_eq!(
        exact.get("text").and_then(serde_json::Value::as_str),
        Some("fn main() {}\n"),
        "an exact revision must not be substituted by the head revision"
    );
    Ok(())
}

// r[verify kiln.dashboard.source.read.scenario.git]
#[test]
fn git_source_log_tree_and_file_preserve_exact_revision_content() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let (_repository, first, second) = crate::helpers::git_fixture(root.path())?;
    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "kiln",
        "git",
        &root.path().join("work"),
    )])?;

    check_git_inventory(&browser, second)?;
    check_git_log(&browser, first, second)?;
    check_git_tree_and_files(&browser, first, second)?;

    crate::helpers::rejects(
        &browser,
        "/api/sources/kiln/file?path=missing.rs",
        404,
        "source_path_missing",
    )?;
    crate::helpers::rejects(
        &browser,
        "/api/sources/kiln/file?path=..%2Fetc%2Fpasswd",
        400,
        "source_path_invalid",
    )?;
    crate::helpers::rejects(
        &browser,
        "/api/sources/kiln/tree?revision=HEAD",
        400,
        "source_revision_invalid",
    )?;
    crate::helpers::rejects(&browser, "/api/sources/unknown/log", 404, "source_missing")?;
    crate::helpers::rejects(
        &browser,
        "/api/sources/kiln/file?path=a&view=raw",
        400,
        "query_invalid",
    )?;
    Ok(())
}

fn init_jj_backend_store(backend: &std::path::Path) -> crate::helpers::TestResult<git2::Oid> {
    std::fs::create_dir_all(backend.join(".jj").join("repo").join("store"))?;
    let store =
        git2::Repository::init_bare(backend.join(".jj").join("repo").join("store").join("git"))?;
    let mut builder = store.treebuilder(None)?;
    let blob = store.blob(b"backend\n")?;
    builder.insert("file.txt", blob, 0o100_644)?;
    let tree_id = builder.write()?;
    let empty = store.find_tree(tree_id)?;
    let sig = crate::helpers::signature()?;
    let backend_head = store.commit(None, &sig, &sig, "Backend-only jj store", &empty, &[])?;
    crate::helpers::set_main_head(&store, backend_head)?;
    Ok(backend_head)
}

// r[verify kiln.dashboard.source.read]
#[test]
fn jj_source_reads_a_colocated_or_backend_git_store_without_mutation() -> crate::helpers::TestResult
{
    let root = tempfile::tempdir()?;
    let colocated_root = root.path().join("colocated");
    let (_repository, _first, head) = crate::helpers::git_fixture(&colocated_root)?;
    let colocated = colocated_root.join("work");
    std::fs::create_dir_all(colocated.join(".jj").join("repo").join("store"))?;

    let backend = root.path().join("backend");
    let backend_head = init_jj_backend_store(&backend)?;

    let browser = crate::helpers::browser(vec![
        crate::helpers::policy("colocated", "jj", &colocated),
        crate::helpers::policy("backend", "jj", &backend),
    ])?;
    let inventory = crate::helpers::get(&browser, "/api/sources")?;
    let sources = inventory
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .ok_or("fixture member absent")?;
    let head_of = |id: &str| {
        sources
            .iter()
            .find(|row| row.get("id").and_then(serde_json::Value::as_str) == Some(id))
            .and_then(|row| row.get("head"))
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned)
    };
    assert_eq!(head_of("colocated"), Some(head.to_string()));
    assert_eq!(
        head_of("backend"),
        Some(backend_head.to_string()),
        "{}",
        serde_json::Value::Array(sources.clone())
    );

    let log = crate::helpers::get(&browser, "/api/sources/backend/log")?;
    assert_eq!(
        log.pointer("/entries/0/summary")
            .and_then(serde_json::Value::as_str),
        Some("Backend-only jj store")
    );
    let file = crate::helpers::get(&browser, "/api/sources/backend/file?path=file.txt")?;
    assert_eq!(
        file.get("text").and_then(serde_json::Value::as_str),
        Some("backend\n")
    );
    assert_eq!(
        file.get("kind").and_then(serde_json::Value::as_str),
        Some("jj")
    );
    assert_eq!(
        crate::helpers::get(&browser, "/api/sources/colocated/file?path=README.md")?
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some("# fixture v2\n")
    );
    Ok(())
}
