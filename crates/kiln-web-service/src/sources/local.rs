//! Local unrestricted source browsing endpoints.

pub(super) fn read(
    profile: Option<&super::model::Profile>,
    request: &super::util::Request<'_>,
) -> Result<crate::engine::ApiResponse, String> {
    if request.role == crate::engine::Role::Worker {
        return crate::engine::api::error(403, "worker_scope");
    }
    if request.method != "GET" {
        return crate::engine::api::error(405, "sources_read_only");
    }
    if !request.body.is_empty() {
        return crate::engine::api::error(400, "unexpected_body");
    }
    let Ok((path, values)) = super::util::parse_query_map(request.target) else {
        return crate::engine::api::error(400, "query_invalid");
    };
    if path == "/api/sources" {
        if !values.is_empty() {
            return crate::engine::api::error(400, "query_invalid");
        }
        return inventory(profile);
    }
    if path == "/api/sources/lookup" {
        return handle_lookup(profile, &values);
    }
    route_repository_leaf(profile, path, &values)
}

fn handle_lookup(
    profile: Option<&super::model::Profile>,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<crate::engine::ApiResponse, String> {
    if values.keys().any(|key| key != "revision") {
        return crate::engine::api::error(400, "query_invalid");
    }
    let revision = values.get("revision").map_or("", String::as_str);
    if !super::util::is_revision(revision) {
        return crate::engine::api::error(400, "source_revision_invalid");
    }
    lookup(profile, revision)
}

fn route_repository_leaf(
    profile: Option<&super::model::Profile>,
    path: &str,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<crate::engine::ApiResponse, String> {
    let Some(rest) = path.strip_prefix("/api/sources/") else {
        return crate::engine::api::error(404, "route_missing");
    };
    let Some((id, leaf)) = rest.split_once('/') else {
        return crate::engine::api::error(404, "route_missing");
    };
    let allowed: &[&str] = match leaf {
        "log" => &["limit", "cursor"],
        "tree" => &["revision", "path"],
        "file" => &["revision", "path", "highlight"],
        "diff" => &["revision", "highlight"],
        "search" => &["q", "revision", "cursor", "limit"],
        "download" => &["revision", "path"],
        _ => return crate::engine::api::error(404, "route_missing"),
    };
    if values.keys().any(|key| !allowed.contains(&key.as_str())) {
        return crate::engine::api::error(400, "query_invalid");
    }
    // r[impl kiln.highlight.api]
    let Ok(should_highlight) = super::util::parse_highlight(values) else {
        return crate::engine::api::error(400, "query_invalid");
    };
    let Some(profile) = profile else {
        return crate::engine::api::error(404, "source_missing");
    };
    let Some(policy) = profile.sources.iter().find(|row| row.id == id) else {
        return crate::engine::api::error(404, "source_missing");
    };
    match leaf {
        "log" => log(policy, values),
        "tree" => tree(policy, values),
        "diff" => diff(policy, values, should_highlight),
        "search" => search(policy, values),
        "download" => download(policy, values),
        _ => file(policy, values, should_highlight),
    }
}

/// Report which admitted sources actually contain one exact commit.
///
/// This is how a recorded patch commit is linked to a readable diff; a
/// source that lacks the object is reported by omission, never guessed.
fn lookup(
    profile: Option<&super::model::Profile>,
    revision: &str,
) -> Result<crate::engine::ApiResponse, String> {
    let Some(profile) = profile else {
        return crate::engine::api::json_response(
            200,
            serde_json::json!({"revision":revision,"matches":[],"non_claims":super::NON_CLAIMS}),
        );
    };
    let oid = git2::Oid::from_str(revision).map_err(|_| "revision is not an object id")?;
    let mut matches = Vec::with_capacity(profile.sources.len());
    for policy in &profile.sources {
        if policy.kind == "pijul" {
            continue;
        }
        let Ok(repository) = super::backend::store::open(policy) else {
            continue;
        };
        if repository.find_commit(oid).is_ok() {
            matches.push(serde_json::json!({
                "id": policy.id,
                "label": policy.label,
                "kind": policy.kind,
            }));
        }
    }
    crate::engine::api::json_response(
        200,
        serde_json::json!({"revision":revision,"matches":matches,"non_claims":super::NON_CLAIMS}),
    )
}

fn inventory(
    profile: Option<&super::model::Profile>,
) -> Result<crate::engine::ApiResponse, String> {
    let Some(profile) = profile else {
        return crate::engine::api::json_response(
            200,
            serde_json::json!({"configured":false,"sources":[],"non_claims":super::NON_CLAIMS}),
        );
    };
    let sources = profile
        .sources
        .iter()
        .map(|policy| {
            let observed = super::backend::observe(policy);
            serde_json::json!({
                "id": policy.id,
                "label": policy.label,
                "kind": policy.kind,
                "channel": policy.channel,
                "status": if observed.head.is_some() { "available" } else { "unavailable" },
                "head": observed.head,
                "revision_scope": observed.scope,
                "reason": observed.reason,
            })
        })
        .collect::<Vec<_>>();
    crate::engine::api::json_response(
        200,
        serde_json::json!({"configured":true,"sources":sources,"non_claims":super::NON_CLAIMS}),
    )
}

fn log(
    policy: &super::model::SourcePolicy,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<crate::engine::ApiResponse, String> {
    let Ok(limit) = super::util::parse_bounded_usize(
        values.get("limit").map(String::as_str),
        super::DEFAULT_LOG_LIMIT,
        1,
        super::MAX_LOG_LIMIT,
    ) else {
        return crate::engine::api::error(400, "source_limit_invalid");
    };
    let Ok(offset) = super::util::parse_bounded_usize(
        values.get("cursor").map(String::as_str),
        0,
        0,
        super::MAX_LOG_OFFSET,
    ) else {
        return crate::engine::api::error(400, "source_cursor_invalid");
    };
    match policy.kind.as_str() {
        "pijul" => super::backend::channel::log(policy, limit, offset),
        _ => super::backend::history::log(policy, limit, offset),
    }
}

fn tree(
    policy: &super::model::SourcePolicy,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<crate::engine::ApiResponse, String> {
    let revision = values.get("revision").map_or("", String::as_str);
    let path = values.get("path").map_or("", String::as_str);
    let Ok(parts) = super::util::components(path) else {
        return crate::engine::api::error(400, "source_path_invalid");
    };
    match policy.kind.as_str() {
        "pijul" => super::backend::channel::tree_filtered(policy, revision, &parts, None),
        _ => super::backend::browse::tree_filtered(policy, revision, &parts, None),
    }
}

fn diff(
    policy: &super::model::SourcePolicy,
    values: &std::collections::BTreeMap<String, String>,
    should_highlight: bool,
) -> Result<crate::engine::ApiResponse, String> {
    let revision = values.get("revision").map_or("", String::as_str);
    match policy.kind.as_str() {
        "pijul" => crate::engine::api::error(400, "source_diff_unsupported"),
        _ => super::backend::history::diff(policy, revision, should_highlight),
    }
}

fn file(
    policy: &super::model::SourcePolicy,
    values: &std::collections::BTreeMap<String, String>,
    should_highlight: bool,
) -> Result<crate::engine::ApiResponse, String> {
    let revision = values.get("revision").map_or("", String::as_str);
    let path = values.get("path").map_or("", String::as_str);
    let Ok(parts) = super::util::components(path) else {
        return crate::engine::api::error(400, "source_path_invalid");
    };
    if parts.is_empty() {
        return crate::engine::api::error(400, "source_path_invalid");
    }
    match policy.kind.as_str() {
        "pijul" => super::backend::workcopy::file(policy, revision, &parts, should_highlight),
        _ => super::backend::browse::file(policy, revision, &parts, should_highlight),
    }
}

fn download(
    policy: &super::model::SourcePolicy,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<crate::engine::ApiResponse, String> {
    let revision = values.get("revision").map_or("", String::as_str);
    let path = values.get("path").map_or("", String::as_str);
    let Ok(parts) = super::util::components(path) else {
        return crate::engine::api::error(400, "source_path_invalid");
    };
    if parts.is_empty() {
        return crate::engine::api::error(400, "source_path_invalid");
    }
    let bytes = match policy.kind.as_str() {
        "pijul" => super::backend::workcopy::raw_file(policy, revision, &parts)?,
        _ => super::backend::store::raw_file(policy, revision, &parts)?,
    };
    Ok(super::util::raw_download_response(path, bytes))
}

fn search(
    policy: &super::model::SourcePolicy,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<crate::engine::ApiResponse, String> {
    let query_text = values.get("q").map_or("", String::as_str);
    if query_text.trim().is_empty()
        || query_text.len() > super::MAX_SEARCH_QUERY_BYTES
        || query_text.chars().any(char::is_control)
    {
        return crate::engine::api::error(400, "source_search_invalid");
    }
    let Ok(limit) = super::util::parse_bounded_usize(
        values.get("limit").map(String::as_str),
        super::DEFAULT_SEARCH_LIMIT,
        1,
        super::MAX_SEARCH_LIMIT,
    ) else {
        return crate::engine::api::error(400, "source_limit_invalid");
    };
    let Ok(offset) = super::util::parse_bounded_usize(
        values.get("cursor").map(String::as_str),
        0,
        0,
        super::MAX_SEARCH_MATCHES,
    ) else {
        return crate::engine::api::error(400, "source_cursor_invalid");
    };
    let revision = values.get("revision").map_or("", String::as_str);
    match policy.kind.as_str() {
        "pijul" => super::backend::workcopy::search(policy, revision, query_text, limit, offset),
        _ => super::backend::scan::search(policy, revision, query_text, limit, offset),
    }
}
