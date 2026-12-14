//! Restricted source search over admitted discovery views.

struct AdmittedView<'a> {
    scope: &'a kiln_review_core::projection::authority::EffectiveSourceScope,
    view: &'a kiln_review_core::projection::disclosure::AudienceView,
    partial: &'a kiln_review_core::projection::AdmittedPartialView,
    now_unix_s: u64,
}

struct SearchEnv<'a, 'repo> {
    policy: &'a super::super::model::SourcePolicy,
    pinned_rev: &'a str,
    needle: &'a str,
    now_unix_s: u64,
    ceiling: &'a kiln_review_core::projection::disclosure::ViewCeiling,
    scope: &'a kiln_review_core::projection::authority::EffectiveSourceScope,
    view: &'a kiln_review_core::projection::disclosure::AudienceView,
    partial: &'a kiln_review_core::projection::AdmittedPartialView,
    repository: Option<&'repo git2::Repository>,
    tree: Option<&'a git2::Tree<'repo>>,
}

struct SearchPage<'a> {
    pinned_rev: &'a str,
    query_text: &'a str,
    view: &'a kiln_review_core::projection::disclosure::AudienceView,
    all_matches: &'a [serde_json::Value],
    limit: usize,
    offset: usize,
}

pub(super) fn search(
    policy: &super::super::model::SourcePolicy,
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    values: &std::collections::BTreeMap<String, String>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    let query_text = values.get("q").map_or("", String::as_str);
    if query_text.trim().is_empty()
        || query_text.len() > super::super::MAX_SEARCH_QUERY_BYTES
        || query_text.chars().any(char::is_control)
    {
        return Err(super::super::util::public_unavailable());
    }
    let limit = super::super::util::parse_bounded_usize(
        values.get("limit").map(String::as_str),
        super::super::DEFAULT_SEARCH_LIMIT,
        1,
        super::super::MAX_SEARCH_LIMIT,
    )
    .map_err(|()| super::super::util::public_unavailable())?;
    let revision = values.get("revision").map_or("", String::as_str);
    let pinned_rev = super::check::pin_revision(policy, repo, revision)?;
    let Some((scope, view, partial)) =
        super::gather::admit_best_discovery_view(repo, query_text.as_bytes(), access)
    else {
        return Err(super::super::util::public_unavailable());
    };
    if view.check_current(&scope, access.now_unix_s).is_err() {
        return Err(super::super::util::public_unavailable());
    }
    let offset = match values.get("cursor") {
        None => 0,
        Some(token) => super::check::decode_cursor(token, &view, query_text)
            .ok_or_else(super::super::util::public_unavailable)?,
    };
    let admitted = AdmittedView {
        scope: &scope,
        view: &view,
        partial: &partial,
        now_unix_s: access.now_unix_s,
    };
    let all_matches = collect_matches(policy, repo, pinned_rev, query_text, &admitted)?;
    let page = SearchPage {
        pinned_rev,
        query_text,
        view: &view,
        all_matches: &all_matches,
        limit,
        offset,
    };
    build_search_response(policy, &page)
}

fn collect_matches(
    policy: &super::super::model::SourcePolicy,
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    pinned_rev: &str,
    query_text: &str,
    admitted: &AdmittedView<'_>,
) -> Result<Vec<serde_json::Value>, crate::engine::ApiResponse> {
    let ceiling =
        kiln_review_core::projection::disclosure::ViewCeiling::from_definition(repo.definition);
    let needle = query_text.to_lowercase();
    let repository = if policy.kind == "pijul" {
        None
    } else {
        Some(
            super::super::backend::store::open(policy)
                .map_err(|_| super::super::util::public_unavailable())?,
        )
    };
    let tree = match &repository {
        Some(git_repo) => {
            let commit_obj = super::super::backend::store::commit(git_repo, pinned_rev)
                .map_err(|_| super::super::util::public_unavailable())?;
            Some(
                super::super::backend::store::tree(git_repo, &commit_obj)
                    .map_err(|_| super::super::util::public_unavailable())?,
            )
        }
        None => None,
    };
    let env = SearchEnv {
        policy,
        pinned_rev,
        needle: &needle,
        now_unix_s: admitted.now_unix_s,
        ceiling: &ceiling,
        scope: admitted.scope,
        view: admitted.view,
        partial: admitted.partial,
        repository: repository.as_ref(),
        tree: tree.as_ref(),
    };
    let mut all_matches = Vec::with_capacity(super::super::MAX_SEARCH_MATCHES);
    for visible in admitted.view.entries() {
        if let Some(matched) = evaluate_entry(&env, visible) {
            all_matches.push(matched);
            if all_matches.len() >= super::super::MAX_SEARCH_MATCHES {
                break;
            }
        }
    }
    Ok(all_matches)
}

fn evaluate_entry(
    env: &SearchEnv<'_, '_>,
    visible: &kiln_review_core::projection::disclosure::VisibleEntry,
) -> Option<serde_json::Value> {
    let display_path = visible.display_path.as_deref()?;
    let manifest_entry = env
        .view
        .resolve(
            env.partial,
            env.scope,
            env.now_unix_s,
            &visible.handle,
            kiln_review_core::projection::authority::SourceViewOperation::Discover,
        )
        .ok()?;
    let kiln_review_core::projection::EntryOrigin::Native { path: origin, .. } =
        &manifest_entry.origin
    else {
        return None;
    };
    let is_path_match = display_path.to_lowercase().contains(env.needle);
    let read_op = kiln_review_core::projection::authority::SourceViewOperation::ReadContent;
    let can_read = visible.readable
        && env.ceiling.allows(read_op, origin)
        && env.scope.permits(read_op, origin)
        && env
            .view
            .resolve(
                env.partial,
                env.scope,
                env.now_unix_s,
                &visible.handle,
                read_op,
            )
            .is_ok();
    let snippets = if can_read {
        read_entry_snippets(env, origin)
    } else {
        Vec::new()
    };
    if !is_path_match && snippets.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "handle": visible.handle,
        "path": display_path,
        "readable": can_read,
        "path_match": is_path_match,
        "snippets": snippets,
    }))
}

fn read_entry_snippets(env: &SearchEnv<'_, '_>, origin: &str) -> Vec<serde_json::Value> {
    let bytes_opt = match (env.repository, env.tree) {
        (Some(git_repo), Some(git_tree)) => {
            super::super::backend::store::read_blob_bytes(git_repo, git_tree, origin).ok()
        }
        _ => super::super::util::components(origin)
            .ok()
            .and_then(|parts| {
                super::super::backend::workcopy::raw_file(env.policy, env.pinned_rev, &parts).ok()
            }),
    };
    bytes_opt
        .map(|bytes| super::super::util::search_snippets(&bytes, env.needle))
        .unwrap_or_default()
}

fn build_search_response(
    policy: &super::super::model::SourcePolicy,
    page_spec: &SearchPage<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    if page_spec.offset > page_spec.all_matches.len() {
        return Err(super::super::util::public_unavailable());
    }
    let end = page_spec
        .offset
        .saturating_add(page_spec.limit)
        .min(page_spec.all_matches.len());
    let page = page_spec
        .all_matches
        .get(page_spec.offset..end)
        .unwrap_or_default()
        .to_vec();
    let next_cursor = (end < page_spec.all_matches.len())
        .then(|| super::check::encode_cursor(page_spec.view, page_spec.query_text, end))
        .flatten();
    let exact_rev = if policy.kind == "pijul" {
        serde_json::Value::Null
    } else {
        serde_json::Value::String(page_spec.pinned_rev.to_owned())
    };
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "source": policy.id,
            "kind": policy.kind,
            "label": policy.label,
            "revision": exact_rev,
            "query": page_spec.query_text,
            "matches": page,
            "total_matches": page_spec.all_matches.len(),
            "truncated": page_spec.all_matches.len() >= super::super::MAX_SEARCH_MATCHES,
            "next_cursor": next_cursor,
            "view": page_spec.view.presentation(),
            "non_claims": super::super::NON_CLAIMS,
        }),
    )
    .map_err(|_| super::super::util::public_unavailable())
}
