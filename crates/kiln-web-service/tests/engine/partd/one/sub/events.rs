pub fn automation(
    root: &std::path::Path,
    projects: &[&str],
) -> crate::support::TestResult<kiln_web_service::automation::AutomationProfile> {
    let secret = super::helpers::write_secret(root)?;
    let triggers: Vec<serde_json::Value> = projects
        .iter()
        .map(|id| {
            serde_json::json!({
                "id": format!("push-{id}"),
                "project_id": id,
                "reference": "refs/heads/main",
                "repository": {
                    "owner": "fixture",
                    "repository": "monorepo",
                    "repository_id": 7,
                    "allow_fork_pull_requests": false
                },
                "secret_file": secret,
                "enabled": true,
                "push": true,
                "pull_request": false,
                "pull_request_base": null
            })
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-automation.v1",
        "max_records": 100,
        "status_limit": 20,
        "max_event_bytes": 65536,
        "max_tick_effects": 2,
        "triggers": triggers,
        "schedules": [],
        "notifications": []
    }))
    .map_err(crate::support::err)
}

pub fn push_event(
    delivery: &str,
    revision: &str,
) -> crate::support::TestResult<(kiln_adapter_github::events::DeliveryHeaders, Vec<u8>)> {
    let body = serde_json::to_vec(&serde_json::json!({
        "repository": {"id": 7, "name": "monorepo", "full_name": "fixture/monorepo", "owner": {"login": "fixture"}},
        "ref": "refs/heads/main",
        "after": revision,
        "deleted": false
    }))
    .map_err(crate::support::err)?;
    let headers = super::helpers::sign_headers(delivery, "push", &body)?;
    Ok((headers, body))
}

/// Commit `files` over `parent`'s tree and move `reference` to the result.
pub fn commit_over(
    repository: &git2::Repository,
    reference: &str,
    parent: &str,
    files: &[(&str, &str)],
) -> crate::support::TestResult<String> {
    let parent_oid = git2::Oid::from_str(parent).map_err(crate::support::err)?;
    let parent_commit = repository
        .find_commit(parent_oid)
        .map_err(crate::support::err)?;
    let mut builder = git2::build::TreeUpdateBuilder::new();
    for (path, content) in files {
        let blob = repository
            .blob(content.as_bytes())
            .map_err(crate::support::err)?;
        builder.upsert(*path, blob, git2::FileMode::Blob);
    }
    let parent_tree = parent_commit.tree().map_err(crate::support::err)?;
    let tree_id = builder
        .create_updated(repository, &parent_tree)
        .map_err(crate::support::err)?;
    let tree = repository.find_tree(tree_id).map_err(crate::support::err)?;
    let signature =
        git2::Signature::now("test", "test@example.invalid").map_err(crate::support::err)?;
    let commit_id = repository
        .commit(
            Some(reference),
            &signature,
            &signature,
            "update",
            &tree,
            &[&parent_commit],
        )
        .map_err(crate::support::err)?;
    Ok(commit_id.to_string())
}

pub fn pull_request_event(
    delivery: &str,
    number: u64,
    head: (&str, &str),
    base: (&str, &str),
) -> crate::support::TestResult<(kiln_adapter_github::events::DeliveryHeaders, Vec<u8>)> {
    let repository = serde_json::json!({
        "id": 7,
        "name": "monorepo",
        "full_name": "fixture/monorepo",
        "owner": {"login": "fixture"}
    });
    let body = serde_json::to_vec(&serde_json::json!({
        "action": "synchronize",
        "repository": repository,
        "number": number,
        "pull_request": {
            "number": number,
            "state": "open",
            "head": {"ref": head.0, "sha": head.1, "repo": repository},
            "base": {"ref": base.0, "sha": base.1, "repo": repository}
        }
    }))
    .map_err(crate::support::err)?;
    let headers = super::helpers::sign_headers(delivery, "pull_request", &body)?;
    Ok((headers, body))
}

pub fn pr_automation_policy(
    root: &std::path::Path,
) -> crate::support::TestResult<kiln_web_service::automation::AutomationProfile> {
    let secret = super::helpers::write_secret(root)?;
    let trigger = |prefix: &str, id: &str, reference: &str, base: &str| {
        serde_json::json!({
            "id": format!("{prefix}-{id}"),
            "project_id": id,
            "reference": reference,
            "repository": {
                "owner": "fixture",
                "repository": "monorepo",
                "repository_id": 7,
                "allow_fork_pull_requests": false
            },
            "secret_file": secret,
            "enabled": true,
            "push": false,
            "pull_request": true,
            "pull_request_base": base
        })
    };
    let triggers: Vec<serde_json::Value> = super::super::helpers::CRATES
        .iter()
        .map(|id| trigger("pr", id, "refs/heads/feature", "main"))
        .chain(
            super::super::helpers::CRATES
                .iter()
                .map(|id| trigger("rel", id, "refs/heads/feature2", "release")),
        )
        .collect();
    serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-automation.v1",
        "max_records": 100,
        "status_limit": 20,
        "max_event_bytes": 65536,
        "max_tick_effects": 2,
        "triggers": triggers,
        "schedules": [],
        "notifications": []
    }))
    .map_err(crate::support::err)
}
