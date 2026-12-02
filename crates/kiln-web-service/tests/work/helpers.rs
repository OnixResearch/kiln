use std::os::unix::fs::PermissionsExt as _;

pub type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub const ALICE: &str = "local:operator";
pub const BOB: &str = "tailscale:42";
pub const COMMIT_TIMESTAMP_SECS: i64 = 1_700_000_000;

pub struct Fixture {
    pub temp: tempfile::TempDir,
    pub profile: kiln_web_service::work::Profile,
}

impl Fixture {
    pub fn new() -> TestResult<Self> {
        let temp = tempfile::tempdir()?;
        let git_directory = temp.path().join("work.git");
        let repository = git2::Repository::init_bare(&git_directory)?;
        std::fs::set_permissions(&git_directory, std::fs::Permissions::from_mode(0o700))?;
        let tree = repository.find_tree(repository.treebuilder(None)?.write()?)?;
        let sig_time = git2::Time::new(COMMIT_TIMESTAMP_SECS, 0);
        let signature = git2::Signature::new("Existing owner", "owner@example.invalid", &sig_time)?;
        let base = repository.commit(
            Some("refs/heads/keep"),
            &signature,
            &signature,
            "unrelated",
            &tree,
            &[],
        )?;
        repository.set_head("refs/heads/keep")?;
        repository.reference("refs/foreign/preexisting", base, false, "fixture")?;
        let seed = temp.path().join("service.seed");
        std::fs::write(&seed, [7_u8; 32])?;
        std::fs::set_permissions(&seed, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            temp,
            profile: kiln_web_service::work::Profile {
                schema: "kiln.web-work.v1".into(),
                git_directory,
                signer_seed_file: seed,
                write_principals: vec![ALICE.into(), BOB.into()],
            },
        })
    }

    pub fn workspace(&self) -> TestResult<kiln_web_service::work::Workspace> {
        Ok(kiln_web_service::work::Workspace::new(Some(
            self.profile.clone(),
        ))?)
    }

    pub fn repository(&self) -> TestResult<git2::Repository> {
        Ok(git2::Repository::open_bare(&self.profile.git_directory)?)
    }
}

pub fn field<'a>(value: &'a serde_json::Value, path: &str) -> TestResult<&'a serde_json::Value> {
    value
        .pointer(path)
        .ok_or_else(|| format!("fixture field absent: {path}").into())
}

pub fn text<'a>(value: &'a serde_json::Value, path: &str) -> TestResult<&'a str> {
    field(value, path)?
        .as_str()
        .ok_or_else(|| format!("{path} is not text").into())
}

pub fn body(response: &kiln_web_service::engine::ApiResponse) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&response.body)?)
}

pub fn post(
    workspace: &kiln_web_service::work::Workspace,
    command: &serde_json::Value,
    actor: &str,
    now: i64,
) -> TestResult<kiln_web_service::engine::ApiResponse> {
    Ok(workspace.response(
        "POST",
        "/api/work/commands",
        &serde_json::to_vec(command)?,
        kiln_web_service::engine::Role::Operator,
        actor,
        now,
    ))
}

pub fn create(request: &str, kind: &str, fields: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "request_id": request,
        "object_id": null,
        "expected_head": null,
        "action": {"type": "create", "kind": kind, "fields": fields}
    })
}

pub fn change(
    request: &str,
    record: &serde_json::Value,
    action: serde_json::Value,
) -> TestResult<serde_json::Value> {
    Ok(serde_json::json!({
        "request_id": request,
        "object_id": field(record, "/id")?,
        "expected_head": field(record, "/head")?,
        "action": action
    }))
}

pub fn accepted(response: kiln_web_service::engine::ApiResponse) -> TestResult<serde_json::Value> {
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    Ok(field(&body(&response)?, "/object")?.clone())
}

pub fn get(
    workspace: &kiln_web_service::work::Workspace,
    id: &str,
    actor: &str,
) -> kiln_web_service::engine::ApiResponse {
    workspace.response(
        "GET",
        &format!("/api/work/objects/{id}"),
        &[],
        kiln_web_service::engine::Role::Viewer,
        actor,
        999,
    )
}

pub fn set(
    value: &mut serde_json::Value,
    path: &str,
    replacement: serde_json::Value,
) -> TestResult {
    let (parent, key) = path.rsplit_once('/').ok_or("path must start with /")?;
    value
        .pointer_mut(parent)
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| format!("{parent} is not an object"))?
        .insert(key.to_owned(), replacement);
    Ok(())
}

pub fn set_status(
    request: &str,
    record: &serde_json::Value,
    status: &str,
) -> TestResult<serde_json::Value> {
    change(
        request,
        record,
        serde_json::json!({"type": "set_status", "status": status}),
    )
}
