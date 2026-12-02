pub struct SubscriptionInfo {
    pub id: String,
    pub last_success: serde_json::Value,
}

pub fn add_and_verify_subscription(
    env: &super::a::FeedEnv,
) -> crate::support::TestResult<SubscriptionInfo> {
    let added = env
        .client
        .post(format!("{}/api/feeds", env.profile.origin))
        .bearer_auth(&env.operator)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({
            "url": env.feed_url,
            "label": "External repository"
        }))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(added.status(), 201);
    let feeds = env
        .client
        .get(format!("{}/api/feeds", env.profile.origin))
        .bearer_auth(&env.operator)
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(feeds.status(), 200);
    let feeds: serde_json::Value = feeds.json().map_err(crate::support::err)?;
    assert_eq!(
        feeds.pointer("/bounds/max_import_bytes"),
        Some(&serde_json::Value::from(
            env.profile.bounds.max_request_bytes.saturating_sub(512) / 2
        ))
    );
    let subscriptions = feeds
        .get("subscriptions")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "fixture subscriptions missing".to_owned())?;
    assert_eq!(subscriptions.len(), 1);
    let first = subscriptions
        .first()
        .ok_or_else(|| "fixture subscription missing".to_owned())?;
    assert_eq!(
        first
            .get("entries")
            .and_then(|value| value.get(0))
            .and_then(|value| value.get("title")),
        Some(&serde_json::Value::String("External release".into()))
    );
    let id = first
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "fixture subscription id missing".to_owned())?
        .to_owned();
    let last_success = first
        .get("last_success_ms")
        .cloned()
        .ok_or_else(|| "fixture last success missing".to_owned())?;
    Ok(SubscriptionInfo { id, last_success })
}

pub fn verify_search(env: &super::a::FeedEnv) -> crate::support::TestResult {
    // r[verify kiln.web.feeds.ui.scenario.search]
    let searched = env
        .client
        .get(format!("{}/api/feeds?q=release", env.profile.origin))
        .bearer_auth(&env.operator)
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(searched.status(), 200);
    let searched: serde_json::Value = searched.json().map_err(crate::support::err)?;
    assert_eq!(
        searched
            .get("subscriptions")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        searched
            .pointer("/subscriptions/0/entries/0/title")
            .and_then(serde_json::Value::as_str),
        Some("External release")
    );
    let no_match = env
        .client
        .get(format!("{}/api/feeds?q=missing", env.profile.origin))
        .bearer_auth(&env.operator)
        .send()
        .map_err(crate::support::err)?;
    let no_match: serde_json::Value = no_match.json().map_err(crate::support::err)?;
    assert_eq!(
        no_match
            .get("subscriptions")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    Ok(())
}

pub fn verify_failed_add_and_toggle(
    env: &super::a::FeedEnv,
    id: &str,
) -> crate::support::TestResult {
    let failed_add = env
        .client
        .post(format!("{}/api/feeds", env.profile.origin))
        .bearer_auth(&env.operator)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({"url": "http://127.0.0.1:1/feed.xml"}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(failed_add.status(), 502);
    let failed_add: serde_json::Value = failed_add.json().map_err(crate::support::err)?;
    assert!(
        failed_add
            .get("message")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|message| !message.is_empty())
    );
    let paused = env
        .client
        .post(format!("{}/api/feeds/{id}/enabled", env.profile.origin))
        .bearer_auth(&env.operator)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({"enabled": false}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(paused.status(), 200);
    let paused: serde_json::Value = paused.json().map_err(crate::support::err)?;
    assert_eq!(
        paused.pointer("/subscription/enabled"),
        Some(&serde_json::Value::Bool(false))
    );
    assert_eq!(
        env.client
            .post(format!("{}/api/feeds/{id}/enabled", env.profile.origin))
            .bearer_auth(&env.operator)
            .header("Origin", &env.profile.origin)
            .json(&serde_json::json!({"enabled": true}))
            .send()
            .map_err(crate::support::err)?
            .status(),
        200
    );
    Ok(())
}

pub fn verify_rename_and_export(env: &super::a::FeedEnv, id: &str) -> crate::support::TestResult {
    // r[verify kiln.web.feeds.subscriptions.scenario.rename]
    let renamed = env
        .client
        .post(format!("{}/api/feeds/{id}/label", env.profile.origin))
        .bearer_auth(&env.operator)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({"label": "Renamed repository"}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(renamed.status(), 200);
    let renamed: serde_json::Value = renamed.json().map_err(crate::support::err)?;
    assert_eq!(
        renamed.pointer("/subscription/label"),
        Some(&serde_json::Value::String("Renamed repository".into()))
    );
    let viewer_rename = env
        .client
        .post(format!("{}/api/feeds/{id}/label", env.profile.origin))
        .bearer_auth(&env.viewer_token)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({"label": "Viewer label"}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(viewer_rename.status(), 403);
    // r[verify kiln.web.feeds.subscriptions.scenario.export]
    let exported = env
        .client
        .get(format!("{}/api/feeds/export", env.profile.origin))
        .bearer_auth(&env.operator)
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(exported.status(), 200);
    assert_eq!(
        super::super::helpers::header_str(&exported, "content-type"),
        Some("text/x-opml; charset=utf-8")
    );
    let exported = exported.text().map_err(crate::support::err)?;
    assert!(exported.contains("xmlUrl=\""));
    assert!(exported.contains(&env.feed_url));
    assert_eq!(
        env.client
            .get(format!("{}/api/feeds/export", env.profile.origin))
            .bearer_auth(&env.viewer_token)
            .send()
            .map_err(crate::support::err)?
            .status(),
        403
    );
    Ok(())
}
