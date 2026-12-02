fn filter_subscription(
    subscription: &crate::feeds::FeedSubscription,
    role: crate::engine::Role,
    needle: Option<&str>,
) -> Result<Option<serde_json::Value>, String> {
    let is_label_match = needle.is_none_or(|query| {
        subscription.label.to_lowercase().contains(query)
            || subscription
                .title
                .as_deref()
                .is_some_and(|title| title.to_lowercase().contains(query))
            || subscription.url.to_lowercase().contains(query)
    });
    let mut entries = subscription.entries.clone();
    if let Some(query) = needle
        && !is_label_match
    {
        entries.retain(|entry| {
            entry.title.to_lowercase().contains(query)
                || entry
                    .summary
                    .as_deref()
                    .is_some_and(|summary| summary.to_lowercase().contains(query))
        });
        if entries.is_empty() {
            return Ok(None);
        }
    }
    let mut value = serde_json::to_value(subscription).map_err(|_| "feed state encoding failed")?;
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "entries".into(),
            serde_json::to_value(entries).map_err(|_| "feed state encoding failed")?,
        );
        if role != crate::engine::Role::Operator {
            object.remove("url");
        }
    }
    Ok(Some(value))
}

impl crate::engine::Engine {
    // r[impl kiln.web.feeds.subscriptions]
    // r[impl kiln.web.feeds.publish]
    // r[impl kiln.web.feeds.config.scenario.disabled]
    // r[impl kiln.web.feeds.ui.scenario.search]
    pub(crate) fn feeds_view(
        &self,
        role: crate::engine::Role,
        query: Option<&str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let Some(profile) = &self.profile.feeds else {
            return crate::engine::api::json_response(
                200,
                serde_json::json!({"configured": false, "subscriptions": []}),
            );
        };
        let needle = query.map(str::to_lowercase).filter(|q| !q.is_empty());
        let subscriptions = self.filtered_subscriptions(role, needle.as_deref())?;
        // r[impl kiln.web.feeds.token.scenario.operator]
        let token = match (role, &self.feeds_token) {
            (crate::engine::Role::Operator, Some(token)) => Some(token.as_str()),
            _ => None,
        };
        let publication = self.published_repositories(needle.as_deref(), token);
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "configured": true,
                "bounds": {
                    "max_subscriptions": profile.max_subscriptions,
                    "max_entries_per_feed": profile.max_entries_per_feed,
                    "max_feed_bytes": profile.max_feed_bytes,
                    "max_import_bytes": self.profile.bounds.max_request_bytes.saturating_sub(512) >> 1,
                    "refresh_interval_ms": profile.refresh_interval_ms,
                },
                "subscriptions": subscriptions,
                "summary": self.feeds_summary(),
                "publication": super::schema::publication_view(
                    &self.profile.origin,
                    token,
                    &publication,
                ),
            }),
        )
    }

    fn filtered_subscriptions(
        &self,
        role: crate::engine::Role,
        needle: Option<&str>,
    ) -> Result<Vec<serde_json::Value>, String> {
        let mut subscriptions = Vec::with_capacity(self.state.feeds.subscriptions.len());
        for subscription in self.state.feeds.subscriptions.values() {
            if let Some(value) = filter_subscription(subscription, role, needle)? {
                subscriptions.push(value);
            }
        }
        Ok(subscriptions)
    }

    fn feeds_summary(&self) -> serde_json::Value {
        let subs = &self.state.feeds.subscriptions;
        let total = subs.len();
        let paused = subs.values().filter(|s| !s.enabled).count();
        let failing = subs.values().filter(|s| s.error.is_some()).count();
        let pending = subs.values().filter(|s| s.fetched_at_ms.is_none()).count();
        serde_json::json!({
            "total": total,
            "paused": paused,
            "failing": failing,
            "pending": pending,
        })
    }

    fn published_repositories(
        &self,
        needle: Option<&str>,
        token: Option<&str>,
    ) -> Vec<serde_json::Value> {
        let repositories = self.profile.projects.iter().fold(
            std::collections::BTreeMap::<String, (String, usize, u64)>::new(),
            |mut acc, project| {
                let key = project.repository_key();
                let count = self
                    .state
                    .runs
                    .values()
                    .filter(|run| run.project_id == project.id)
                    .count();
                let newest = self
                    .state
                    .runs
                    .values()
                    .filter(|run| run.project_id == project.id)
                    .map(super::schema::run_updated)
                    .max()
                    .unwrap_or(0);
                acc.entry(key)
                    .and_modify(|entry| {
                        entry.2 = entry.2.max(newest);
                    })
                    .or_insert((project.label.clone(), count, newest));
                acc
            },
        );
        repositories
            .into_iter()
            .filter(|(key, (label, _, _))| {
                needle
                    .is_none_or(|query| label.to_lowercase().contains(query) || key.contains(query))
            })
            .map(|(key, (label, runs, _))| {
                let path = format!("/feeds/{key}.xml");
                let url = format!("{}{}", self.profile.origin, path);
                let mut row = serde_json::json!({
                    "key": key,
                    "label": label,
                    "runs": runs,
                    "url": url,
                });
                if let (Some(token), Some(object)) = (token, row.as_object_mut()) {
                    object.insert(
                        "subscribe_url".into(),
                        serde_json::json!(format!("{url}?token={token}")),
                    );
                    object.insert(
                        "rss_subscribe_url".into(),
                        serde_json::json!(format!("{url}.rss?token={token}")),
                    );
                }
                row
            })
            .collect()
    }
}
