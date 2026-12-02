//! Pijul working-copy file reading and bounded search.

fn read_checked_bytes(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    components: &[&str],
) -> Result<Vec<u8>, (u16, &'static str)> {
    if !revision.is_empty() {
        return Err((400, "source_revision_unsupported"));
    }
    let output = super::channel::run(policy, super::channel::base_args(policy, "list"))
        .map_err(|_| (503, "source_unavailable"))?;
    let text = std::str::from_utf8(&output.stdout).map_err(|_| (503, "source_unavailable"))?;
    let relative = components.join("/");
    if !text.lines().any(|line| line.trim() == relative) {
        return Err((404, "source_path_missing"));
    }
    let mut path = policy.path.clone();
    for part in components {
        path.push(part);
    }
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| (404, "source_path_missing"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err((404, "source_path_missing"));
    }
    if metadata.len() > super::super::MAX_FILE_BYTES_U64 {
        return Err((413, "source_file_too_large"));
    }
    std::fs::read(&path).map_err(|_| (503, "source_unavailable"))
}

pub(in crate::sources) fn raw_file(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    components: &[&str],
) -> Result<Vec<u8>, String> {
    read_checked_bytes(policy, revision, components).map_err(|(_, code)| code.to_owned())
}

pub(in crate::sources) fn file(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    components: &[&str],
    should_highlight: bool,
) -> Result<crate::engine::ApiResponse, String> {
    let content = match read_checked_bytes(policy, revision, components) {
        Ok(bytes) => bytes,
        Err((status, code)) => return crate::engine::api::error(status, code),
    };
    let relative = components.join("/");
    let is_binary = content.contains(&0) || std::str::from_utf8(&content).is_err();
    let highlighted = should_highlight.then(|| {
        kiln_highlight::highlight(
            kiln_highlight::language_for_path(&relative),
            &content,
            &kiln_highlight::Bounds::DEFAULT,
        )
    });
    let mut response = serde_json::json!({
        "source": policy.id,
        "kind": policy.kind,
        "label": policy.label,
        "channel": policy.channel,
        "revision": serde_json::Value::Null,
        "revision_scope": "working_copy",
        "path": relative,
        "oid": serde_json::Value::Null,
        "bytes": content.len(),
        "binary": is_binary,
    });
    if !is_binary
        && let Ok(text) = std::str::from_utf8(&content)
        && let Some(object) = response.as_object_mut()
    {
        object.insert("text".into(), serde_json::Value::String(text.to_owned()));
    }
    if let Some(object) = response.as_object_mut() {
        object.insert(
            "non_claims".into(),
            serde_json::json!(super::super::NON_CLAIMS),
        );
    }
    super::super::util::respond(response, highlighted)
}

pub(in crate::sources) fn search(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    query_text: &str,
    limit: usize,
    offset: usize,
) -> Result<crate::engine::ApiResponse, String> {
    if !revision.is_empty() {
        return crate::engine::api::error(400, "source_revision_unsupported");
    }
    let Ok(output) = super::channel::run(policy, super::channel::base_args(policy, "list")) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(text) = std::str::from_utf8(&output.stdout) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let needle = query_text.to_lowercase();
    let mut matches = Vec::with_capacity(super::super::MAX_SEARCH_MATCHES);
    for line in text.lines() {
        let path = line.trim();
        let Ok(comps) = super::super::util::components(path) else {
            continue;
        };
        let is_path_match = path.to_lowercase().contains(&needle);
        let snippets = raw_file(policy, revision, &comps)
            .map(|bytes| super::super::util::search_snippets(&bytes, &needle))
            .unwrap_or_default();
        if is_path_match || !snippets.is_empty() {
            matches.push(serde_json::json!({
                "path": path,
                "path_match": is_path_match,
                "snippets": snippets,
            }));
            if matches.len() >= super::super::MAX_SEARCH_MATCHES {
                break;
            }
        }
    }
    if offset > matches.len() {
        return crate::engine::api::error(400, "source_cursor_invalid");
    }
    let end = offset.saturating_add(limit).min(matches.len());
    let next_cursor = (end < matches.len()).then(|| end.to_string());
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "source": policy.id,
            "kind": policy.kind,
            "label": policy.label,
            "channel": policy.channel,
            "revision": serde_json::Value::Null,
            "query": query_text,
            "matches": matches.get(offset..end).unwrap_or_default(),
            "total_matches": matches.len(),
            "truncated": matches.len() >= super::super::MAX_SEARCH_MATCHES,
            "next_cursor": next_cursor,
            "non_claims": super::super::NON_CLAIMS,
        }),
    )
}
