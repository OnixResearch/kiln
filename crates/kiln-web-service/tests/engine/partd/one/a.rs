fn invalid_scope_error(
    root: &std::path::Path,
    path: &std::path::Path,
    id: &str,
    scope: serde_json::Value,
) -> crate::support::TestResult<String> {
    let projects = vec![
        super::helpers::project(root, path, "whole", serde_json::Value::Null)?,
        super::helpers::project(root, path, id, scope)?,
    ];
    let profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(super::helpers::service_value(root, projects))
            .map_err(crate::support::err)?;
    profile
        .admit()
        .err()
        .ok_or_else(|| "invalid scope admitted".to_owned())
}

fn assert_invalid_and_limit_scopes(
    root: &std::path::Path,
    path: &std::path::Path,
) -> crate::support::TestResult {
    let parent = invalid_scope_error(
        root,
        path,
        "escape",
        serde_json::json!({"root": "crates/../secret"}),
    )?;
    assert!(parent.contains("\"escape\""), "{parent}");
    assert!(parent.contains("scope.root"), "{parent}");
    let absolute =
        invalid_scope_error(root, path, "absolute", serde_json::json!({"root": "/etc"}))?;
    assert!(absolute.contains("\"absolute\""), "{absolute}");
    assert!(absolute.contains("scope.root"), "{absolute}");
    let over_limit = kiln_ci_core::monorepo::MAX_SCOPE_PATTERNS + 1;
    let many: Vec<String> = (0..over_limit).map(|i| format!("src/{i}/**")).collect();
    let include = invalid_scope_error(
        root,
        path,
        "wide",
        serde_json::json!({"root": "crates/a", "include": many}),
    )?;
    assert!(include.contains("\"wide\""), "{include}");
    assert!(include.contains("scope.include"), "{include}");
    let at_limit: Vec<String> = (0..kiln_ci_core::monorepo::MAX_SCOPE_PATTERNS)
        .map(|i| format!("src/{i}/**"))
        .collect();
    let edge = super::helpers::project(
        root,
        path,
        "edge",
        serde_json::json!({"root": "crates/a", "include": at_limit}),
    )?;
    let profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(super::helpers::service_value(root, vec![edge]))
            .map_err(crate::support::err)?;
    profile.admit().map_err(crate::support::err)?;
    Ok(())
}

fn assert_unknown_and_aliased_scopes(
    root: &std::path::Path,
    path: &std::path::Path,
) -> crate::support::TestResult {
    // Unknown scope fields never reach admission.
    let mut unknown = super::helpers::service_value(
        root,
        vec![super::helpers::project(
            root,
            path,
            "a",
            serde_json::json!({"root": "crates/a", "languages": ["rust"]}),
        )?],
    );
    assert!(
        serde_json::from_value::<kiln_web_service::profile::ServiceProfile>(unknown.clone())
            .is_err()
    );
    let bad_graph = super::helpers::project(
        root,
        path,
        "a",
        serde_json::json!({"root": "crates/a", "graphs": ["bazel"]}),
    )?;
    crate::support::client::set(&mut unknown, "projects", serde_json::json!([bad_graph]))?;
    assert!(serde_json::from_value::<kiln_web_service::profile::ServiceProfile>(unknown).is_err());
    // One repository reached through an alias must use the canonical spelling.
    let alias = root.join("alias");
    std::os::unix::fs::symlink(path, &alias).map_err(crate::support::err)?;
    let aliased_projects = vec![
        super::helpers::project(root, path, "a", super::helpers::crate_scope("a"))?,
        super::helpers::project(root, &alias, "b", super::helpers::crate_scope("b"))?,
    ];
    let aliased: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(super::helpers::service_value(root, aliased_projects))
            .map_err(crate::support::err)?;
    let error = aliased
        .admit()
        .err()
        .ok_or_else(|| "aliased repository admitted".to_owned())?;
    assert!(error.contains("project b repository_path"), "{error}");
    Ok(())
}

// r[verify kiln.monorepo.scope]
// r[verify kiln.monorepo.scope.scenario.invalid]
#[test]
fn scope_admission_names_project_and_field_and_old_profiles_load() -> crate::support::TestResult {
    let root = tempfile::tempdir().map_err(crate::support::err)?;
    let (repository, _) = super::helpers::workspace_repository(root.path())?;
    let path = repository
        .workdir()
        .ok_or_else(|| "workdir missing".to_owned())?
        .to_path_buf();
    let profile = super::helpers::monorepo_profile(root.path(), &path)?;
    profile.admit().map_err(crate::support::err)?;
    let keys: std::collections::BTreeSet<String> = profile
        .projects
        .iter()
        .map(kiln_web_service::profile::ProjectProfile::repository_key)
        .collect();
    assert_eq!(keys.len(), 1, "projects on one repository share one key");
    // An unscoped profile written before monorepo support still admits unchanged.
    let old = super::helpers::service_value(
        root.path(),
        vec![super::helpers::project(
            root.path(),
            &path,
            "whole",
            serde_json::Value::Null,
        )?],
    );
    let first_project = crate::support::client::field(&old, "projects")?
        .as_array()
        .and_then(|items| items.first())
        .ok_or_else(|| "old project missing".to_owned())?;
    assert!(first_project.get("scope").is_none());
    let old_profile: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(old).map_err(crate::support::err)?;
    old_profile.admit().map_err(crate::support::err)?;
    let scope_view = old_profile
        .projects
        .first()
        .ok_or_else(|| "project missing".to_owned())?
        .scope_view()
        .map_err(crate::support::err)?;
    assert_eq!(scope_view, serde_json::Value::Null);
    assert_invalid_and_limit_scopes(root.path(), &path)?;
    assert_unknown_and_aliased_scopes(root.path(), &path)?;
    Ok(())
}
