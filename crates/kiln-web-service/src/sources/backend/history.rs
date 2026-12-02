//! Git and Jujutsu commit log and patch diff readers.

pub(in crate::sources) fn log(
    policy: &super::super::model::SourcePolicy,
    limit: usize,
    offset: usize,
) -> Result<crate::engine::ApiResponse, String> {
    log_at(policy, None, limit, offset)
}

pub(in crate::sources) fn log_at(
    policy: &super::super::model::SourcePolicy,
    revision: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<crate::engine::ApiResponse, String> {
    let Ok(repository) = super::store::open(policy) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(head_oid) = resolve_log_head(&repository, revision) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(mut walk) = repository.revwalk() else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    if walk.push(head_oid).is_err() {
        return crate::engine::api::error(503, "source_unavailable");
    }
    let Ok((entries, total, has_more)) = collect_log_entries(&repository, walk, limit, offset)
    else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let next = offset.saturating_add(entries.len());
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "source": policy.id,
            "kind": policy.kind,
            "label": policy.label,
            "head": head_oid.to_string(),
            "revision_scope": "revision",
            "entries": entries,
            "next_cursor": if has_more { Some(next.to_string()) } else { None },
            "observed_revisions": total,
            "non_claims": super::super::NON_CLAIMS,
        }),
    )
}

fn resolve_log_head(
    repository: &git2::Repository,
    revision: Option<&str>,
) -> Result<git2::Oid, &'static str> {
    match revision {
        Some(rev) => super::store::commit(repository, rev).map(|commit| commit.id()),
        None => super::store::head(repository),
    }
}

fn collect_log_entries(
    repository: &git2::Repository,
    walk: git2::Revwalk<'_>,
    limit: usize,
    offset: usize,
) -> Result<(Vec<serde_json::Value>, usize, bool), ()> {
    let mut entries = Vec::with_capacity(limit.saturating_add(1));
    let mut total = 0usize;
    for (index, oid_result) in walk.enumerate() {
        let oid = oid_result.map_err(|_| ())?;
        total = index.saturating_add(1);
        if index < offset {
            continue;
        }
        if entries.len() > limit {
            break;
        }
        let commit_obj = super::store::bounded_commit(repository, oid).map_err(|_| ())?;
        entries.push(commit_entry_json(oid, &commit_obj));
    }
    let has_more = entries.len() > limit;
    entries.truncate(limit);
    Ok((entries, total, has_more))
}

fn commit_entry_json(oid: git2::Oid, commit_obj: &git2::Commit<'_>) -> serde_json::Value {
    let author = commit_obj.author();
    serde_json::json!({
        "id": oid.to_string(),
        "summary": super::super::util::brief(
            commit_obj.summary().unwrap_or(None).unwrap_or(""),
            super::super::MAX_SUMMARY_CHARS,
        ),
        "author": super::super::util::brief(
            &format!(
                "{} <{}>",
                author.name().unwrap_or(""),
                author.email().unwrap_or("")
            ),
            super::super::MAX_AUTHOR_CHARS,
        ),
        "recorded_at_ms": commit_obj.time().seconds().saturating_mul(1000),
        "parents": commit_obj.parent_ids().map(|id| id.to_string()).collect::<Vec<_>>(),
    })
}

pub(in crate::sources) fn diff(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    should_highlight: bool,
) -> Result<crate::engine::ApiResponse, String> {
    let Ok(repository) = super::store::open(policy) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(commit_obj) = super::store::commit(&repository, revision) else {
        return super::store::commit_error(revision);
    };
    let Ok(head_tree) = super::store::tree(&repository, &commit_obj) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let parent = commit_obj
        .parent(0)
        .ok()
        .map(|parent_commit| parent_commit.id().to_string());
    let parent_tree = match commit_obj.parent(0) {
        Ok(parent_commit) => match super::store::tree(&repository, &parent_commit) {
            Ok(tree_obj) => Some(tree_obj),
            Err(_) => return crate::engine::api::error(503, "source_unavailable"),
        },
        Err(_) => None,
    };
    let Ok((stats, text, is_truncated)) =
        render_diff_patch(&repository, parent_tree.as_ref(), &head_tree)
    else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let highlighted = should_highlight
        .then(|| kiln_highlight::highlight_diff(&text, &kiln_highlight::Bounds::DEFAULT));
    super::super::util::respond(
        serde_json::json!({
            "source": policy.id,
            "kind": policy.kind,
            "label": policy.label,
            "revision": commit_obj.id().to_string(),
            "parent": parent,
            "revision_scope": "revision",
            "files_changed": stats.files_changed(),
            "insertions": stats.insertions(),
            "deletions": stats.deletions(),
            "truncated": is_truncated,
            "diff": text,
            "non_claims": super::super::NON_CLAIMS,
        }),
        highlighted,
    )
}

fn render_diff_patch(
    repository: &git2::Repository,
    parent_tree: Option<&git2::Tree<'_>>,
    head_tree: &git2::Tree<'_>,
) -> Result<(git2::DiffStats, String, bool), ()> {
    let mut options = git2::DiffOptions::new();
    options.context_lines(3).interhunk_lines(0);
    let diff_obj = repository
        .diff_tree_to_tree(parent_tree, Some(head_tree), Some(&mut options))
        .map_err(|_| ())?;
    let stats = diff_obj.stats().map_err(|_| ())?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut is_truncated = false;
    let printed = diff_obj.print(git2::DiffFormat::Patch, |_, _, line| {
        let line_bytes = match line.origin() {
            '+' | '-' | ' ' => {
                let mut bytes = Vec::with_capacity(line.content().len() + 1);
                bytes.push(line.origin() as u8);
                bytes.extend_from_slice(line.content());
                bytes
            }
            _ => line.content().to_vec(),
        };
        if buffer.len().saturating_add(line_bytes.len()) > super::super::MAX_DIFF_BYTES {
            is_truncated = true;
            return false;
        }
        buffer.extend_from_slice(&line_bytes);
        true
    });
    // Stopping at the byte cap surfaces as a print error; that partial result is
    // the reported truncation, not a read failure.
    if printed.is_err() && !is_truncated {
        return Err(());
    }
    let text = String::from_utf8_lossy(&buffer).into_owned();
    Ok((stats, text, is_truncated))
}
