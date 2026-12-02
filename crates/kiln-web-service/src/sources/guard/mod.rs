//! Capability-restricted projection source browsing (`SourceAuthority` + `AudienceView`).

mod check;
mod content;
mod gather;
mod listing;
mod query;
mod views;

pub(super) struct LeafCall<'a, 'r> {
    pub(super) policy: &'a super::model::SourcePolicy,
    pub(super) repo: &'a super::model::RestrictedSourceRepo<'r>,
    pub(super) values: &'a std::collections::BTreeMap<String, String>,
    pub(super) should_highlight: bool,
}

pub(super) fn read_restricted(
    profile: Option<&super::model::Profile>,
    request: &super::util::Request<'_>,
    access: &mut super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    if request.role == crate::engine::Role::Worker {
        return Err(error_response(403, "worker_scope"));
    }
    if request.method != "GET" {
        return Err(error_response(405, "sources_read_only"));
    }
    if !request.body.is_empty() {
        return Err(error_response(400, "unexpected_body"));
    }
    let (path, values) = super::util::parse_query_map(request.target)
        .map_err(|()| error_response(400, "query_invalid"))?;
    if path == "/api/sources" {
        if !values.is_empty() {
            return Err(error_response(400, "query_invalid"));
        }
        return Ok(views::inventory(profile, access));
    }
    if path == "/api/sources/lookup" {
        return handle_lookup(profile, &values, access);
    }
    route_restricted_leaf(profile, path, &values, access)
}

fn error_response(status: u16, code: &str) -> crate::engine::ApiResponse {
    crate::engine::api::error(status, code).unwrap_or_else(|_| super::util::public_unavailable())
}

fn handle_lookup(
    profile: Option<&super::model::Profile>,
    values: &std::collections::BTreeMap<String, String>,
    access: &mut super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    if values.keys().any(|key| key != "revision") {
        return Err(error_response(400, "query_invalid"));
    }
    let revision = values.get("revision").map_or("", String::as_str);
    if !super::util::is_revision(revision) {
        return Err(error_response(400, "source_revision_invalid"));
    }
    Ok(views::lookup(profile, revision, access))
}

fn route_restricted_leaf(
    profile: Option<&super::model::Profile>,
    path: &str,
    values: &std::collections::BTreeMap<String, String>,
    access: &mut super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    let Some(rest) = path.strip_prefix("/api/sources/") else {
        return Err(super::util::public_unavailable());
    };
    let Some((id, leaf)) = rest.split_once('/') else {
        return Err(super::util::public_unavailable());
    };
    validate_leaf_query(leaf, values)?;
    let should_highlight =
        super::util::parse_highlight(values).map_err(|()| error_response(400, "query_invalid"))?;
    let Some(profile) = profile else {
        return Err(super::util::public_unavailable());
    };
    let Some(policy) = profile.sources.iter().find(|row| row.id == id) else {
        return Err(super::util::public_unavailable());
    };
    let Some(repo) = access.repos.iter().find(|row| row.policy_id == id) else {
        return Err(super::util::public_unavailable());
    };
    let call = LeafCall {
        policy,
        repo,
        values,
        should_highlight,
    };
    dispatch_leaf(leaf, &call, access)
}

fn validate_leaf_query(
    leaf: &str,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<(), crate::engine::ApiResponse> {
    let allowed: &[&str] = match leaf {
        "log" => &["limit", "cursor"],
        "tree" => &["revision", "path"],
        "file" => &["revision", "path", "handle", "highlight"],
        "diff" => &["revision", "highlight"],
        "search" => &["q", "revision", "cursor", "limit"],
        "download" => &["revision", "path", "handle"],
        _ => return Err(super::util::public_unavailable()),
    };
    if values.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(error_response(400, "query_invalid"));
    }
    if (leaf == "file" || leaf == "download")
        && values.contains_key("handle")
        && values.contains_key("path")
    {
        return Err(error_response(400, "query_invalid"));
    }
    Ok(())
}

fn dispatch_leaf(
    leaf: &str,
    call: &LeafCall<'_, '_>,
    access: &mut super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    match leaf {
        "log" => views::log(call.policy, call.repo, call.values, access),
        "tree" => listing::tree(call.policy, call.repo, call.values, access),
        "diff" => views::diff(call, access),
        "search" => query::search(call.policy, call.repo, call.values, access),
        "download" => content::download(call.policy, call.repo, call.values, access),
        _ => content::read_file(call, access),
    }
}
