pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub fn signature() -> Result<git2::Signature<'static>, git2::Error> {
    git2::Signature::new(
        "Source fixture",
        "source@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )
}

pub fn set_main_head(repository: &git2::Repository, oid: git2::Oid) -> TestResult {
    repository.reference("refs/heads/main", oid, true, "fixture")?;
    repository.set_head("refs/heads/main")?;
    Ok(())
}

fn insert_tree_entry(
    repository: &git2::Repository,
    builder: &mut git2::TreeBuilder<'_>,
    name: &str,
    body: &str,
) -> TestResult {
    let blob = repository.blob(body.as_bytes())?;
    let path = std::path::Path::new(name);
    let mut parts = path.components();
    let first = parts.next();
    if parts.next().is_none() {
        let leaf = first
            .and_then(|part| part.as_os_str().to_str())
            .ok_or("fixture name")?;
        builder.insert(leaf, blob, 0o100_644)?;
    } else {
        let mut directory = repository.treebuilder(None)?;
        let rest: Vec<_> = name.splitn(2, '/').collect();
        let dir_name = rest.first().copied().ok_or("missing directory segment")?;
        let leaf = rest.get(1).copied().ok_or("missing leaf segment")?;
        directory.insert(leaf, blob, 0o100_644)?;
        let subtree = directory.write()?;
        builder.insert(dir_name, subtree, 0o040_000)?;
    }
    Ok(())
}

pub fn commit(
    repository: &git2::Repository,
    files: &[(&str, &str)],
    message: &str,
    parent: Option<git2::Oid>,
) -> TestResult<git2::Oid> {
    let mut builder = repository.treebuilder(None)?;
    for (name, body) in files {
        insert_tree_entry(repository, &mut builder, name, body)?;
    }
    let tree_id = builder.write()?;
    let tree = repository.find_tree(tree_id)?;
    let parents: Vec<_> = parent
        .into_iter()
        .filter_map(|oid| repository.find_commit(oid).ok())
        .collect();
    let borrowed: Vec<_> = parents.iter().collect();
    let sig = signature()?;
    Ok(repository.commit(None, &sig, &sig, message, &tree, &borrowed)?)
}

pub fn commit_nested(
    repository: &git2::Repository,
    files: &[(&str, &str)],
    message: &str,
    parent: Option<git2::Oid>,
) -> TestResult<git2::Oid> {
    let mut update = git2::build::TreeUpdateBuilder::new();
    for (path, body) in files {
        let blob = repository.blob(body.as_bytes())?;
        update.upsert(*path, blob, git2::FileMode::Blob);
    }
    let empty_oid = repository.treebuilder(None)?.write()?;
    let empty_tree = repository.find_tree(empty_oid)?;
    let tree_oid = update.create_updated(repository, &empty_tree)?;
    let tree = repository.find_tree(tree_oid)?;
    let parents: Vec<_> = parent
        .into_iter()
        .filter_map(|oid| repository.find_commit(oid).ok())
        .collect();
    let borrowed: Vec<_> = parents.iter().collect();
    let sig = signature()?;
    let oid = repository.commit(None, &sig, &sig, message, &tree, &borrowed)?;
    set_main_head(repository, oid)?;
    Ok(oid)
}

pub fn policy(
    id: &str,
    kind: &str,
    path: &std::path::Path,
) -> kiln_web_service::sources::SourcePolicy {
    kiln_web_service::sources::SourcePolicy {
        id: id.into(),
        label: format!("Source {id}"),
        kind: kind.into(),
        path: path.to_owned(),
        channel: None,
        executable: None,
    }
}

pub fn admitted(value: serde_json::Value) -> Result<kiln_web_service::sources::Profile, String> {
    let profile: kiln_web_service::sources::Profile =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    profile.admit().map(|()| profile)
}

pub fn browser(
    sources: Vec<kiln_web_service::sources::SourcePolicy>,
) -> TestResult<kiln_web_service::sources::Browser> {
    Ok(kiln_web_service::sources::Browser::new(Some(
        kiln_web_service::sources::Profile {
            schema: "kiln.web-sources.v1".into(),
            sources,
        },
    ))?)
}

pub fn restricted_browser(
    sources: Vec<kiln_web_service::sources::SourcePolicy>,
) -> TestResult<kiln_web_service::sources::Browser> {
    Ok(kiln_web_service::sources::Browser::restricted(Some(
        kiln_web_service::sources::Profile {
            schema: "kiln.web-sources.v1".into(),
            sources,
        },
    ))?)
}

pub fn value(response: &kiln_web_service::engine::ApiResponse) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&response.body)?)
}

pub fn get(
    browser: &kiln_web_service::sources::Browser,
    target: &str,
) -> TestResult<serde_json::Value> {
    value(&browser.response("GET", target, &[], kiln_web_service::engine::Role::Viewer))
}

pub fn rejects(
    browser: &kiln_web_service::sources::Browser,
    target: &str,
    status: u16,
    code: &str,
) -> TestResult {
    let response = browser.response("GET", target, &[], kiln_web_service::engine::Role::Viewer);
    assert_eq!(response.status, status, "{target}");
    assert_eq!(
        value(&response)?
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some(code),
        "{target}"
    );
    Ok(())
}

pub fn git_fixture(root: &std::path::Path) -> TestResult<(git2::Repository, git2::Oid, git2::Oid)> {
    let repository = git2::Repository::init(root.join("work"))?;
    let first = commit(
        &repository,
        &[
            ("README.md", "# fixture\n"),
            ("src/main.rs", "fn main() {}\n"),
        ],
        "Initial fixture commit",
        None,
    )?;
    let second = commit(
        &repository,
        &[
            ("README.md", "# fixture v2\n"),
            ("src/main.rs", "fn main() { println!(); }\n"),
        ],
        "Second fixture commit",
        Some(first),
    )?;
    set_main_head(&repository, second)?;
    Ok((repository, first, second))
}
