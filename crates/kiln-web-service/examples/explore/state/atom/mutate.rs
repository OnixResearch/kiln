//! Local-only feed subscription add, OPML import, pause, rename, remove, and refresh handlers.

fn extract_candidates(
    path: &str,
    input: &serde_json::Value,
) -> std::result::Result<Vec<(String, Option<String>)>, kiln_web_service::engine::ApiResponse> {
    if path.ends_with("/import") {
        let Some(opml) = input
            .get("opml")
            .and_then(serde_json::Value::as_str)
            .filter(|value| value.len() <= 65536)
        else {
            return Err(crate::app::error(400, "OPML exceeds its example bound"));
        };
        return kiln_web_service::feeds::parse_opml(
            opml.as_bytes(),
            crate::state::atom::MAX_SUBSCRIPTIONS,
        )
        .map_err(|cause| crate::app::error(400, &cause));
    }
    let Some(url) = input.get("url").and_then(serde_json::Value::as_str) else {
        return Err(crate::app::error(400, "A catalog URL is required"));
    };
    Ok(vec![(
        url.into(),
        input
            .get("label")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
    )])
}

fn handle_add_or_import(
    catalog: &mut crate::state::atom::Catalog,
    path: &str,
    input: &serde_json::Value,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    let candidates = match extract_candidates(path, input) {
        Ok(rows) => rows,
        Err(resp) => return Ok(resp),
    };
    let mut prepared: Vec<kiln_web_service::feeds::FeedSubscription> =
        Vec::with_capacity(crate::state::atom::MAX_SUBSCRIPTIONS);
    let mut skipped = 0_usize;
    for (url, title) in candidates {
        let (url, default_title) = match crate::state::atom::catalog_url(&url) {
            Ok(value) => value,
            Err(cause) => return Ok(crate::app::error(422, &cause.to_string())),
        };
        let title = title.as_deref().unwrap_or(default_title);
        if !crate::state::atom::is_valid_label(title) {
            return Ok(crate::app::error(
                400,
                "Feed label must be bounded nonempty text",
            ));
        }
        let row = catalog.subscription(&url, title)?;
        if catalog.subscriptions.contains_key(&row.id)
            || prepared.iter().any(|item| item.id == row.id)
        {
            skipped += 1;
        } else {
            if catalog.subscriptions.len().saturating_add(prepared.len())
                >= crate::state::atom::MAX_SUBSCRIPTIONS
            {
                return Ok(crate::app::error(409, "Offline subscription bound reached"));
            }
            prepared.push(row);
        }
    }
    let added = prepared.len();
    catalog
        .subscriptions
        .extend(prepared.into_iter().map(|row| (row.id.clone(), row)));
    Ok(crate::app::json(
        201,
        serde_json::json!({"added": added, "skipped": skipped, "synthetic": true}),
    ))
}

fn handle_refresh(
    catalog: &mut crate::state::atom::Catalog,
    id: &str,
    row: kiln_web_service::feeds::FeedSubscription,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    if row.url.ends_with("/outage.atom") {
        let mut next = row;
        next.fetched_at_ms = Some(crate::app::now_ms()?);
        next.failures = next.failures.saturating_add(1);
        next.error = Some(
            "Simulated upstream outage; retained entries kept. No network request was sent.".into(),
        );
        catalog.subscriptions.insert(id.into(), next.clone());
        return Ok(crate::app::json(
            502,
            serde_json::json!({"code": "synthetic_feed_outage", "message": next.error, "subscription": next}),
        ));
    }
    let mut next = catalog.subscription(&row.url, &row.label)?;
    next.enabled = row.enabled;
    catalog.subscriptions.insert(id.into(), next.clone());
    Ok(crate::app::json(
        200,
        serde_json::json!({"subscription": next}),
    ))
}

fn handle_item_action(
    catalog: &mut crate::state::atom::Catalog,
    id: &str,
    action: &str,
    input: &serde_json::Value,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    let Some(row) = catalog.subscriptions.get(id).cloned() else {
        return Ok(crate::app::error(404, "Offline subscription not found"));
    };
    match action {
        "remove" => {
            catalog.subscriptions.remove(id);
            Ok(crate::app::json(200, serde_json::json!({"removed": true})))
        }
        "enabled" => {
            let Some(is_enabled) = input.get("enabled").and_then(serde_json::Value::as_bool) else {
                return Ok(crate::app::error(400, "enabled must be a boolean"));
            };
            let mut next = row;
            next.enabled = is_enabled;
            catalog.subscriptions.insert(id.into(), next.clone());
            Ok(crate::app::json(
                200,
                serde_json::json!({"subscription": next}),
            ))
        }
        "label" => {
            let Some(title) = input
                .get("label")
                .and_then(serde_json::Value::as_str)
                .filter(|value| crate::state::atom::is_valid_label(value))
            else {
                return Ok(crate::app::error(
                    400,
                    "Feed label must be bounded nonempty text",
                ));
            };
            let mut next = row;
            next.label = title.into();
            catalog.subscriptions.insert(id.into(), next.clone());
            Ok(crate::app::json(
                200,
                serde_json::json!({"subscription": next}),
            ))
        }
        "refresh" => handle_refresh(catalog, id, row),
        _ => Ok(crate::app::error(404, "Unsupported offline feed action")),
    }
}

pub(crate) fn handle_post(
    catalog: &mut crate::state::atom::Catalog,
    path: &str,
    body: &[u8],
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    let input: serde_json::Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => {
            return Ok(crate::app::error(
                400,
                "Expected a bounded JSON feed command",
            ));
        }
    };
    if path == "/api/feeds" || path == "/api/feeds/import" {
        return handle_add_or_import(catalog, path, &input);
    }
    let Some(rest) = path.strip_prefix("/api/feeds/") else {
        return Ok(crate::app::error(404, "Offline feed route not found"));
    };
    let Some((id, action)) = rest.split_once('/') else {
        return Ok(crate::app::error(404, "Offline feed action not found"));
    };
    handle_item_action(catalog, id, action, &input)
}
