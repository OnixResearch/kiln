// r[verify kiln.dashboard.source.read.scenario.pijul]
#[test]
fn pijul_source_reports_explicit_unavailability_instead_of_empty_success()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let repository = root.path().join("pijul");
    std::fs::create_dir_all(repository.join(".pijul").join("changes"))?;
    std::fs::create_dir_all(repository.join(".pijul").join("pristine"))?;
    std::fs::write(repository.join(".pijul").join("pristine").join("db"), b"")?;
    let mut source = crate::helpers::policy("pijul", "pijul", &repository);
    source.channel = Some("main".into());
    source.executable = Some(root.path().join("missing-pijul"));
    let browser = crate::helpers::browser(vec![source])?;

    let inventory = crate::helpers::get(&browser, "/api/sources")?;
    let row = inventory
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .and_then(|rows| rows.first())
        .ok_or("fixture member absent")?;
    assert_eq!(
        row.get("status").and_then(serde_json::Value::as_str),
        Some("unavailable")
    );
    assert_eq!(
        row.get("revision_scope")
            .and_then(serde_json::Value::as_str),
        Some("current_channel_state")
    );
    assert!(
        row.get("reason")
            .and_then(serde_json::Value::as_str)
            .is_some()
    );
    crate::helpers::rejects(
        &browser,
        "/api/sources/pijul/log",
        503,
        "source_unavailable",
    )?;
    crate::helpers::rejects(
        &browser,
        "/api/sources/pijul/tree",
        503,
        "source_unavailable",
    )?;
    crate::helpers::rejects(
        &browser,
        "/api/sources/pijul/file?path=README.md",
        503,
        "source_unavailable",
    )?;
    Ok(())
}

fn check_git_diff_revisions(
    git_browser: &kiln_web_service::sources::Browser,
    first: git2::Oid,
    second: git2::Oid,
) -> crate::helpers::TestResult {
    let diff = crate::helpers::get(
        git_browser,
        &format!("/api/sources/kiln/diff?revision={second}"),
    )?;
    assert_eq!(
        diff.get("parent").and_then(serde_json::Value::as_str),
        Some(first.to_string().as_str())
    );
    assert_eq!(
        diff.get("files_changed")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    assert_eq!(
        diff.get("truncated").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let text = diff
        .get("diff")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing diff text")?;
    assert!(text.contains("+++ b/README.md"), "{text}");
    assert!(text.contains("+# fixture v2"), "{text}");
    assert!(text.contains("-# fixture"), "{text}");

    let head_diff = crate::helpers::get(git_browser, "/api/sources/kiln/diff")?;
    assert_eq!(
        head_diff
            .get("revision")
            .and_then(serde_json::Value::as_str),
        Some(second.to_string().as_str()),
        "an empty revision selects the current head commit"
    );

    let root_commit = crate::helpers::get(
        git_browser,
        &format!("/api/sources/kiln/diff?revision={first}"),
    )?;
    assert_eq!(root_commit.get("parent"), Some(&serde_json::Value::Null));
    assert_eq!(
        root_commit
            .get("files_changed")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    Ok(())
}

// r[verify kiln.dashboard.source.read.scenario.diff]
#[test]
fn source_diff_reports_exact_parent_changes_and_rejects_pijul_history() -> crate::helpers::TestResult
{
    let root = tempfile::tempdir()?;
    let (_repository, first, second) = crate::helpers::git_fixture(root.path())?;
    let source = crate::helpers::policy("kiln", "git", &root.path().join("work"));
    let git_browser = crate::helpers::browser(vec![source])?;

    check_git_diff_revisions(&git_browser, first, second)?;
    crate::helpers::rejects(
        &git_browser,
        "/api/sources/kiln/diff?revision=HEAD",
        400,
        "source_revision_invalid",
    )?;

    let mut pijul_source = crate::helpers::policy("kiln", "pijul", &root.path().join("work"));
    pijul_source.channel = Some("main".into());
    pijul_source.executable = Some(root.path().join("missing-pijul"));
    let pijul_browser = crate::helpers::browser(vec![pijul_source])?;
    crate::helpers::rejects(
        &pijul_browser,
        "/api/sources/kiln/diff",
        400,
        "source_diff_unsupported",
    )?;
    Ok(())
}

// r[verify kiln.dashboard.source.read.scenario.diff]
#[test]
fn oversized_revision_changes_report_truncation_instead_of_failure() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let repository = git2::Repository::init(root.path().join("work"))?;
    let first = crate::helpers::commit(&repository, &[("bulk.txt", "")], "Empty bulk", None)?;
    let bulk: String = (0..40_000).map(|index| format!("line {index}\n")).collect();
    let second = crate::helpers::commit(
        &repository,
        &[("bulk.txt", &bulk)],
        "Bulk lines",
        Some(first),
    )?;
    crate::helpers::set_main_head(&repository, second)?;

    let browser = crate::helpers::browser(vec![crate::helpers::policy(
        "bulk",
        "git",
        &root.path().join("work"),
    )])?;
    let diff = crate::helpers::get(&browser, "/api/sources/bulk/diff")?;
    assert_eq!(
        diff.get("truncated").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let text = diff
        .get("diff")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing diff text")?;
    assert!(text.len() <= 262_144, "{}", text.len());
    assert!(!text.is_empty());
    Ok(())
}
