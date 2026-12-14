//! Restricted directory tree listing and entry redaction.

pub(super) fn tree(
    policy: &super::super::model::SourcePolicy,
    repo: &super::super::model::RestrictedSourceRepo<'_>,
    values: &std::collections::BTreeMap<String, String>,
    access: &mut super::super::model::RestrictedSourceAccess<'_>,
) -> Result<crate::engine::ApiResponse, crate::engine::ApiResponse> {
    let revision = values.get("revision").map_or("", String::as_str);
    let path = values.get("path").map_or("", String::as_str);
    let parts = super::super::util::components(path)
        .map_err(|()| super::super::util::public_unavailable())?;
    if kiln_review_core::projection::authority::PathScope::from_path(path, true).is_none() {
        return Err(super::super::util::public_unavailable());
    }
    let pinned_rev = super::check::pin_revision(policy, repo, revision)?;
    let Some((scope, view, partial)) =
        super::gather::admit_best_discovery_view(repo, path.as_bytes(), access)
    else {
        return Err(super::super::util::public_unavailable());
    };
    let (visible_origins, readable_origins) =
        collect_visible_origins(&view, &partial, &scope, access.now_unix_s);
    if !path.is_empty() {
        let prefix = format!("{path}/");
        if !visible_origins
            .iter()
            .any(|entry| entry.starts_with(&prefix))
        {
            return Err(super::super::util::public_unavailable());
        }
    }
    let response = match policy.kind.as_str() {
        "pijul" => super::super::backend::channel::tree_filtered(
            policy,
            pinned_rev,
            &parts,
            Some(&visible_origins),
        ),
        _ => super::super::backend::browse::tree_filtered(
            policy,
            pinned_rev,
            &parts,
            Some(&visible_origins),
        ),
    }
    .map_err(|_| super::super::util::public_unavailable())?;
    if response.status != 200 {
        return Err(super::super::util::public_unavailable());
    }
    let mut body: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|_| super::super::util::public_unavailable())?;
    filter_tree_body(&mut body, &visible_origins, &readable_origins, &view)?;
    crate::engine::api::json_response(200, body)
        .map_err(|_| super::super::util::public_unavailable())
}

fn collect_visible_origins<'a>(
    view: &kiln_review_core::projection::disclosure::AudienceView,
    partial: &'a kiln_review_core::projection::AdmittedPartialView,
    scope: &kiln_review_core::projection::authority::EffectiveSourceScope,
    now_unix_s: u64,
) -> (
    std::collections::BTreeSet<&'a str>,
    std::collections::BTreeSet<&'a str>,
) {
    let mut visible_origins = std::collections::BTreeSet::new();
    let mut readable_origins = std::collections::BTreeSet::new();
    for entry in view
        .entries()
        .iter()
        .filter(|entry| entry.display_path.is_some())
    {
        if let Ok(manifest_entry) = view.resolve(
            partial,
            scope,
            now_unix_s,
            &entry.handle,
            kiln_review_core::projection::authority::SourceViewOperation::Discover,
        ) && let kiln_review_core::projection::EntryOrigin::Native { path, .. } =
            &manifest_entry.origin
        {
            visible_origins.insert(path.as_str());
            if entry.readable {
                readable_origins.insert(path.as_str());
            }
        }
    }
    (visible_origins, readable_origins)
}

fn filter_tree_body(
    body: &mut serde_json::Value,
    visible_origins: &std::collections::BTreeSet<&str>,
    readable_origins: &std::collections::BTreeSet<&str>,
    view: &kiln_review_core::projection::disclosure::AudienceView,
) -> Result<(), crate::engine::ApiResponse> {
    if let Some(entries) = body
        .get_mut("entries")
        .and_then(serde_json::Value::as_array_mut)
    {
        entries.retain(|entry| {
            let Some(entry_path) = entry.get("path").and_then(serde_json::Value::as_str) else {
                return false;
            };
            let entry_kind = entry.get("kind").and_then(serde_json::Value::as_str);
            if entry_kind == Some("directory") {
                let prefix = format!("{entry_path}/");
                visible_origins.iter().any(|p| p.starts_with(&prefix))
            } else {
                visible_origins.contains(entry_path)
            }
        });
        for entry in entries.iter_mut() {
            let is_dir = entry.get("kind").and_then(serde_json::Value::as_str) == Some("directory");
            let is_readable = entry
                .get("path")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|p| readable_origins.contains(p));
            if let Some(obj) = entry.as_object_mut()
                && (is_dir || !is_readable)
            {
                obj.insert("oid".into(), serde_json::Value::Null);
                if !is_dir {
                    obj.insert("bytes".into(), serde_json::Value::Null);
                }
            }
        }
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "view".into(),
            serde_json::to_value(view.presentation())
                .map_err(|_| super::super::util::public_unavailable())?,
        );
    }
    Ok(())
}
