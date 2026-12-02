impl crate::engine::Engine {
    /// Validate an add request without fetching or mutating state.
    pub(crate) fn prepare_feed_add(
        &self,
        body: &[u8],
    ) -> Result<super::schema::AdmittedFeed, String> {
        let profile = self
            .profile
            .feeds
            .as_ref()
            .ok_or("feeds are not configured")?;
        let request: super::schema::AddFeed =
            serde_json::from_slice(body).map_err(|_| "feed request is malformed")?;
        let admitted = self.admit_feed(&request.url, request.label.as_deref())?;
        if !self.state.feeds.subscriptions.contains_key(&admitted.id)
            && self.state.feeds.subscriptions.len() >= profile.max_subscriptions
        {
            return Err("feed subscription bound reached".to_string());
        }
        Ok(admitted)
    }

    /// Validate an OPML import without fetching or mutating state.
    pub(crate) fn prepare_feed_import(
        &self,
        body: &[u8],
    ) -> Result<super::schema::AdmittedImport, String> {
        let profile = self
            .profile
            .feeds
            .as_ref()
            .ok_or("feeds are not configured")?;
        let request: super::schema::ImportSet =
            serde_json::from_slice(body).map_err(|_| "feed import is malformed")?;
        let outlines =
            crate::feeds::parse_opml(request.opml.as_bytes(), crate::feeds::MAX_OPML_OUTLINES)?;
        let remaining = profile
            .max_subscriptions
            .saturating_sub(self.state.feeds.subscriptions.len());
        if remaining == 0 {
            return Err("feed subscription bound reached".to_string());
        }
        let mut admitted = Vec::with_capacity(remaining);
        let mut ids = std::collections::BTreeSet::new();
        let outlines_len = outlines.len();
        for (url, label) in outlines {
            if admitted.len() >= remaining {
                break;
            }
            let Ok(feed) = self.admit_feed(&url, label.as_deref()) else {
                continue;
            };
            if self.state.feeds.subscriptions.contains_key(&feed.id) {
                continue;
            }
            if ids.insert(feed.id.clone()) {
                admitted.push(feed);
            }
        }
        if admitted.is_empty() {
            return Err("feed import has no new admitted URLs".to_string());
        }
        let skipped = outlines_len.saturating_sub(admitted.len());
        Ok(super::schema::AdmittedImport {
            feeds: admitted,
            skipped,
        })
    }

    fn admit_feed(
        &self,
        url: &str,
        label: Option<&str>,
    ) -> Result<super::schema::AdmittedFeed, String> {
        let profile = self
            .profile
            .feeds
            .as_ref()
            .ok_or("feeds are not configured")?;
        let parsed = crate::feeds::admit_url(url, profile.allow_private_destinations)?;
        let label = label
            .filter(|label| !label.trim().is_empty())
            .unwrap_or_else(|| parsed.host_str().unwrap_or("repository feed"))
            .trim()
            .to_string();
        if label.len() > 128 || label.chars().any(char::is_control) {
            return Err("feed label is invalid".to_string());
        }
        Ok(super::schema::AdmittedFeed {
            id: crate::feeds::subscription_id(parsed.as_str()),
            url: parsed.to_string(),
            label,
        })
    }

    pub(crate) fn finish_feed_import(
        &mut self,
        import: super::schema::AdmittedImport,
        method: &str,
        target: &str,
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        self.append_audit(method, target, Some(principal), "admitted", 0)?;
        let mut candidate = self.state.clone();
        let max_add = import.feeds.len();
        let mut added = 0usize;
        for feed in import.feeds {
            if added >= max_add {
                break;
            }
            if candidate.feeds.subscriptions.contains_key(&feed.id) {
                continue;
            }
            let id = feed.id;
            candidate.feeds.subscriptions.insert(
                id.clone(),
                crate::feeds::FeedSubscription {
                    id,
                    url: feed.url,
                    label: feed.label,
                    title: None,
                    fetched_at_ms: None,
                    last_success_ms: None,
                    error: None,
                    etag: None,
                    last_modified: None,
                    failures: 0,
                    enabled: true,
                    entries: Vec::new(),
                },
            );
            added = added.saturating_add(1);
        }
        let is_over_limit = match serde_json::to_vec(&candidate) {
            Ok(bytes) => bytes.len() > self.profile.bounds.max_state_bytes,
            Err(_) => true,
        };
        if is_over_limit {
            self.append_audit(method, target, Some(principal), "denied", 409)?;
            return crate::engine::api::error(409, "feed_retention");
        }
        self.state = candidate;
        self.persist()?;
        self.append_audit(method, target, Some(principal), "accepted", 201)?;
        crate::engine::api::json_response(
            201,
            serde_json::json!({
                "added": added,
                "skipped": import.skipped,
                "subscriptions": self.state.feeds.subscriptions.len(),
            }),
        )
    }

    pub(crate) fn finish_feed_add(
        &mut self,
        admitted: super::schema::AdmittedFeed,
        fetched: Result<crate::feeds::FetchOutcome, String>,
        now_ms: u64,
        audit: &super::schema::AuditCall<'_>,
    ) -> Result<crate::engine::ApiResponse, String> {
        self.append_audit(
            audit.method,
            audit.target,
            Some(audit.principal),
            "admitted",
            0,
        )?;
        let is_new = !self.state.feeds.subscriptions.contains_key(&admitted.id);
        if is_new
            && self.profile.feeds.as_ref().is_some_and(|profile| {
                self.state.feeds.subscriptions.len() >= profile.max_subscriptions
            })
        {
            self.append_audit(
                audit.method,
                audit.target,
                Some(audit.principal),
                "denied",
                409,
            )?;
            return crate::engine::api::error(409, "feed_retention");
        }
        let subscription = match self.build_added_subscription(admitted, fetched, now_ms, audit)? {
            Ok(sub) => sub,
            Err(resp) => return Ok(resp),
        };
        let id = subscription.id.clone();
        self.commit_subscription(&id, subscription, 201, audit)
    }

    fn build_added_subscription(
        &mut self,
        admitted: super::schema::AdmittedFeed,
        fetched: Result<crate::feeds::FetchOutcome, String>,
        now_ms: u64,
        audit: &super::schema::AuditCall<'_>,
    ) -> Result<Result<crate::feeds::FeedSubscription, crate::engine::ApiResponse>, String> {
        let (feed, etag, last_modified) = match fetched {
            Ok(crate::feeds::FetchOutcome::Modified {
                feed,
                etag,
                last_modified,
            }) => (feed, etag, last_modified),
            Ok(crate::feeds::FetchOutcome::NotModified { .. }) => {
                self.append_audit(
                    audit.method,
                    audit.target,
                    Some(audit.principal),
                    "denied",
                    502,
                )?;
                return Ok(Err(crate::engine::api::error(502, "feed_unavailable")?));
            }
            Err(message) => {
                self.append_audit(
                    audit.method,
                    audit.target,
                    Some(audit.principal),
                    "denied",
                    502,
                )?;
                return Ok(Err(crate::engine::api::json_response(
                    502,
                    serde_json::json!({
                        "code": "feed_unavailable",
                        "message": message.chars().take(256).collect::<String>(),
                    }),
                )?));
            }
        };
        Ok(Ok(crate::feeds::FeedSubscription {
            id: admitted.id,
            url: admitted.url,
            label: admitted.label,
            title: feed.title,
            fetched_at_ms: Some(now_ms),
            last_success_ms: Some(now_ms),
            error: None,
            etag,
            last_modified,
            failures: 0,
            enabled: true,
            entries: feed.entries,
        }))
    }
}
