//! Read-only feed publication (Atom/RSS/OPML) and subscription listing endpoints.

const MAX_RUN_PAGES: usize = 32;
const MAX_RETAINED_RUNS: usize = 512;

fn parse_run_row(row: &serde_json::Value) -> crate::app::Result<kiln_web_service::feeds::FeedRun> {
    let text = |key: &str| -> crate::app::Result<String> {
        Ok(row
            .get(key)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("Feed run lacks {key}"))?
            .into())
    };
    let project_id = text("project_id")?;
    Ok(kiln_web_service::feeds::FeedRun {
        id: text("id")?,
        project_label: format!("{project_id} · simulated"),
        project_id,
        ordinal: row
            .get("ordinal")
            .and_then(serde_json::Value::as_u64)
            .ok_or("Feed run ordinal absent")?,
        updated_ms: row
            .get("completed_at_ms")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| row.get("started_at_ms").and_then(serde_json::Value::as_u64))
            .or_else(|| row.get("created_at_ms").and_then(serde_json::Value::as_u64))
            .ok_or("Feed run timestamp absent")?,
        outcome: text("outcome")?,
        revision: text("source_revision")?,
    })
}

fn retained_runs(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::app::Result<Vec<kiln_web_service::feeds::FeedRun>> {
    let mut runs = Vec::with_capacity(MAX_RETAINED_RUNS);
    let mut cursor = String::new();
    for _ in 0..MAX_RUN_PAGES {
        if runs.len() >= MAX_RETAINED_RUNS {
            break;
        }
        let target = if cursor.is_empty() {
            "/api/runs".into()
        } else {
            format!("/api/runs?cursor={cursor}")
        };
        let page = crate::app::accepted(engine.api(
            "GET",
            &target,
            &[],
            kiln_web_service::engine::Role::Operator,
        )?)?;
        let rows = page
            .get("runs")
            .ok_or("Retained run list absent")?
            .as_array()
            .ok_or("Retained feed runs unavailable")?;
        let remaining = MAX_RETAINED_RUNS.saturating_sub(runs.len());
        let batch = rows
            .iter()
            .take(remaining)
            .map(parse_run_row)
            .collect::<crate::app::Result<Vec<_>>>()?;
        runs.extend(batch);
        if runs.len() >= MAX_RETAINED_RUNS {
            break;
        }
        match page
            .get("next_cursor")
            .ok_or("Run cursor field absent")?
            .as_str()
        {
            Some(next) if next != cursor => cursor = next.into(),
            Some(_) => return Err("Feed run cursor repeated".into()),
            None => break,
        }
    }
    Ok(runs)
}

fn handle_published_documents(
    catalog: &crate::state::atom::Catalog,
    url: &reqwest::Url,
    key: &str,
    feed_path: &str,
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    let has_token = url
        .query_pairs()
        .any(|(name, value)| name == "token" && value == crate::state::atom::READ_TOKEN);
    if !has_token {
        return Ok(crate::app::error(
            403,
            "The local example feed URL requires its synthetic read-only token",
        ));
    }
    let path = url.path();
    let title = "Synthetic retained Kiln runs";
    let atom_url = format!(
        "{}{feed_path}?token={}",
        catalog.origin,
        crate::state::atom::READ_TOKEN
    );
    if path == "/feeds.opml" {
        return Ok(crate::app::bytes(
            "text/x-opml; charset=utf-8",
            kiln_web_service::feeds::render_opml(title, &[(title, atom_url.as_str())]).as_bytes(),
        ));
    }
    let mut runs = retained_runs(engine)?;
    if path == format!("{feed_path}.rss") || path == "/feeds.rss" {
        let items = kiln_web_service::feeds::repository_items(&catalog.origin, &mut runs, 100);
        return Ok(crate::app::bytes(
            "application/rss+xml; charset=utf-8",
            kiln_web_service::feeds::render_rss(
                title,
                &atom_url,
                "Synthetic observations, not executed CI",
                &items,
            )
            .as_bytes(),
        ));
    }
    if path != feed_path && path != "/feeds.xml" {
        return Ok(crate::app::error(404, "Local repository feed not found"));
    }
    Ok(crate::app::bytes(
        "application/atom+xml; charset=utf-8",
        kiln_web_service::feeds::repository_atom(
            &kiln_web_service::feeds::RepositoryAtom {
                origin: &catalog.origin,
                repository_key: key,
                title,
                token: crate::state::atom::READ_TOKEN,
            },
            &mut runs,
            100,
        )
        .as_bytes(),
    ))
}

fn matching_subscriptions<'a>(
    catalog: &'a crate::state::atom::Catalog,
    url: &reqwest::Url,
) -> Vec<&'a kiln_web_service::feeds::FeedSubscription> {
    let needle = url
        .query_pairs()
        .find(|(k, _)| k == "q")
        .map(|(_, value)| value.to_lowercase())
        .unwrap_or_else(String::new);
    catalog
        .subscriptions
        .values()
        .filter(|row| {
            let entry_text: String = row
                .entries
                .iter()
                .map(|entry| format!("{} {}", entry.title, entry.summary.as_deref().unwrap_or("")))
                .collect();
            format!("{} {} {entry_text}", row.label, row.url)
                .to_lowercase()
                .contains(&needle)
        })
        .collect()
}

fn handle_subscription_index(
    catalog: &crate::state::atom::Catalog,
    url: &reqwest::Url,
    key: &str,
    feed_path: &str,
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    let subscriptions = matching_subscriptions(catalog, url);
    let runs = retained_runs(engine)?;
    let atom_url = format!(
        "{}{feed_path}?token={}",
        catalog.origin,
        crate::state::atom::READ_TOKEN
    );
    let rss_url = format!(
        "{}{feed_path}.rss?token={}",
        catalog.origin,
        crate::state::atom::READ_TOKEN
    );
    let opml_url = format!(
        "{}/feeds.opml?token={}",
        catalog.origin,
        crate::state::atom::READ_TOKEN
    );
    Ok(crate::app::json(
        200,
        serde_json::json!({
            "configured": true,
            "synthetic": true,
            "bounds": {
                "max_subscriptions": crate::state::atom::MAX_SUBSCRIPTIONS,
                "max_entries_per_feed": crate::state::atom::MAX_ENTRIES,
                "max_feed_bytes": 65536,
                "max_import_bytes": 65536,
                "refresh_interval_ms": 0
            },
            "subscriptions": subscriptions,
            "summary": {
                "total": catalog.subscriptions.len(),
                "paused": catalog.subscriptions.values().filter(|row| !row.enabled).count(),
                "failing": catalog.subscriptions.values().filter(|row| row.error.is_some()).count(),
                "pending": catalog.subscriptions.values().filter(|row| row.fetched_at_ms.is_none()).count()
            },
            "publication": {
                "repositories": [{
                    "key": key,
                    "label": "Synthetic CI workspace",
                    "runs": runs.len(),
                    "url": atom_url,
                    "subscribe_url": atom_url,
                    "rss_subscribe_url": rss_url
                }],
                "opml_subscribe_url": opml_url
            }
        }),
    ))
}

pub(crate) fn handle_get(
    catalog: &crate::state::atom::Catalog,
    url: &reqwest::Url,
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    let path = url.path();
    let key = blake3::hash(b"synthetic-retained-ci-feed")
        .to_hex()
        .to_string();
    let feed_path = format!("/feeds/{key}.xml");
    if path.starts_with("/feeds/") || matches!(path, "/feeds.xml" | "/feeds.rss" | "/feeds.opml") {
        return handle_published_documents(catalog, url, &key, &feed_path, engine);
    }
    if path == "/api/feeds/export" {
        let rows: Vec<_> = catalog
            .subscriptions
            .values()
            .map(|row| (row.label.as_str(), row.url.as_str()))
            .collect();
        let mut response = crate::app::bytes(
            "text/x-opml; charset=utf-8",
            kiln_web_service::feeds::render_opml("Synthetic offline subscriptions", &rows)
                .as_bytes(),
        );
        response.download_name = Some("kiln-example-feeds.opml".into());
        return Ok(response);
    }
    if path == "/api/feeds" {
        return handle_subscription_index(catalog, url, &key, &feed_path, engine);
    }
    Ok(crate::app::error(405, "Unsupported offline feed operation"))
}
