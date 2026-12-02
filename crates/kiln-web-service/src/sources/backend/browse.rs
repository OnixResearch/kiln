//! Git and Jujutsu tree listing and file rendering.

struct FileRender<'a> {
    revision: &'a str,
    path: &'a str,
    oid: &'a str,
    content: &'a [u8],
    should_highlight: bool,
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
    let Ok(repository) = super::store::open(policy) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let Ok(commit_obj) = super::store::commit(&repository, revision) else {
        return super::store::commit_error(revision);
    };
    let Ok(root_tree) = super::store::tree(&repository, &commit_obj) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let target_tree = match walk_subdir(&repository, root_tree, components) {
        Ok(tree_obj) => tree_obj,
        Err((status, code)) => return crate::engine::api::error(status, code),
    };
    if visible_origins.is_none() && target_tree.len() > super::super::MAX_TREE_ENTRIES {
        return crate::engine::api::error(503, "source_tree_bound");
    }
    let entries = match collect_tree_entries(&repository, &target_tree, components, visible_origins)
    {
        Ok(entries) => entries,
        Err((status, code)) => return crate::engine::api::error(status, code),
    };
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "source": policy.id,
            "kind": policy.kind,
            "label": policy.label,
            "revision": commit_obj.id().to_string(),
            "revision_scope": "revision",
            "path": components.join("/"),
            "entries": entries,
            "non_claims": super::super::NON_CLAIMS,
        }),
    )
}

fn walk_subdir<'repo>(
    repository: &'repo git2::Repository,
    mut current: git2::Tree<'repo>,
    components: &[&str],
) -> Result<git2::Tree<'repo>, (u16, &'static str)> {
    for part in components {
        let next = match current.get_name(part) {
            Some(entry) if entry.kind() == Some(git2::ObjectType::Tree) => entry.id(),
            _ => return Err((404, "source_path_missing")),
        };
        current = repository
            .find_tree(next)
            .map_err(|_| (503, "source_unavailable"))?;
    }
    Ok(current)
}

fn collect_tree_entries(
    repository: &git2::Repository,
    target_tree: &git2::Tree<'_>,
    components: &[&str],
    visible_origins: Option<&std::collections::BTreeSet<&str>>,
) -> Result<Vec<serde_json::Value>, (u16, &'static str)> {
    let mut entries = Vec::with_capacity(target_tree.len().min(super::super::MAX_TREE_ENTRIES));
    for entry in target_tree.iter() {
        let name = entry.name().map_err(|_| (503, "source_unavailable"))?;
        let entry_path = if components.is_empty() {
            name.to_owned()
        } else {
            format!("{}/{}", components.join("/"), name)
        };
        let kind = match entry.kind() {
            Some(git2::ObjectType::Blob) if entry.filemode() == 0o120000 => "symlink",
            Some(git2::ObjectType::Blob) => "file",
            Some(git2::ObjectType::Tree) => "directory",
            _ => "submodule",
        };
        if let Some(allowed) = visible_origins
            && !is_entry_visible(allowed, kind, &entry_path)
        {
            continue;
        }
        if entries.len() >= super::super::MAX_TREE_ENTRIES {
            return Err((503, "source_tree_bound"));
        }
        let bytes = if kind == "file" {
            repository
                .find_blob(entry.id())
                .map(|blob| blob.size())
                .unwrap_or(0)
        } else {
            0
        };
        entries.push(serde_json::json!({
            "name": name,
            "path": entry_path,
            "kind": kind,
            "mode": format!("{:o}", entry.filemode()),
            "oid": entry.id().to_string(),
            "bytes": bytes,
        }));
    }
    Ok(entries)
}

fn is_entry_visible(
    allowed: &std::collections::BTreeSet<&str>,
    kind: &str,
    entry_path: &str,
) -> bool {
    if kind == "directory" {
        let prefix = format!("{entry_path}/");
        allowed.iter().any(|path| path.starts_with(&prefix))
    } else {
        allowed.contains(entry_path)
    }
}

pub(in crate::sources) fn file(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    components: &[&str],
    should_highlight: bool,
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
    let path = components.join("/");
    let Ok(entry) = tree_obj.get_path(std::path::Path::new(&path)) else {
        return crate::engine::api::error(404, "source_path_missing");
    };
    if entry.kind() != Some(git2::ObjectType::Blob) || entry.filemode() == 0o120000 {
        return crate::engine::api::error(404, "source_path_missing");
    }
    let Ok((size, kind)) = repository.odb().and_then(|odb| odb.read_header(entry.id())) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    if kind != git2::ObjectType::Blob {
        return crate::engine::api::error(404, "source_path_missing");
    }
    if size > super::super::MAX_FILE_BYTES {
        return crate::engine::api::error(413, "source_file_too_large");
    }
    let Ok(blob) = repository.find_blob(entry.id()) else {
        return crate::engine::api::error(503, "source_unavailable");
    };
    let revision_text = commit_obj.id().to_string();
    let oid_text = entry.id().to_string();
    let render = FileRender {
        revision: &revision_text,
        path: &path,
        oid: &oid_text,
        content: blob.content(),
        should_highlight,
    };
    render_file_response(policy, &render)
}

fn render_file_response(
    policy: &super::super::model::SourcePolicy,
    render: &FileRender<'_>,
) -> Result<crate::engine::ApiResponse, String> {
    let is_binary = render.content.contains(&0) || std::str::from_utf8(render.content).is_err();
    let mut response = serde_json::json!({
        "source": policy.id,
        "kind": policy.kind,
        "label": policy.label,
        "revision": render.revision,
        "revision_scope": "revision",
        "path": render.path,
        "oid": render.oid,
        "bytes": render.content.len(),
        "binary": is_binary,
    });
    if !is_binary
        && let Ok(text) = std::str::from_utf8(render.content)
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
    super::super::util::respond(
        response,
        render.should_highlight.then(|| {
            kiln_highlight::highlight(
                kiln_highlight::language_for_path(render.path),
                render.content,
                &kiln_highlight::Bounds::DEFAULT,
            )
        }),
    )
}
