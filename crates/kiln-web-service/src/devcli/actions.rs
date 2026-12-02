//! Submit, review-submit, and run control (watch/logs/retry/cancel) handlers.

pub(super) fn first_option<'a>(
    options: &'a std::collections::BTreeMap<&str, Vec<String>>,
    key: &str,
) -> Option<&'a str> {
    options
        .get(key)
        .and_then(|values| values.first())
        .map(String::as_str)
}

pub(super) fn required_option<'a>(
    options: &'a std::collections::BTreeMap<&str, Vec<String>>,
    key: &str,
) -> Result<&'a str, String> {
    first_option(options, key).ok_or_else(|| format!("developer required option {key} missing"))
}

pub(super) fn output_mode<'a>(
    options: &'a std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<&'a str, String> {
    let output = first_option(options, "--output").unwrap_or("json");
    if !matches!(output, "json" | "text") {
        return Err("developer --output must be json or text".into());
    }
    Ok(output)
}

pub(super) fn run_review_submit(
    client: &super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let body = super::ops::intake::review_submit_body(options)?;
    super::transport::print_json(&client.request(
        reqwest::Method::POST,
        "/api/code-review/commands",
        Some(&body),
    )?)?;
    Ok(0)
}

pub(super) fn run_submit(
    client: &super::transport::Client,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let project = required_option(options, "--project")?;
    let request = required_option(options, "--request-id")?;
    let reference = required_option(options, "--reference")?;
    let revision = required_option(options, "--revision")?;
    if !crate::profile::identifier(project)
        || !crate::profile::identifier(request)
        || !crate::snapshot::hex(revision, 20)
    {
        return Err("developer submit identity invalid".into());
    }
    let mut body = serde_json::json!({
        "project_id": project,
        "request_id": request,
        "reference": reference,
        "source_revision": revision,
    });
    if let Some(repository) = first_option(options, "--dirty-repository") {
        let target = DirtyTarget {
            repository,
            project,
            reference,
            revision,
        };
        let manifest_id = upload_snapshot_record(client, &target, options)?;
        body.as_object_mut()
            .ok_or("developer submit body invalid")?
            .insert("snapshot_id".into(), serde_json::json!(manifest_id));
    } else if options.contains_key("--include") || options.contains_key("--delete") {
        return Err("developer dirty selection requires --dirty-repository".into());
    }
    super::transport::print_json(&client.request(
        reqwest::Method::POST,
        "/api/runs",
        Some(&body),
    )?)?;
    Ok(0)
}

struct DirtyTarget<'a> {
    repository: &'a str,
    project: &'a str,
    reference: &'a str,
    revision: &'a str,
}

fn upload_snapshot_record(
    client: &super::transport::Client,
    target: &DirtyTarget<'_>,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<String, String> {
    let repo_path = super::config::absolute(std::path::Path::new(target.repository), &client.env)?;
    let selected_root =
        git2::Repository::open(&repo_path).map_err(|_| "developer dirty repository unavailable")?;
    let selected_root = selected_root
        .workdir()
        .ok_or("developer dirty worktree required")?;
    if client.profile.token_file.starts_with(selected_root) {
        return Err("developer credential must be outside dirty worktree".into());
    }
    let empty = Vec::new();
    let manifest = crate::snapshot::capture(crate::snapshot::CaptureRequest {
        repository_path: &repo_path,
        project_id: target.project.into(),
        reference: target.reference.into(),
        base_revision: target.revision.into(),
        includes: options.get("--include").unwrap_or(&empty),
        deletes: options.get("--delete").unwrap_or(&empty),
    })?;
    let encoded =
        serde_json::to_value(&manifest).map_err(|_| "developer snapshot encoding failed")?;
    let record = client.request(reqwest::Method::POST, "/api/snapshots", Some(&encoded))?;
    let record: crate::snapshot::SnapshotRecord =
        serde_json::from_value(record).map_err(|_| "developer snapshot response invalid")?;
    if record.manifest != manifest
        || record.provenance.manifest_id != manifest.identity()?
        || record.provenance.base_revision != target.revision
        || !crate::snapshot::hex(&record.provenance.synthetic_revision, 20)
    {
        return Err("developer snapshot response identity mismatch".into());
    }
    Ok(record.provenance.manifest_id)
}

pub(super) fn run_run_control(
    client: &super::transport::Client,
    command: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let run = required_option(options, "--run")?;
    if !crate::profile::identifier(run) {
        return Err("developer run identity invalid".into());
    }
    match command {
        "watch" => client.watch(run),
        "logs" => client.logs(run, options.contains_key("--follow")),
        "retry" => run_retry(client, run, options),
        "cancel" => run_cancel(client, run, options),
        _ => Err("developer command invalid".into()),
    }
}

fn run_retry(
    client: &super::transport::Client,
    run: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let request = required_option(options, "--request-id")?;
    if !crate::profile::identifier(request) {
        return Err("developer request identity invalid".into());
    }
    super::transport::print_json(&client.request(
        reqwest::Method::POST,
        &format!("/api/runs/{run}/rerun"),
        Some(&serde_json::json!({"request_id": request, "mode": "exact"})),
    )?)?;
    Ok(0)
}

fn run_cancel(
    client: &super::transport::Client,
    run: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<i32, String> {
    let request = required_option(options, "--request-id")?;
    if !crate::profile::identifier(request) {
        return Err("developer request identity invalid".into());
    }
    let current = client.run(run)?;
    let body = if super::transport::text(&current, "phase")? == "queued" {
        serde_json::json!({"request_id": request, "action": "cancel"})
    } else {
        if current
            .get("execution")
            .is_none_or(serde_json::Value::is_null)
        {
            return Err("developer run has no cancellable execution".into());
        }
        serde_json::json!({
            "request_id": request,
            "action": "cancel",
            "attempt_id": current.get("attempt_id").ok_or("developer attempt missing")?,
            "expected_revision": super::transport::number(&current, "revision")?,
            "expected_sequence": super::transport::number(&current, "sequence")?,
            "execution": current.get("execution").ok_or("developer execution missing")?,
        })
    };
    super::transport::print_json(&client.request(
        reqwest::Method::POST,
        &format!("/api/runs/{run}/control"),
        Some(&body),
    )?)?;
    Ok(0)
}
