//! Restricted inventory, lookup, log, and diff handlers.

pub(super) fn inventory(
    profile: Option<&super::super::model::Profile>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> crate::engine::ApiResponse {
    let Some(profile) = profile else {
        return crate::engine::api::json_response(
            200,
            serde_json::json!({"configured":false,"sources":[],"non_claims":super::super::NON_CLAIMS}),
        )
        .unwrap_or_else(|_| super::super::util::public_unavailable());
    };
    let mut sources = Vec::with_capacity(profile.sources.len());
    for policy in &profile.sources {
        let Some(repo) = access.repos.iter().find(|row| row.policy_id == policy.id) else {
            continue;
        };
        let Some((_, view, _)) =
            super::gather::admit_best_discovery_view(repo, b"inventory", access)
        else {
            continue;
        };
        sources.push(inventory_entry(policy, repo, &view));
    }
    crate::engine::api::json_response(
        200,
        serde_json::json!({"configured":true,"sources":sources,"non_claims":super::super::NON_CLAIMS}),
    )
    .unwrap_or_else(|_| super::super::util::public_unavailable())
}

fn inventory_entry(
    policy: &super::super::model::SourcePolicy,
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    view: &kiln_review_core::projection::disclosure::AudienceView,
) -> serde_json::Value {
    let exact = repo.facts.exact_revision.native_id.as_str();
    let (is_available, head_value, reason) = if policy.kind == "pijul" {
        match super::super::backend::channel::head(policy) {
            Ok(head) if head == exact => (true, Some(exact), None),
            Ok(_) => (false, None, Some("pinned revision unavailable")),
            Err(reason) => (false, None, Some(reason)),
        }
    } else {
        match super::super::backend::store::open(policy).and_then(|repository| {
            super::super::backend::store::commit(&repository, exact).map(|_| ())
        }) {
            Ok(()) => (true, Some(exact), None),
            Err(reason) => (false, None, Some(reason)),
        }
    };
    serde_json::json!({
        "id": policy.id,
        "label": policy.label,
        "kind": policy.kind,
        "channel": policy.channel,
        "status": if is_available { "available" } else { "unavailable" },
        "head": head_value,
        "revision_scope": if policy.kind == "pijul" { "current_channel_state" } else { "revision" },
        "reason": reason,
        "view": view.presentation(),
    })
}

pub(super) fn lookup(
    profile: Option<&super::super::model::Profile>,
    revision: &str,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> crate::engine::ApiResponse {
    let Some(profile) = profile else {
        return crate::engine::api::json_response(
            200,
            serde_json::json!({"revision":revision,"matches":[],"non_claims":super::super::NON_CLAIMS}),
        )
        .unwrap_or_else(|_| super::super::util::public_unavailable());
    };
    let Ok(oid) = git2::Oid::from_str(revision) else {
        return super::super::util::public_unavailable();
    };
    let mut matches = Vec::with_capacity(profile.sources.len());
    for policy in &profile.sources {
        if policy.kind == "pijul" {
            continue;
        }
        let Some(repo) = access.repos.iter().find(|row| row.policy_id == policy.id) else {
            continue;
        };
        if repo_contains_revision(policy, repo, oid, revision, access) {
            matches.push(serde_json::json!({
                "id": policy.id,
                "label": policy.label,
                "kind": policy.kind,
            }));
        }
    }
    crate::engine::api::json_response(
        200,
        serde_json::json!({"revision":revision,"matches":matches,"non_claims":super::super::NON_CLAIMS}),
    )
    .unwrap_or_else(|_| super::super::util::public_unavailable())
}

fn repo_contains_revision(
    policy: &super::super::model::SourcePolicy,
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    oid: git2::Oid,
    revision: &str,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> bool {
    let ceiling =
        kiln_review_core::projection::disclosure::ViewCeiling::from_definition(repo.definition);
    let read_history = kiln_review_core::projection::authority::SourceViewOperation::ReadHistory;
    if !ceiling.operations().contains(&read_history) {
        return false;
    }
    let root = kiln_review_core::projection::authority::PathScope::root();
    let Some(scope) = super::check::authorize_source_op(
        repo,
        read_history,
        root.clone(),
        revision.as_bytes(),
        access,
    ) else {
        return false;
    };
    if !scope.permits_scope(read_history, &root) {
        return false;
    }
    let Ok(repository) = super::super::backend::store::open(policy) else {
        return false;
    };
    let Ok(exact_oid) = git2::Oid::from_str(repo.facts.exact_revision.native_id.as_str()) else {
        return false;
    };
    oid == exact_oid
        || repository
            .graph_descendant_of(exact_oid, oid)
            .unwrap_or(false)
}

pub(super) fn log(
    policy: &super::super::model::SourcePolicy,
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    values: &std::collections::BTreeMap<String, String>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    let ceiling =
        kiln_review_core::projection::disclosure::ViewCeiling::from_definition(repo.definition);
    let read_history = kiln_review_core::projection::authority::SourceViewOperation::ReadHistory;
    if !ceiling.operations().contains(&read_history) {
        return Err(super::super::util::public_unavailable());
    }
    let root = kiln_review_core::projection::authority::PathScope::root();
    let Some(scope) =
        super::check::authorize_source_op(repo, read_history, root.clone(), b"log", access)
    else {
        return Err(super::super::util::public_unavailable());
    };
    if !scope.permits_scope(read_history, &root) {
        return Err(super::super::util::public_unavailable());
    }
    let limit = super::super::util::parse_bounded_usize(
        values.get("limit").map(String::as_str),
        super::super::DEFAULT_LOG_LIMIT,
        1,
        super::super::MAX_LOG_LIMIT,
    )
    .map_err(|()| super::super::util::public_unavailable())?;
    let offset = super::super::util::parse_bounded_usize(
        values.get("cursor").map(String::as_str),
        0,
        0,
        super::super::MAX_LOG_OFFSET,
    )
    .map_err(|()| super::super::util::public_unavailable())?;
    let exact = repo.facts.exact_revision.native_id.as_str();
    let resp = if policy.kind == "pijul" {
        if super::super::backend::channel::head(policy).ok().as_deref() != Some(exact) {
            return Err(super::super::util::public_unavailable());
        }
        super::super::backend::channel::log(policy, limit, offset)
    } else {
        super::super::backend::history::log_at(policy, Some(exact), limit, offset)
    }
    .map_err(|_| super::super::util::public_unavailable())?;
    if resp.status != 200 {
        return Err(super::super::util::public_unavailable());
    }
    Ok(resp)
}

pub(super) fn diff(
    call: &super::LeafCall<'_, '_>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    if call.policy.kind == "pijul" {
        return Err(super::super::util::public_unavailable());
    }
    let ceiling = kiln_review_core::projection::disclosure::ViewCeiling::from_definition(
        call.repo.definition,
    );
    let read_history = kiln_review_core::projection::authority::SourceViewOperation::ReadHistory;
    if !ceiling.operations().contains(&read_history)
        || !kiln_review_core::projection::disclosure::permits_unfiltered_history(
            call.repo.definition,
        )
    {
        return Err(super::super::util::public_unavailable());
    }
    let revision = call.values.get("revision").map_or("", String::as_str);
    let pinned_rev = super::check::pin_revision(call.policy, call.repo, revision)?;
    let root = kiln_review_core::projection::authority::PathScope::root();
    let Some(scope) = super::check::authorize_source_op(
        call.repo,
        read_history,
        root.clone(),
        pinned_rev.as_bytes(),
        access,
    ) else {
        return Err(super::super::util::public_unavailable());
    };
    // Only full-ceiling + root ReadHistory scopes may read whole-commit diffs
    // without leaking hidden paths.
    if !scope.permits_scope(read_history, &root) {
        return Err(super::super::util::public_unavailable());
    }
    let resp = super::super::backend::history::diff(call.policy, pinned_rev, call.should_highlight)
        .map_err(|_| super::super::util::public_unavailable())?;
    if resp.status != 200 {
        return Err(super::super::util::public_unavailable());
    }
    Ok(resp)
}
