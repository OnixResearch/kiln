//! SourceAuthority single-operation admission, revision pinning, and view construction.

fn source_request(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    operation: kiln_review_core::projection::authority::SourceViewOperation,
    path: kiln_review_core::projection::authority::PathScope,
    payload: &[u8],
) -> kiln_review_core::projection::authority::SourceAuthorityRequest {
    kiln_review_core::projection::authority::SourceAuthorityRequest {
        operation,
        repository: repo.admitted.identity().clone(),
        snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
            revision: repo.facts.exact_revision.clone(),
        },
        view_binding: repo.definition.identity().clone(),
        scope: kiln_review_core::projection::authority::OriginScope::Components { path },
        request_digest: *blake3::hash(payload).as_bytes(),
        attempt: None,
    }
}

fn admit_source_op(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    operation: kiln_review_core::projection::authority::SourceViewOperation,
    path: kiln_review_core::projection::authority::PathScope,
    payload: &[u8],
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Option<(
    kiln_impl_core::authority::AuthoritySessionId,
    kiln_review_core::projection::authority::SourceAuthorityRequest,
    kiln_review_core::projection::authority::EffectiveSourceScope,
)> {
    let req = source_request(repo, operation, path, payload);
    let owned_profile;
    let profile = match &access.profile {
        crate::worker::source_auth::RequestProfile::Static(static_profile) => *static_profile,
        crate::worker::source_auth::RequestProfile::Signer(sign) => {
            owned_profile = sign(&req).ok()?;
            &owned_profile
        }
    };
    let decision = access
        .authority
        .admit(&req, profile, repo.current, access.now_unix_s)
        .ok()?;
    let session = decision.session?;
    let scope = access.authority.effective_scope(session)?.clone();
    kiln_review_core::projection::authority::check_request(
        &scope,
        &req,
        repo.current,
        access.now_unix_s,
    )
    .ok()?;
    Some((session, req, scope))
}

pub(super) fn authorize_source_op(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    operation: kiln_review_core::projection::authority::SourceViewOperation,
    path: kiln_review_core::projection::authority::PathScope,
    payload: &[u8],
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Option<kiln_review_core::projection::authority::EffectiveSourceScope> {
    let (session, req, scope) = admit_source_op(repo, operation, path, payload, access)?;
    let is_revalidated = access
        .authority
        .revalidate(session, &req, repo.current, access.now_unix_s)
        .is_ok();
    access.authority.close(session);
    is_revalidated.then_some(scope)
}

pub(super) fn pin_revision<'a>(
    policy: &super::super::model::SourcePolicy,
    repo: &'a super::super::model::RestrictedSourceRepo<'_>,
    requested: &str,
) -> Result<&'a str, crate::engine::ApiResponse> {
    let exact = repo.facts.exact_revision.native_id.as_str();
    if !requested.is_empty() && requested != exact {
        return Err(super::super::util::public_unavailable());
    }
    if policy.kind == "pijul" {
        if !requested.is_empty()
            || super::super::backend::channel::head(policy).ok().as_deref() != Some(exact)
        {
            return Err(super::super::util::public_unavailable());
        }
        return Ok("");
    }
    Ok(exact)
}

pub(super) fn build_restricted_view(
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    scope: &kiln_review_core::projection::authority::EffectiveSourceScope,
    ceiling: &kiln_review_core::projection::disclosure::ViewCeiling,
    access: &super::super::model::RestrictedSourceAccess<'_>,
) -> Option<(
    kiln_review_core::projection::AdmittedPartialView,
    kiln_review_core::projection::disclosure::AudienceView,
)> {
    let selection =
        kiln_review_core::projection::disclosure::ScopedSelection::for_holder(scope, ceiling);
    let filtered = selection.filter_facts(repo.facts).ok()?;
    let partial =
        kiln_review_core::projection::resolve(repo.definition, repo.admitted, &filtered).ok()?;
    let enumeration = kiln_review_core::projection::disclosure::ScopedEnumeration::new(
        &selection,
        partial.clone(),
    )
    .ok()?;
    let view = kiln_review_core::projection::disclosure::restrict(
        &enumeration,
        scope,
        ceiling,
        access.handle_key,
        access.now_unix_s,
    )
    .ok()?;
    Some((partial, view))
}

fn cursor_tag(
    view: &kiln_review_core::projection::disclosure::AudienceView,
    query_text: &str,
    offset: usize,
) -> blake3::Hash {
    let key_hash = blake3::hash(view.binding().identity().as_str().as_bytes());
    let mut hasher = blake3::Hasher::new_keyed(key_hash.as_bytes());
    hasher.update(super::super::SEARCH_CURSOR_DOMAIN.as_bytes());
    hasher.update(b"\0");
    hasher.update(view.reference().as_bytes());
    hasher.update(b"\0");
    hasher.update(&(query_text.len() as u64).to_le_bytes());
    hasher.update(query_text.as_bytes());
    hasher.update(&(offset as u64).to_le_bytes());
    hasher.finalize()
}

pub(super) fn encode_cursor(
    view: &kiln_review_core::projection::disclosure::AudienceView,
    query_text: &str,
    offset: usize,
) -> Option<String> {
    let pos = u32::try_from(offset).ok()?;
    let tag = cursor_tag(view, query_text, offset);
    let mut out = String::with_capacity(8 + 64);
    for byte in pos.to_be_bytes() {
        out.push_str(&format!("{byte:02x}"));
    }
    out.push_str(tag.to_hex().as_str());
    Some(out)
}

pub(super) fn decode_cursor(
    token: &str,
    view: &kiln_review_core::projection::disclosure::AudienceView,
    query_text: &str,
) -> Option<usize> {
    if token.len() != 8 + 64 {
        return None;
    }
    let raw_pos = u32::from_str_radix(token.get(..8)?, 16).ok()?;
    let pos = usize::try_from(raw_pos).ok()?;
    let tag = blake3::Hash::from_hex(token.get(8..)?).ok()?;
    let expected = cursor_tag(view, query_text, pos);
    (tag == expected).then_some(pos)
}
