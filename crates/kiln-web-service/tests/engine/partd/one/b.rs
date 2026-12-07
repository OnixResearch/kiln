fn assert_changed_bounds(
    repository: &git2::Repository,
    base: &str,
    renamed: &str,
    expected_bytes: usize,
) {
    // Exactly at the path bound is exact; one more path is truncated.
    let at = kiln_web_service::monorepo::ChangedBounds {
        max_paths: 3,
        max_path_bytes: usize::MAX,
    };
    assert!(matches!(
        kiln_web_service::monorepo::changed_files(repository, Some(base), renamed, at),
        kiln_ci_core::monorepo::ChangedFiles::Exact(_)
    ));
    assert_eq!(
        kiln_web_service::monorepo::changed_files(
            repository,
            Some(base),
            renamed,
            kiln_web_service::monorepo::ChangedBounds { max_paths: 2, ..at },
        ),
        kiln_ci_core::monorepo::ChangedFiles::Fallback(
            kiln_ci_core::monorepo::ChangedFallback::Truncated
        )
    );
    assert!(matches!(
        kiln_web_service::monorepo::changed_files(
            repository,
            Some(base),
            renamed,
            kiln_web_service::monorepo::ChangedBounds {
                max_paths: 3,
                max_path_bytes: expected_bytes,
            },
        ),
        kiln_ci_core::monorepo::ChangedFiles::Exact(_)
    ));
    assert_eq!(
        kiln_web_service::monorepo::changed_files(
            repository,
            Some(base),
            renamed,
            kiln_web_service::monorepo::ChangedBounds {
                max_paths: 3,
                max_path_bytes: expected_bytes.saturating_sub(1),
            },
        ),
        kiln_ci_core::monorepo::ChangedFiles::Fallback(
            kiln_ci_core::monorepo::ChangedFallback::Truncated
        )
    );
}

// r[verify kiln.monorepo.changed]
#[test]
fn changed_files_are_exact_with_renames_new_references_and_bounds() -> crate::support::TestResult {
    let root = tempfile::tempdir().map_err(crate::support::err)?;
    let (repository, base) = super::helpers::workspace_repository(root.path())?;
    let workdir = repository
        .workdir()
        .ok_or_else(|| "workdir missing".to_owned())?
        .to_path_buf();
    std::fs::rename(
        workdir.join("crates/c/src/lib.rs"),
        workdir.join("crates/c/src/renamed.rs"),
    )
    .map_err(crate::support::err)?;
    let renamed = super::helpers::commit_files(
        &repository,
        &[("crates/a/src/lib.rs", "pub fn a2() {}\n")],
        "rename",
    )?;
    let bounds = kiln_web_service::monorepo::CHANGED_BOUNDS;
    let kiln_ci_core::monorepo::ChangedFiles::Exact(paths) =
        kiln_web_service::monorepo::changed_files(&repository, Some(&base), &renamed, bounds)
    else {
        return Err("exact diff expected".to_owned());
    };
    let expected: std::collections::BTreeSet<String> = [
        "crates/a/src/lib.rs",
        "crates/c/src/lib.rs",
        "crates/c/src/renamed.rs",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(paths, expected, "a rename contributes both paths");
    // A new reference has no previous head: explicit fallback, never a partial list.
    assert_eq!(
        kiln_web_service::monorepo::changed_files(&repository, None, &renamed, bounds),
        kiln_ci_core::monorepo::ChangedFiles::Fallback(kiln_ci_core::monorepo::ChangedFallback::NoBase)
    );
    let bytes: usize = expected.iter().map(String::len).sum();
    assert_changed_bounds(&repository, &base, &renamed, bytes);
    // A base outside the object store is a read error, not an empty diff.
    assert_eq!(
        kiln_web_service::monorepo::changed_files(
            &repository,
            Some(&"b".repeat(40)),
            &renamed,
            bounds,
        ),
        kiln_ci_core::monorepo::ChangedFiles::Fallback(
            kiln_ci_core::monorepo::ChangedFallback::ReadError
        )
    );
    Ok(())
}

#[test]
fn unscoped_repository_state_keeps_the_previous_record_shape() -> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let started = crate::support::client::start(&mut engine, "unscoped")?;
    let run = crate::support::client::value(&started)?;
    assert!(run.get("affected").is_none());
    assert!(run.get("project_root").is_none());
    assert_eq!(
        crate::support::client::field(&run, "source_revision")?,
        &serde_json::json!(revision)
    );
    drop(engine);
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let heads_json: String = connection
        .query_row(
            "SELECT automation_heads_json FROM service_meta WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(crate::support::err)?;
    let (affected_json, scope_json): (Option<String>, Option<String>) = connection
        .query_row(
            "SELECT affected_json, scope_json FROM runs WHERE run_id=?1",
            rusqlite::params![crate::support::client::str_field(&run, "id")?],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(crate::support::err)?;
    drop(connection);
    assert!(affected_json.is_none(), "unscoped state gained affected");
    assert!(scope_json.is_none(), "unscoped state gained scope");
    assert_eq!(heads_json, "{}", "unscoped state gained heads");
    let mut engine = crate::support::env::open(profile, backend)?;
    let projects = crate::support::client::get(
        &mut engine,
        "/api/projects",
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(
        crate::support::client::value(&projects)?.pointer("/available/0/scope"),
        Some(&serde_json::Value::Null)
    );
    drop(root);
    Ok(())
}

// r[verify kiln.work.monorepo.facts]
#[test]
fn work_ci_facts_mirror_the_admitted_monorepo_without_dispatch() -> crate::support::TestResult {
    let root = tempfile::tempdir().map_err(crate::support::err)?;
    let (repository, _) = super::helpers::workspace_repository(root.path())?;
    let path = repository
        .workdir()
        .ok_or_else(|| "workdir missing".to_owned())?
        .to_path_buf();
    let profile = super::helpers::monorepo_profile(root.path(), &path)?;
    let key = profile
        .projects
        .first()
        .ok_or_else(|| "project missing".to_owned())?
        .repository_key();
    let (engine, _) = super::helpers::open_projects(profile)?;
    let facts = engine.work_ci_facts();
    assert_eq!(
        facts
            .projects()
            .iter()
            .map(|project| project.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c", "whole"]
    );
    let canonical = path.to_string_lossy().trim_end_matches('/').to_owned();
    assert!(
        facts
            .projects()
            .iter()
            .all(|project| project.repository_key == key)
    );
    assert!(
        facts
            .projects()
            .iter()
            .all(|project| project.repository == canonical)
    );
    assert_eq!(
        facts
            .project("a")
            .and_then(|project| project.scope_root.as_deref()),
        Some("crates/a")
    );
    assert_eq!(
        facts
            .project("whole")
            .and_then(|project| project.scope_root.as_deref()),
        None
    );
    Ok(())
}
