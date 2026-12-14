//! Restricted file and download resolution through opaque handles or scoped paths.

pub(super) fn read_file(
    call: &super::LeafCall<'_, '_>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    let revision = call.values.get("revision").map_or("", String::as_str);
    let pinned_rev = super::check::pin_revision(call.policy, call.repo, revision)?;
    let (resolved_path, _) = resolve_origin(call.repo, call.values, access)?;
    let comps = super::super::util::components(&resolved_path)
        .map_err(|()| super::super::util::public_unavailable())?;
    let resp = match call.policy.kind.as_str() {
        "pijul" => super::super::backend::workcopy::file(
            call.policy,
            pinned_rev,
            &comps,
            call.should_highlight,
        ),
        _ => super::super::backend::browse::file(
            call.policy,
            pinned_rev,
            &comps,
            call.should_highlight,
        ),
    }
    .map_err(|_| super::super::util::public_unavailable())?;
    if resp.status != 200 {
        return Err(super::super::util::public_unavailable());
    }
    Ok(resp)
}

pub(super) fn download(
    policy: &super::super::model::SourcePolicy,
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    values: &std::collections::BTreeMap<String, String>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    let revision = values.get("revision").map_or("", String::as_str);
    let pinned_rev = super::check::pin_revision(policy, repo, revision)?;
    let (resolved_path, display_name) = resolve_origin(repo, values, access)?;
    let comps = super::super::util::components(&resolved_path)
        .map_err(|()| super::super::util::public_unavailable())?;
    let bytes = match policy.kind.as_str() {
        "pijul" => super::super::backend::workcopy::raw_file(policy, pinned_rev, &comps),
        _ => super::super::backend::store::raw_file(policy, pinned_rev, &comps),
    }
    .map_err(|_| super::super::util::public_unavailable())?;
    Ok(super::super::util::raw_download_response(
        &display_name,
        bytes,
    ))
}

fn resolve_origin(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    values: &std::collections::BTreeMap<String, String>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<(String, String), crate::engine::ApiResponse> {
    let ceiling =
        kiln_review_core::projection::disclosure::ViewCeiling::from_definition(repo.definition);
    if let Some(handle_hex) = values.get("handle") {
        resolve_by_handle(repo, handle_hex, &ceiling, access)
    } else {
        let path = values.get("path").map_or("", String::as_str);
        resolve_by_path(repo, path, &ceiling, access)
    }
}

fn resolve_by_handle(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    handle_hex: &str,
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<(String, String), crate::engine::ApiResponse> {
    let Some(handle) = kiln_review_core::projection::disclosure::OpaqueHandle::from_hex(handle_hex)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let Some((disc_scope, view, trusted)) =
        super::gather::admit_best_discovery_view(repo, handle_hex.as_bytes(), access)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let Ok(entry) = view.resolve(
        &trusted,
        &disc_scope,
        access.now_unix_s,
        &handle,
        kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
    ) else {
        return Err(super::super::util::public_unavailable());
    };
    let display_name = view
        .entries()
        .iter()
        .find(|candidate| candidate.handle == handle)
        .and_then(|candidate| candidate.display_path.as_deref())
        .unwrap_or(entry.destination.as_str())
        .to_owned();
    let kiln_review_core::projection::EntryOrigin::Native {
        path: target_origin,
        ..
    } = &entry.origin
    else {
        return Err(super::super::util::public_unavailable());
    };
    let resolved_path = verify_readable_origin(repo, target_origin, ceiling, access)?;
    Ok((resolved_path, display_name))
}

fn verify_readable_origin(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    target_origin: &str,
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<String, crate::engine::ApiResponse> {
    let read_op = kiln_review_core::projection::authority::SourceViewOperation::ReadContent;
    if !ceiling.allows(read_op, target_origin) {
        return Err(super::super::util::public_unavailable());
    }
    let Some(exact_scope) =
        kiln_review_core::projection::authority::PathScope::from_path(target_origin, false)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let Some(read_scope) = super::check::authorize_source_op(
        repo,
        read_op,
        exact_scope,
        target_origin.as_bytes(),
        access,
    ) else {
        return Err(super::super::util::public_unavailable());
    };
    let Some((partial, read_view)) =
        super::check::build_restricted_view(repo, &read_scope, ceiling, access)
    else {
        return Err(super::super::util::public_unavailable());
    };
    for candidate in read_view.entries().iter().filter(|entry| entry.readable) {
        if let Ok(resolved) = read_view.resolve(
            &partial,
            &read_scope,
            access.now_unix_s,
            &candidate.handle,
            read_op,
        ) && let kiln_review_core::projection::EntryOrigin::Native { path, .. } =
            &resolved.origin
            && path == target_origin
        {
            return Ok(path.clone());
        }
    }
    Err(super::super::util::public_unavailable())
}

fn resolve_by_path(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    path: &str,
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<(String, String), crate::engine::ApiResponse> {
    if super::super::util::components(path).is_err() || path.is_empty() {
        return Err(super::super::util::public_unavailable());
    }
    let Some(exact_scope) =
        kiln_review_core::projection::authority::PathScope::from_path(path, false)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let discover_op = kiln_review_core::projection::authority::SourceViewOperation::Discover;
    let read_op = kiln_review_core::projection::authority::SourceViewOperation::ReadContent;
    if !ceiling.allows(discover_op, path) || !ceiling.allows(read_op, path) {
        return Err(super::super::util::public_unavailable());
    }
    let Some(disc_scope) = super::check::authorize_source_op(
        repo,
        discover_op,
        exact_scope.clone(),
        path.as_bytes(),
        access,
    ) else {
        return Err(super::super::util::public_unavailable());
    };
    let Some(read_scope) =
        super::check::authorize_source_op(repo, read_op, exact_scope, path.as_bytes(), access)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let Ok(joined) = kiln_review_core::projection::authority::EffectiveSourceScope::join(&[
        disc_scope, read_scope,
    ]) else {
        return Err(super::super::util::public_unavailable());
    };
    let Some((partial, view)) = super::check::build_restricted_view(repo, &joined, ceiling, access)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let Ok(kiln_review_core::projection::disclosure::OriginLookup::Entries(entries)) =
        view.lookup_origin(repo.definition, &joined, access.now_unix_s, path)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let Some(entry) = entries.into_iter().find(|candidate| candidate.readable) else {
        return Err(super::super::util::public_unavailable());
    };
    let display_name = entry
        .display_path
        .clone()
        .unwrap_or_else(|| path.to_owned());
    let Ok(manifest_entry) =
        view.resolve(&partial, &joined, access.now_unix_s, &entry.handle, read_op)
    else {
        return Err(super::super::util::public_unavailable());
    };
    match &manifest_entry.origin {
        kiln_review_core::projection::EntryOrigin::Native { path, .. } => {
            Ok((path.clone(), display_name))
        }
        kiln_review_core::projection::EntryOrigin::Generated { .. } => {
            Err(super::super::util::public_unavailable())
        }
    }
}
