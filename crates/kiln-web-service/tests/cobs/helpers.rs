pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const NATIVE_ID: &str = "rad:zFixtureOnix";
pub const RECORDED_AT_MS: i64 = 1_700_000_000_000;
const RECORDED_AT_SECS: i64 = 1_700_000_000;

const MAX_REPO_FILES: usize = 4096;
const MAX_REPO_DIRS: usize = 512;
const MAX_REFS: usize = 1024;
const MAX_ACTIONS: usize = 256;

pub struct RecordSpec<'a> {
    pub type_name: &'a str,
    pub message: &'a str,
    pub actions: &'a [serde_json::Value],
    pub parents: &'a [git2::Oid],
}

pub fn signature() -> TestResult<git2::Signature<'static>> {
    Ok(git2::Signature::new(
        "COB fixture",
        "cob@example.invalid",
        &git2::Time::new(RECORDED_AT_SECS, 0),
    )?)
}

pub fn operation(
    repository: &git2::Repository,
    entries: &[(&str, Vec<u8>)],
    message: &str,
    parents: &[git2::Oid],
) -> TestResult<git2::Oid> {
    let mut builder = repository.treebuilder(None)?;
    for (name, bytes) in entries {
        let blob = repository.blob(bytes)?;
        let _entry = builder.insert(*name, blob, 0o100644)?;
    }
    let tree_id = builder.write()?;
    let tree = repository.find_tree(tree_id)?;
    let mut parent_commits = Vec::with_capacity(parents.len());
    for id in parents {
        if parent_commits.len() >= MAX_ACTIONS {
            return Err("parent commit limit exceeded".into());
        }
        parent_commits.push(repository.find_commit(*id)?);
    }
    let parent_refs: Vec<&git2::Commit<'_>> = parent_commits.iter().collect();
    let sig = signature()?;
    Ok(repository.commit(None, &sig, &sig, message, &tree, &parent_refs)?)
}

pub fn entries(
    type_name: &str,
    actions: &[serde_json::Value],
) -> TestResult<Vec<(String, Vec<u8>)>> {
    let mut items = Vec::with_capacity(actions.len().saturating_add(1));
    items.push((
        "manifest".into(),
        serde_json::to_vec(&serde_json::json!({"typeName": type_name, "version": 1}))?,
    ));
    for (index, item) in actions.iter().enumerate() {
        if items.len() > MAX_ACTIONS {
            return Err("action entry limit exceeded".into());
        }
        items.push((index.to_string(), serde_json::to_vec(item)?));
    }
    Ok(items)
}

pub fn record_operation(
    repository: &git2::Repository,
    spec: &RecordSpec<'_>,
) -> TestResult<git2::Oid> {
    let stored = entries(spec.type_name, spec.actions)?;
    let borrowed: Vec<(&str, Vec<u8>)> = stored
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.clone()))
        .collect();
    operation(repository, &borrowed, spec.message, spec.parents)
}

pub fn create_reference(
    repository: &git2::Repository,
    name: &str,
    target: git2::Oid,
    is_forced: bool,
    log_message: &str,
) -> TestResult {
    let _reference = repository.reference(name, target, is_forced, log_message)?;
    Ok(())
}

pub fn policy(
    id: &str,
    native_id: &str,
    path: &std::path::Path,
) -> kiln_web_service::cobs::RepositoryPolicy {
    kiln_web_service::cobs::RepositoryPolicy {
        id: id.into(),
        label: format!("Onix {id}"),
        repository_id: native_id.into(),
        git_directory: path.to_owned(),
    }
}

pub fn browser(
    repositories: Vec<kiln_web_service::cobs::RepositoryPolicy>,
) -> TestResult<kiln_web_service::cobs::Browser> {
    Ok(kiln_web_service::cobs::Browser::new(Some(
        kiln_web_service::cobs::Profile {
            schema: "kiln.web-cobs.v1".into(),
            repositories,
        },
    ))?)
}

pub fn value(response: &kiln_web_service::engine::ApiResponse) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&response.body)?)
}

pub fn member<I: serde_json::value::Index>(
    root: &serde_json::Value,
    key: I,
) -> TestResult<&serde_json::Value> {
    root.get(key).ok_or_else(|| "fixture member absent".into())
}

pub fn insert(
    root: &mut serde_json::Value,
    path: &str,
    key: &str,
    item: serde_json::Value,
) -> TestResult {
    let object = root
        .pointer_mut(path)
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("fixture object absent")?;
    let _previous = object.insert(key.to_owned(), item);
    Ok(())
}

pub fn get(
    browser: &kiln_web_service::cobs::Browser,
    target: &str,
) -> TestResult<serde_json::Value> {
    let response = browser.response("GET", target, &[], kiln_web_service::engine::Role::Viewer);
    let parsed = value(&response)?;
    assert_eq!(response.status, 200, "{target}: {parsed}");
    Ok(parsed)
}

pub fn rejects(
    browser: &kiln_web_service::cobs::Browser,
    target: &str,
    status: u16,
    code: &str,
) -> TestResult {
    let response = browser.response("GET", target, &[], kiln_web_service::engine::Role::Viewer);
    let parsed = value(&response)?;
    assert_eq!(response.status, status, "{target}: {parsed}");
    assert_eq!(*member(&parsed, "code")?, code, "{target}");
    Ok(())
}

pub fn detail_target(type_name: &str, root: git2::Oid) -> String {
    format!("/api/cobs/object?repository=onix&type={type_name}&object={root}")
}

// Compare actual ref targets and every repository file, not just API counts.
// A read must not pack refs, rewrite configuration, add objects, or leave locks.
pub fn repository_files(
    root: &std::path::Path,
) -> TestResult<std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>> {
    let mut files = std::collections::BTreeMap::new();
    let mut pending = Vec::with_capacity(64);
    pending.push(root.to_path_buf());
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if pending.len() >= MAX_REPO_DIRS {
                    return Err("repository directory limit exceeded".into());
                }
                pending.push(path);
            } else {
                if files.len() >= MAX_REPO_FILES {
                    return Err("repository file limit exceeded".into());
                }
                let relative = path.strip_prefix(root)?.to_owned();
                let _previous = files.insert(relative, std::fs::read(&path)?);
            }
        }
    }
    Ok(files)
}

pub fn refs(
    repository: &git2::Repository,
) -> TestResult<std::collections::BTreeMap<String, git2::Oid>> {
    let mut table = std::collections::BTreeMap::new();
    for reference in repository.references()? {
        if table.len() >= MAX_REFS {
            return Err("repository reference limit exceeded".into());
        }
        let reference = reference?;
        let name = reference.name()?.to_owned();
        let target = reference
            .target()
            .ok_or("fixture reference target absent")?;
        let _previous = table.insert(name, target);
    }
    Ok(table)
}
