impl crate::engine::Engine {
    pub(super) fn commit_subscription(
        &mut self,
        id: &str,
        subscription: crate::feeds::FeedSubscription,
        status: u16,
        audit: &super::schema::AuditCall<'_>,
    ) -> Result<crate::engine::ApiResponse, String> {
        if !self.feed_state_fits(id, &subscription) {
            self.append_audit(
                audit.method,
                audit.target,
                Some(audit.principal),
                "denied",
                409,
            )?;
            return crate::engine::api::error(409, "feed_retention");
        }
        self.state
            .feeds
            .subscriptions
            .insert(id.to_string(), subscription.clone());
        self.persist()?;
        self.append_audit(
            audit.method,
            audit.target,
            Some(audit.principal),
            "accepted",
            status,
        )?;
        crate::engine::api::json_response(status, serde_json::json!({"subscription": subscription}))
    }

    pub(crate) fn feed_refresh_target(
        &self,
        id: &str,
    ) -> Option<(String, Option<String>, Option<String>)> {
        self.state.feeds.subscriptions.get(id).map(|subscription| {
            (
                subscription.url.clone(),
                subscription.etag.clone(),
                subscription.last_modified.clone(),
            )
        })
    }

    /// Subscriptions whose cadence elapsed, oldest attempt first.
    // r[impl kiln.web.feeds.subscriptions.scenario.background]
    pub(crate) fn due_feeds(&self, now_ms: u64) -> Vec<crate::feeds::DueFeed> {
        let Some(profile) = &self.profile.feeds else {
            return Vec::new();
        };
        if profile.refresh_interval_ms == 0 {
            return Vec::new();
        }
        crate::feeds::due_subscriptions(
            self.state.feeds.subscriptions.values(),
            now_ms,
            profile.refresh_interval_ms,
            crate::feeds::MAX_BACKGROUND_REFRESHES_PER_TICK,
        )
    }

    /// Record one background refresh. Missing subscriptions are ignored.
    pub(crate) fn record_feed_refresh(
        &mut self,
        id: &str,
        fetched: Result<crate::feeds::FetchOutcome, String>,
        now_ms: u64,
    ) -> Result<(), String> {
        let Some(existing) = self.state.feeds.subscriptions.get(id).cloned() else {
            return Ok(());
        };
        let candidate = super::schema::refreshed_candidate(existing, fetched, now_ms);
        if !self.feed_state_fits(id, &candidate) {
            return Ok(());
        }
        self.state
            .feeds
            .subscriptions
            .insert(id.to_string(), candidate);
        self.persist()
    }

    // r[impl kiln.web.feeds.subscriptions.scenario.refresh]
    pub(crate) fn finish_feed_refresh(
        &mut self,
        id: &str,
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
        let Some(existing) = self.state.feeds.subscriptions.get(id).cloned() else {
            self.append_audit(
                audit.method,
                audit.target,
                Some(audit.principal),
                "denied",
                404,
            )?;
            return crate::engine::api::error(404, "feed_missing");
        };
        let candidate = super::schema::refreshed_candidate(existing, fetched, now_ms);
        if !self.feed_state_fits(id, &candidate) {
            self.append_audit(
                audit.method,
                audit.target,
                Some(audit.principal),
                "denied",
                409,
            )?;
            return crate::engine::api::error(409, "feed_retention");
        }
        self.state
            .feeds
            .subscriptions
            .insert(id.to_string(), candidate.clone());
        self.persist()?;
        if candidate.error.is_some() {
            self.append_audit(
                audit.method,
                audit.target,
                Some(audit.principal),
                "denied",
                502,
            )?;
            return crate::engine::api::json_response(
                502,
                serde_json::json!({
                    "code": "feed_unavailable",
                    "message": "External feed refresh failed; retained entries were kept",
                    "subscription": candidate,
                }),
            );
        }
        self.append_audit(
            audit.method,
            audit.target,
            Some(audit.principal),
            "accepted",
            200,
        )?;
        crate::engine::api::json_response(200, serde_json::json!({"subscription": candidate}))
    }

    fn mutate_feed<Req: serde::de::DeserializeOwned, V>(
        &mut self,
        id: &str,
        body: &[u8],
        audit: &super::schema::AuditCall<'_>,
        parse_error: &'static str,
        validate: impl FnOnce(Req) -> Result<V, (u16, &'static str)>,
        apply: impl FnOnce(V, &mut crate::feeds::FeedSubscription),
    ) -> Result<crate::engine::ApiResponse, String> {
        self.append_audit(
            audit.method,
            audit.target,
            Some(audit.principal),
            "admitted",
            0,
        )?;
        let request: Req = serde_json::from_slice(body).map_err(|_| parse_error)?;
        let validated = match validate(request) {
            Ok(value) => value,
            Err((status, code)) => {
                self.append_audit(
                    audit.method,
                    audit.target,
                    Some(audit.principal),
                    "denied",
                    status,
                )?;
                return crate::engine::api::error(status, code);
            }
        };
        let Some(mut candidate) = self.state.feeds.subscriptions.get(id).cloned() else {
            self.append_audit(
                audit.method,
                audit.target,
                Some(audit.principal),
                "denied",
                404,
            )?;
            return crate::engine::api::error(404, "feed_missing");
        };
        apply(validated, &mut candidate);
        self.commit_subscription(id, candidate, 200, audit)
    }

    // r[impl kiln.web.feeds.subscriptions.scenario.pause]
    pub(crate) fn set_feed_enabled(
        &mut self,
        id: &str,
        body: &[u8],
        method: &str,
        target: &str,
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        let audit = super::schema::AuditCall {
            method,
            target,
            principal,
        };
        self.mutate_feed::<super::schema::ToggleFeed, _>(
            id,
            body,
            &audit,
            "feed toggle request is malformed",
            |request| Ok(request.is_enabled),
            |is_enabled, candidate| candidate.enabled = is_enabled,
        )
    }

    // r[impl kiln.web.feeds.subscriptions.scenario.rename]
    pub(crate) fn rename_feed(
        &mut self,
        id: &str,
        body: &[u8],
        method: &str,
        target: &str,
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        let audit = super::schema::AuditCall {
            method,
            target,
            principal,
        };
        self.mutate_feed::<super::schema::RenameFeed, _>(
            id,
            body,
            &audit,
            "feed label request is malformed",
            |request| {
                let label = request.label.trim().to_string();
                if label.is_empty() || label.len() > 128 || label.chars().any(char::is_control) {
                    Err((400, "feed_label_invalid"))
                } else {
                    Ok(label)
                }
            },
            |label, candidate| candidate.label = label,
        )
    }

    pub(crate) fn remove_feed(
        &mut self,
        id: &str,
        method: &str,
        target: &str,
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        self.append_audit(method, target, Some(principal), "admitted", 0)?;
        if self.state.feeds.subscriptions.remove(id).is_none() {
            self.append_audit(method, target, Some(principal), "denied", 404)?;
            return crate::engine::api::error(404, "feed_missing");
        }
        self.persist()?;
        self.append_audit(method, target, Some(principal), "accepted", 200)?;
        crate::engine::api::json_response(200, serde_json::json!({"removed": id}))
    }

    pub(super) fn feed_state_fits(
        &self,
        id: &str,
        subscription: &crate::feeds::FeedSubscription,
    ) -> bool {
        let mut candidate = self.state.clone();
        candidate
            .feeds
            .subscriptions
            .insert(id.to_string(), subscription.clone());
        serde_json::to_vec(&candidate)
            .is_ok_and(|bytes| bytes.len() <= self.profile.bounds.max_state_bytes)
    }
}
