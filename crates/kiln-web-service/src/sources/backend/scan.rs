//! Git and Jujutsu bounded repository search.

pub(in crate::sources) fn search(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    query_text: &str,
    limit: usize,
    offset: usize,
) -> Result<crate::engine::ApiResponse, String> {
    let Ok(repository) = super::store::open(policy) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(commit_obj) = super::store::commit(&repository, revision) else {
        return super::store::commit_error(revision);
    };
    let Ok(tree_obj) = super::store::tree(&repository, &commit_obj) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let needle = query_text.to_lowercase();
    let paths = collect_blob_paths(&tree_obj);
    let mut matches = Vec::with_capacity(super::super::MAX_SEARCH_MATCHES);
    for path in paths {
        let is_path_match = path.to_lowercase().contains(&needle);
        let snippets = super::store::read_blob_bytes(&repository, &tree_obj, &path)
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
            "revision": commit_obj.id().to_string(),
            "query": query_text,
            "matches": matches.get(offset..end).unwrap_or_default(),
            "total_matches": matches.len(),
            "truncated": matches.len() >= super::super::MAX_SEARCH_MATCHES,
            "next_cursor": next_cursor,
            "non_claims": super::super::NON_CLAIMS,
        }),
    )
}

fn collect_blob_paths(tree_obj: &git2::Tree<'_>) -> Vec<String> {
    let mut paths = Vec::with_capacity(super::super::MAX_TREE_ENTRIES);
    tree_obj
        .walk(git2::TreeWalkMode::PreOrder, |root, entry| {
            if paths.len() >= super::super::MAX_TREE_WALK_PATHS {
                return git2::TreeWalkResult::Abort;
            }
            if entry.kind() == Some(git2::ObjectType::Blob)
                && entry.filemode() != 0o120000
                && let Ok(name) = entry.name()
            {
                paths.push(format!("{root}{name}"));
            }
            if paths.len() >= super::super::MAX_TREE_WALK_PATHS {
                return git2::TreeWalkResult::Abort;
            }
            git2::TreeWalkResult::Ok
        })
        .ok();
    paths.sort();
    paths
}
