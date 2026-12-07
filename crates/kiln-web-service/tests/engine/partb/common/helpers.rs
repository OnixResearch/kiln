use hmac::Mac as _;
use std::os::unix::fs::PermissionsExt as _;

pub struct Approval<'a> {
    pub run: &'a str,
    pub commit: &'a str,
    pub id: &'a str,
    pub role: kiln_web_service::engine::Role,
    pub key: &'a str,
}

pub fn tick(engine: &mut kiln_web_service::engine::Engine) -> crate::support::TestResult {
    let notifications = engine.tick_automation().map_err(crate::support::err)?;
    crate::support::env::finish_notifications(engine, notifications)
}

pub fn policy(
    root: &std::path::Path,
) -> crate::support::TestResult<kiln_web_service::automation::AutomationProfile> {
    let secret = root.join("github.secret");
    std::fs::write(&secret, b"private-github-test-secret").map_err(crate::support::err)?;
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600))
        .map_err(crate::support::err)?;
    serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-automation.v1",
        "max_records": 100,
        "status_limit": 10,
        "max_event_bytes": 65536,
        "max_tick_effects": 2,
        "triggers": [{
            "id": "github",
            "project_id": "fixture",
            "reference": "refs/heads/main",
            "repository": {
                "owner": "fixture",
                "repository": "source",
                "repository_id": 42,
                "allow_fork_pull_requests": false
            },
            "secret_file": secret,
            "enabled": true,
            "push": true,
            "pull_request": true,
            "pull_request_base": "main"
        }],
        "schedules": [{
            "id": "periodic",
            "project_id": "fixture",
            "reference": "refs/heads/main",
            "enabled": false,
            "interval_ms": 60000,
            "min_interval_ms": 1000,
            "max_interval_ms": 3_600_000,
            "next_due_ms": null
        }],
        "notifications": []
    }))
    .map_err(crate::support::err)
}

pub fn repository() -> serde_json::Value {
    serde_json::json!({
        "id": 42,
        "name": "source",
        "full_name": "fixture/source",
        "owner": {"login": "fixture"}
    })
}

pub fn push(revision: &str) -> crate::support::TestResult<Vec<u8>> {
    serde_json::to_vec(&serde_json::json!({
        "repository": repository(),
        "ref": "refs/heads/main",
        "after": revision,
        "deleted": false
    }))
    .map_err(crate::support::err)
}

pub fn signed(
    delivery: &str,
    event: &str,
    body: &[u8],
) -> crate::support::TestResult<kiln_adapter_github::events::DeliveryHeaders> {
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"private-github-test-secret")
        .map_err(crate::support::err)?;
    mac.update(body);
    let signature = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(kiln_adapter_github::events::DeliveryHeaders {
        delivery: delivery.into(),
        event: event.into(),
        signature: format!("sha256={signature}"),
    })
}

pub fn retain_trigger_start_gap(
    root: &std::path::Path,
    source_id: &str,
    is_mismatch: bool,
) -> crate::support::TestResult {
    let connection = rusqlite::Connection::open(root.join("state/service.sqlite"))
        .map_err(crate::support::err)?;
    let sources_raw: String = connection
        .query_row(
            "SELECT automation_sources_json FROM service_meta WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(crate::support::err)?;
    let mut sources: serde_json::Value =
        serde_json::from_str(&sources_raw).map_err(crate::support::err)?;
    let source = sources
        .get_mut(source_id)
        .ok_or_else(|| "source missing".to_owned())?;
    *source
        .get_mut("status")
        .ok_or_else(|| "source status missing".to_owned())? = serde_json::json!("reserved");
    *source
        .get_mut("run_id")
        .ok_or_else(|| "source run missing".to_owned())? = serde_json::Value::Null;
    let updated_sources = serde_json::to_string(&sources).map_err(crate::support::err)?;
    connection
        .execute(
            "UPDATE service_meta SET automation_sources_json=?1 WHERE id=1",
            rusqlite::params![updated_sources],
        )
        .map_err(crate::support::err)?;

    let wrong_fingerprint: String = connection
        .query_row(
            "SELECT fingerprint FROM requests WHERE request_id='enroll'",
            [],
            |row| row.get(0),
        )
        .map_err(crate::support::err)?;
    let request_id = format!("automation-{}", blake3::hash(source_id.as_bytes()).to_hex());
    let (kind, current_fp): (String, String) = connection
        .query_row(
            "SELECT kind, fingerprint FROM requests WHERE request_id=?1",
            rusqlite::params![&request_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(crate::support::err)?;
    assert_eq!(kind, "start");
    if is_mismatch {
        assert_ne!(current_fp, wrong_fingerprint);
        connection
            .execute(
                "UPDATE requests SET response_json=NULL, status=503, fingerprint=?1 WHERE request_id=?2",
                rusqlite::params![wrong_fingerprint, request_id],
            )
            .map_err(crate::support::err)?;
    } else {
        connection
            .execute(
                "UPDATE requests SET response_json=NULL, status=503 WHERE request_id=?1",
                rusqlite::params![request_id],
            )
            .map_err(crate::support::err)?;
    }
    Ok(())
}

pub fn approve(
    engine: &mut kiln_web_service::engine::Engine,
    request: Approval<'_>,
) -> crate::support::TestResult<kiln_web_service::engine::ApiResponse> {
    let body = serde_json::to_vec(&serde_json::json!({
        "request_id": request.key,
        "source_commit": request.commit
    }))
    .map_err(crate::support::err)?;
    engine
        .api_as(
            "POST",
            &format!("/api/runs/{}/approve", request.run),
            &body,
            &kiln_web_service::access::Principal {
                id: request.id.into(),
                label: request.id.into(),
                role: request.role,
                agent: None,
            },
        )
        .map_err(crate::support::err)
}

pub fn fork_pull_request(revision: &str) -> crate::support::TestResult<Vec<u8>> {
    let fork = serde_json::json!({
        "id": 99,
        "name": "Fork",
        "full_name": "outside/Fork",
        "owner": {"login": "outside"}
    });
    serde_json::to_vec(&serde_json::json!({
        "action": "synchronize",
        "repository": repository(),
        "number": 7,
        "pull_request": {
            "number": 7,
            "state": "open",
            "author_association": "NONE",
            "head": {"ref": "main", "sha": revision, "repo": fork},
            "base": {"ref": "main", "sha": revision, "repo": repository()}
        }
    }))
    .map_err(crate::support::err)
}

pub fn advance(
    profile: &kiln_web_service::profile::ServiceProfile,
    message: &str,
) -> crate::support::TestResult<String> {
    let project = profile
        .projects
        .first()
        .ok_or_else(|| "project missing".to_owned())?;
    let repo = git2::Repository::open(&project.repository_path).map_err(crate::support::err)?;
    let parent = repo
        .revparse_single("refs/heads/main")
        .map_err(crate::support::err)?
        .peel_to_commit()
        .map_err(crate::support::err)?;
    let signature =
        git2::Signature::now("test", "test@example.invalid").map_err(crate::support::err)?;
    let tree = parent.tree().map_err(crate::support::err)?;
    let commit = repo
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            message,
            &tree,
            &[&parent],
        )
        .map_err(crate::support::err)?;
    Ok(commit.to_string())
}

/// The JSON value at `pointer`, or null when absent.
pub fn at(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
    value
        .pointer(pointer)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

pub fn run_id(
    response: &kiln_web_service::engine::ApiResponse,
) -> crate::support::TestResult<String> {
    let body = crate::support::client::value(response)?;
    at(&body, "/run_id")
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "run_id missing".to_owned())
}
