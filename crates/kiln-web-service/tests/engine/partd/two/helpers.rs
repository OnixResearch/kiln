use hmac::Mac as _;
use std::os::unix::fs::PermissionsExt as _;

const SECRET: &[u8] = b"private-github-test-secret";

pub fn policy(
    root: &std::path::Path,
    triggers: serde_json::Value,
    schedules: serde_json::Value,
) -> crate::support::TestResult<kiln_web_service::automation::AutomationProfile> {
    let secret = root.join("github.secret");
    std::fs::write(&secret, SECRET).map_err(crate::support::err)?;
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600))
        .map_err(crate::support::err)?;
    let list = triggers
        .as_array()
        .ok_or_else(|| "triggers array missing".to_owned())?;
    let triggers = list
        .iter()
        .cloned()
        .map(|mut trigger| {
            crate::support::client::set(&mut trigger, "secret_file", serde_json::json!(secret))?;
            Ok(trigger)
        })
        .collect::<crate::support::TestResult<Vec<_>>>()?;
    serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-automation.v1",
        "max_records": 100,
        "status_limit": 20,
        "max_event_bytes": 65536,
        "max_tick_effects": 2,
        "triggers": triggers,
        "schedules": schedules,
        "notifications": []
    }))
    .map_err(crate::support::err)
}

pub fn push(revision: &str) -> crate::support::TestResult<Vec<u8>> {
    serde_json::to_vec(&serde_json::json!({
        "repository": {
            "id": 42,
            "name": "source",
            "full_name": "fixture/source",
            "owner": {"login": "fixture"}
        },
        "ref": "refs/heads/main",
        "after": revision,
        "deleted": false
    }))
    .map_err(crate::support::err)
}

pub fn signed(
    delivery: &str,
    body: &[u8],
) -> crate::support::TestResult<kiln_adapter_github::events::DeliveryHeaders> {
    let mut mac =
        hmac::Hmac::<sha2::Sha256>::new_from_slice(SECRET).map_err(crate::support::err)?;
    mac.update(body);
    let signature: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(kiln_adapter_github::events::DeliveryHeaders {
        delivery: delivery.into(),
        event: "push".into(),
        signature: format!("sha256={signature}"),
    })
}

/// Commit `path` on refs/heads/main of the fixture repository.
pub fn commit(
    profile: &kiln_web_service::profile::ServiceProfile,
    path: &str,
) -> crate::support::TestResult<String> {
    let repository_path = &profile
        .projects
        .first()
        .ok_or_else(|| "project missing".to_owned())?
        .repository_path;
    let repository = git2::Repository::open(repository_path).map_err(crate::support::err)?;
    std::fs::write(repository_path.join(path), path.as_bytes()).map_err(crate::support::err)?;
    let mut index = repository.index().map_err(crate::support::err)?;
    index
        .add_path(std::path::Path::new(path))
        .map_err(crate::support::err)?;
    let tree_id = index.write_tree().map_err(crate::support::err)?;
    let tree = repository.find_tree(tree_id).map_err(crate::support::err)?;
    let parent = repository
        .revparse_single("refs/heads/main")
        .map_err(crate::support::err)?
        .peel_to_commit()
        .map_err(crate::support::err)?;
    let signature =
        git2::Signature::now("test", "test@example.invalid").map_err(crate::support::err)?;
    let commit_id = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            path,
            &tree,
            &[&parent],
        )
        .map_err(crate::support::err)?;
    Ok(commit_id.to_string())
}

pub fn sources(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<Vec<serde_json::Value>> {
    let response = crate::support::client::get(
        engine,
        "/api/automation",
        kiln_web_service::engine::Role::Operator,
    )?;
    let view = crate::support::client::value(&response)?;
    let Some(list) = view.get("sources").and_then(serde_json::Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(list.clone())
}
