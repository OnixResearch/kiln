use std::os::unix::fs::PermissionsExt as _;

pub(super) type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) const ALICE: &str = "local:author";
pub(super) const BOB: &str = "local:reviewer";
pub(super) const MAIN: &str = "refs/heads/main";
pub(super) const RELEASE: &str = "refs/heads/release";
pub(super) const SOURCE: &str = "refs/heads/review/topic";
pub(super) const EXPLICIT: &str = "refs/heads/team/topic";

pub(super) struct Fixture {
    _temp: tempfile::TempDir,
    pub(super) profile: kiln_web_service::code_review::Profile,
    pub(super) base: git2::Oid,
    pub(super) first: git2::Oid,
    pub(super) second: git2::Oid,
}

impl Fixture {
    pub(super) fn new() -> TestResult<Self> {
        let temp = tempfile::tempdir()?;
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700))?;
        let repository_path = temp.path().join("review.git");
        let repository = git2::Repository::init_bare(&repository_path)?;
        let base = commit(&repository, None, "one\ntwo\n")?;
        let first = commit(&repository, Some(base), "one\nchanged\n")?;
        let second = commit(&repository, Some(first), "one\nchanged again\n")?;
        repository.reference(MAIN, base, false, "fixture")?;
        repository.reference(RELEASE, base, false, "fixture")?;
        repository.reference(SOURCE, first, false, "fixture")?;
        repository.reference(EXPLICIT, first, false, "fixture")?;
        let canonical = repository_path.canonicalize()?;
        let repository_id =
            kiln_codec::identity_from_bytes(canonical.to_str().ok_or("path encoding")?.as_bytes())?;
        let profile = build_profile(temp.path(), &repository_path, repository_id.as_str())?;
        Ok(Self {
            _temp: temp,
            profile,
            base,
            first,
            second,
        })
    }

    pub(super) fn workspace(&self) -> TestResult<kiln_web_service::code_review::Workspace> {
        Ok(kiln_web_service::code_review::Workspace::new(Some(
            self.profile.clone(),
        ))?)
    }

    pub(super) fn move_source(&self, source_ref: &str, commit_id: git2::Oid) -> TestResult {
        git2::Repository::open_bare(&self.profile.provider.repository_path)?.reference(
            source_ref,
            commit_id,
            true,
            "fixture branch update",
        )?;
        Ok(())
    }

    pub(super) fn target(&self, reference: &str) -> TestResult<git2::Oid> {
        git2::Repository::open_bare(&self.profile.provider.repository_path)?
            .find_reference(reference)?
            .target()
            .ok_or_else(|| "not a direct ref".into())
    }
}

fn build_profile(
    root: &std::path::Path,
    repository_path: &std::path::Path,
    repository_id: &str,
) -> TestResult<kiln_web_service::code_review::Profile> {
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.code-review-profile.v1",
        "database": root.join("review.sqlite"),
        "project": "project",
        "provider": {
            "repository_id": repository_id,
            "repository_path": repository_path,
            "target_refs": [MAIN, RELEASE],
            "capabilities": ["inspect", "compare", "register"]
        },
        "policy": {
            "id": "review-policy",
            "eligible_reviewers": [BOB],
            "submitters": [BOB],
            "minimum_approvals": 1,
            "require_ci": true
        },
        "read_principals": [ALICE, BOB],
        "write_principals": [ALICE, BOB],
        "signature_name": "Review service",
        "signature_email": "review@example.invalid",
        "intake": {
            "default_target_ref": MAIN,
            "mappings": [{"source_ref": EXPLICIT, "target_ref": RELEASE, "principal": ALICE}]
        }
    }))?)
}

fn commit(
    repository: &git2::Repository,
    parent: Option<git2::Oid>,
    contents: &str,
) -> TestResult<git2::Oid> {
    let mut builder = repository.treebuilder(None)?;
    builder.insert("file.txt", repository.blob(contents.as_bytes())?, 0o100644)?;
    let tree = repository.find_tree(builder.write()?)?;
    let signature = git2::Signature::new(
        "Fixture",
        "fixture@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let parent = parent.map(|oid| repository.find_commit(oid)).transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    Ok(repository.commit(None, &signature, &signature, "fixture", &tree, &parents)?)
}

pub(super) struct SubmitInput<'a> {
    pub(super) request_id: &'a str,
    pub(super) source_ref: &'a str,
    pub(super) expected_commit: Option<String>,
    pub(super) actor: &'a str,
}

pub(super) fn submit(
    workspace: &kiln_web_service::code_review::Workspace,
    input: SubmitInput<'_>,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    let body = serde_json::json!({
        "request_id": input.request_id,
        "change_id": null,
        "expected_version": null,
        "action": {
            "type": "contribute",
            "source_ref": input.source_ref,
            "expected_commit": input.expected_commit,
            "title": "Branch contribution",
            "description": "Local admitted branch",
            "wip": false
        }
    });
    Ok(workspace.response(
        "POST",
        "/api/code-review/commands",
        &serde_json::to_vec(&body)?,
        context(input.actor),
    ))
}

pub(super) fn context(actor: &str) -> kiln_web_service::code_review::RequestContext<'_> {
    kiln_web_service::code_review::RequestContext {
        role: kiln_web_service::engine::Role::Viewer,
        principal: actor,
        now_ms: 1000,
        ci: &[],
    }
}

pub(super) fn read(
    workspace: &kiln_web_service::code_review::Workspace,
    path: &str,
    actor: &str,
) -> TestResult<serde_json::Value> {
    accepted(workspace.response("GET", path, &[], context(actor)))
}

pub(super) fn accepted(
    response: kiln_web_service::engine::ApiResponse,
) -> TestResult<serde_json::Value> {
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    Ok(serde_json::from_slice(&response.body)?)
}

pub(super) fn field<'a>(
    value: &'a serde_json::Value,
    path: &str,
) -> TestResult<&'a serde_json::Value> {
    value
        .pointer(path)
        .ok_or_else(|| format!("missing {path}: {value}").into())
}

pub(super) fn rejected(
    response: kiln_web_service::engine::ApiResponse,
    status: u16,
    code: &str,
) -> TestResult {
    assert_eq!(
        response.status,
        status,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    let value: serde_json::Value = serde_json::from_slice(&response.body)?;
    assert_eq!(field(&value, "/code")?, code);
    Ok(())
}

pub(super) fn change(
    workspace: &kiln_web_service::code_review::Workspace,
    id: &str,
) -> TestResult<serde_json::Value> {
    Ok(field(
        &read(workspace, &format!("/api/code-review/changes/{id}"), ALICE)?,
        "/change",
    )?
    .clone())
}

pub(super) fn change_id(response: &serde_json::Value) -> TestResult<&str> {
    response
        .pointer("/change/id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing change ID".into())
}
