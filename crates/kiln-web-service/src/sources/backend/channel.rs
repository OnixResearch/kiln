//! Pijul bounded process execution, head observation, log, and tree listing.

pub(super) struct RunOutput {
    pub(super) stdout: Vec<u8>,
}

pub(super) fn run(
    policy: &super::super::model::SourcePolicy,
    args: Vec<String>,
) -> Result<RunOutput, &'static str> {
    let executable = policy
        .executable
        .as_deref()
        .ok_or("no pijul executable is configured")?;
    super::reject_symlink(&policy.path)?;
    if !policy.path.join(".pijul").is_dir() {
        return Err("source path is not a Pijul repository");
    }
    let limits = bounded_exec_core::ExecutionLimits {
        timeout_ms: super::super::PIJUL_TIMEOUT_MS,
        stdin_max_bytes: 1,
        stdout_max_bytes: super::super::PIJUL_OUTPUT_BYTES,
        stderr_max_bytes: super::super::PIJUL_ERROR_BYTES,
        poll_interval_ms: super::super::PIJUL_POLL_MS,
        teardown_timeout_ms: super::super::PIJUL_TEARDOWN_MS,
    };
    let outcome = bounded_exec_core::OutcomePolicy::new(vec![0], true, true)
        .map_err(|_| "pijul policy invalid")?;
    let request = bounded_exec::RunRequest {
        command: bounded_exec::CommandSpec {
            program: executable.to_owned(),
            args: args.into_iter().map(Into::into).collect(),
            current_dir: std::path::PathBuf::from("/"),
            environment_mode: bounded_exec::EnvironmentMode::Clear,
            environment: Vec::new(),
            input: bounded_exec::Input::Null,
        },
        limits,
        termination_scope: bounded_exec::TerminationScope::ProcessGroup,
        outcome_policy: outcome,
    };
    let output = bounded_exec::run(request).map_err(|_| "pijul execution failed")?;
    if output.exit_code != Some(0) || output.stdout.truncated {
        return Err("pijul read did not complete");
    }
    Ok(RunOutput {
        stdout: output.stdout.bytes,
    })
}

pub(super) fn base_args(policy: &super::super::model::SourcePolicy, command: &str) -> Vec<String> {
    vec![
        command.to_owned(),
        "--repository".to_owned(),
        policy.path.display().to_string(),
        "--no-prompt".to_owned(),
    ]
}

pub(in crate::sources) fn head(
    policy: &super::super::model::SourcePolicy,
) -> Result<String, &'static str> {
    let mut args = base_args(policy, "log");
    args.extend(["--hash-only", "--limit", "1"].map(str::to_owned));
    let output = run(policy, args)?;
    let text = std::str::from_utf8(&output.stdout).map_err(|_| "pijul output is not UTF-8")?;
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .ok_or("pijul channel has no recorded change")
}

pub(in crate::sources) fn log(
    policy: &super::super::model::SourcePolicy,
    limit: usize,
    offset: usize,
) -> Result<crate::engine::ApiResponse, String> {
    let mut args = base_args(policy, "log");
    let limit_text = limit.to_string();
    let offset_text = offset.to_string();
    args.extend(
        [
            "--output-format",
            "json",
            "--limit",
            &limit_text,
            "--offset",
            &offset_text,
        ]
        .map(str::to_owned),
    );
    let Ok(output) = run(policy, args) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(rows) = serde_json::from_slice::<Vec<serde_json::Value>>(&output.stdout) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let mut entries = Vec::with_capacity(limit.min(rows.len()));
    for row in rows.iter().take(limit) {
        entries.push(log_entry_json(row));
    }
    let has_more = rows.len() > entries.len();
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "source": policy.id,
            "kind": policy.kind,
            "label": policy.label,
            "channel": policy.channel,
            "revision_scope": "current_channel_state",
            "entries": entries,
            "next_cursor": if has_more {
                Some(offset.saturating_add(entries.len()).to_string())
            } else {
                None
            },
            "non_claims": super::super::NON_CLAIMS,
        }),
    )
}

fn log_entry_json(row: &serde_json::Value) -> serde_json::Value {
    let id = row
        .get("hash")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let authors = row
        .get("authors")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    serde_json::json!({
        "id": super::super::util::brief(id, super::super::MAX_SUMMARY_CHARS),
        "summary": super::super::util::brief(
            row.get("message").and_then(serde_json::Value::as_str).unwrap_or_default(),
            super::super::MAX_SUMMARY_CHARS,
        ),
        "author": super::super::util::brief(&authors, super::super::MAX_AUTHOR_CHARS),
        "recorded_at_ms": row
            .get("timestamp")
            .and_then(serde_json::Value::as_str)
            .and_then(super::super::util::parse_rfc3339_ms),
    })
}

pub(in crate::sources) fn tree(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    components: &[&str],
) -> Result<crate::engine::ApiResponse, String> {
    tree_filtered(policy, revision, components, None)
}

pub(in crate::sources) fn tree_filtered(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    components: &[&str],
    visible_origins: Option<&std::collections::BTreeSet<&str>>,
) -> Result<crate::engine::ApiResponse, String> {
    if !revision.is_empty() {
        return crate::engine::api::error(400, "source_revision_unsupported");
    }
    let Ok(output) = run(policy, base_args(policy, "list")) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(text) = std::str::from_utf8(&output.stdout) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let prefix = components.join("/");
    let Ok(entries) = collect_tree_entries(text, &prefix, components, visible_origins) else {
        return crate::engine::api::error(503, "source_tree_bound");
    };
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "source": policy.id,
            "kind": policy.kind,
            "label": policy.label,
            "channel": policy.channel,
            "revision": serde_json::Value::Null,
            "revision_scope": "current_channel_state",
            "path": prefix,
            "entries": entries,
            "non_claims": super::super::NON_CLAIMS,
        }),
    )
}

fn collect_tree_entries(
    text: &str,
    prefix: &str,
    components: &[&str],
    visible_origins: Option<&std::collections::BTreeSet<&str>>,
) -> Result<Vec<serde_json::Value>, ()> {
    let mut seen = std::collections::BTreeSet::new();
    let mut entries = Vec::with_capacity(super::super::MAX_TREE_ENTRIES);
    for line in text.lines() {
        let path = line.trim();
        if path.is_empty() || path.len() > super::super::MAX_PATH_BYTES || path.contains('\\') {
            continue;
        }
        if let Some(allowed) = visible_origins
            && !allowed.contains(path)
        {
            continue;
        }
        let parts: Vec<&str> = path.split('/').collect();
        if components.len() >= parts.len()
            || !parts.iter().take(components.len()).eq(components.iter())
        {
            continue;
        }
        let Some(name) = parts.get(components.len()) else {
            continue;
        };
        let is_directory = parts.len() > components.len().saturating_add(1);
        if !seen.insert(((*name).to_owned(), is_directory)) {
            continue;
        }
        if entries.len() >= super::super::MAX_TREE_ENTRIES {
            return Err(());
        }
        entries.push(serde_json::json!({
            "name": name,
            "path": if prefix.is_empty() {
                (*name).to_owned()
            } else {
                format!("{prefix}/{name}")
            },
            "kind": if is_directory { "directory" } else { "file" },
            "mode": null,
            "oid": null,
            "bytes": null,
        }));
    }
    Ok(entries)
}
