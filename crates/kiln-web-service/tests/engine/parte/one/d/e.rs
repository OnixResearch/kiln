use std::os::unix::fs::PermissionsExt;

pub fn verify_viewer_isolation(env: &super::a::FeedEnv) -> crate::support::TestResult {
    let viewer_feeds = env
        .client
        .get(format!("{}/api/feeds", env.profile.origin))
        .bearer_auth(&env.viewer_token)
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(viewer_feeds.status(), 200);
    let viewer_feeds: serde_json::Value = viewer_feeds.json().map_err(crate::support::err)?;
    let viewer_subscription = viewer_feeds
        .get("subscriptions")
        .and_then(|value| value.get(0))
        .ok_or_else(|| "fixture viewer subscription missing".to_owned())?;
    assert!(viewer_subscription.get("url").is_none());
    assert!(
        viewer_feeds
            .pointer("/publication/repositories/0/subscribe_url")
            .is_none()
    );
    let viewer_write = env
        .client
        .post(format!("{}/api/feeds", env.profile.origin))
        .bearer_auth(&env.viewer_token)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({"url": "https://example.invalid/feed"}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(viewer_write.status(), 403);
    Ok(())
}

pub fn verify_opml_import(env: &super::a::FeedEnv, id: &str) -> crate::support::TestResult {
    // r[verify kiln.web.feeds.subscriptions.scenario.import]
    let opml = format!(
        "<?xml version=\"1.0\"?><opml version=\"2.0\"><body><outline text=\"Imported\" xmlUrl=\"https://example.invalid/imported.xml\"/><outline text=\"Invalid\" xmlUrl=\"javascript:alert(1)\"/><outline text=\"Existing\" xmlUrl=\"{}\"/></body></opml>",
        env.feed_url
    );
    let imported = env
        .client
        .post(format!("{}/api/feeds/import", env.profile.origin))
        .bearer_auth(&env.operator)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({"opml": opml}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(imported.status(), 201);
    let imported: serde_json::Value = imported.json().map_err(crate::support::err)?;
    assert_eq!(imported.get("added"), Some(&serde_json::Value::from(1)));
    assert_eq!(imported.get("skipped"), Some(&serde_json::Value::from(2)));
    let after_import = env
        .client
        .get(format!("{}/api/feeds", env.profile.origin))
        .bearer_auth(&env.operator)
        .send()
        .map_err(crate::support::err)?;
    let after_import: serde_json::Value = after_import.json().map_err(crate::support::err)?;
    let imported_rows = after_import
        .get("subscriptions")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "fixture subscriptions missing".to_owned())?;
    assert_eq!(imported_rows.len(), 2);
    let pending = imported_rows
        .iter()
        .find(|row| row.get("id").and_then(serde_json::Value::as_str) != Some(id))
        .ok_or_else(|| "fixture imported subscription missing".to_owned())?;
    assert!(pending.get("fetched_at_ms").is_none());
    assert!(
        pending
            .get("entries")
            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty))
    );
    let viewer_import = env
        .client
        .post(format!("{}/api/feeds/import", env.profile.origin))
        .bearer_auth(&env.viewer_token)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({"opml": "<opml/>"}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(viewer_import.status(), 403);
    Ok(())
}

pub fn verify_failed_refresh_retains_entries(
    env: &super::a::FeedEnv,
    info: &super::c::SubscriptionInfo,
) -> crate::support::TestResult {
    let refreshed = env
        .client
        .post(format!(
            "{}/api/feeds/{}/refresh",
            env.profile.origin, info.id
        ))
        .bearer_auth(&env.operator)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(refreshed.status(), 502);
    let retained = env
        .client
        .get(format!("{}/api/feeds", env.profile.origin))
        .bearer_auth(&env.operator)
        .send()
        .map_err(crate::support::err)?;
    let retained: serde_json::Value = retained.json().map_err(crate::support::err)?;
    // Subscriptions are listed by id, which hashes the URL; the refreshed feed's
    // URL carries this run's server port, so select it by id, not by position.
    let retained_first = retained
        .get("subscriptions")
        .and_then(serde_json::Value::as_array)
        .and_then(|rows| {
            rows.iter().find(|row| {
                row.get("id").and_then(serde_json::Value::as_str) == Some(info.id.as_str())
            })
        })
        .ok_or_else(|| "fixture subscription missing".to_owned())?;
    assert!(
        retained_first
            .get("error")
            .is_some_and(serde_json::Value::is_string)
    );
    assert_eq!(
        retained_first.get("failures"),
        Some(&serde_json::Value::from(1))
    );
    assert_eq!(
        retained_first.get("last_success_ms"),
        Some(&info.last_success)
    );
    assert_eq!(
        retained_first
            .get("entries")
            .and_then(|value| value.get(0))
            .and_then(|value| value.get("title")),
        Some(&serde_json::Value::String("External release".into()))
    );
    Ok(())
}

pub fn verify_remove_and_token_rotation(
    env: &super::a::FeedEnv,
    key: &str,
    id: &str,
) -> crate::support::TestResult {
    let removed = env
        .client
        .post(format!("{}/api/feeds/{id}/remove", env.profile.origin))
        .bearer_auth(&env.operator)
        .header("Origin", &env.profile.origin)
        .json(&serde_json::json!({}))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(removed.status(), 200);
    let rotated = "e".repeat(64);
    std::fs::set_permissions(&env.feed_token_path, std::fs::Permissions::from_mode(0o600))
        .map_err(crate::support::err)?;
    std::fs::write(&env.feed_token_path, &rotated).map_err(crate::support::err)?;
    std::fs::set_permissions(&env.feed_token_path, std::fs::Permissions::from_mode(0o400))
        .map_err(crate::support::err)?;
    assert_eq!(
        env.client
            .get(format!(
                "{}/feeds/{key}.xml?token={}",
                env.profile.origin, env.feed_token
            ))
            .send()
            .map_err(crate::support::err)?
            .status(),
        403
    );
    assert_eq!(
        env.client
            .get(format!(
                "{}/feeds/{key}.xml?token={rotated}",
                env.profile.origin
            ))
            .send()
            .map_err(crate::support::err)?
            .status(),
        200
    );
    Ok(())
}
