fn default_none() -> Option<String> {
    None
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AddFeed {
    pub(super) url: String,
    #[serde(default = "default_none")]
    pub(super) label: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImportSet {
    pub(super) opml: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RenameFeed {
    pub(super) label: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ToggleFeed {
    #[serde(rename = "enabled")]
    pub(super) is_enabled: bool,
}

pub(crate) struct AdmittedFeed {
    pub(crate) id: String,
    pub(crate) url: String,
    pub(crate) label: String,
}

pub(crate) struct AdmittedImport {
    pub(crate) feeds: Vec<AdmittedFeed>,
    pub(crate) skipped: usize,
}

pub(crate) struct AuditCall<'a> {
    pub(crate) method: &'a str,
    pub(crate) target: &'a str,
    pub(crate) principal: &'a crate::access::Principal,
}

pub(super) fn publication_view(
    origin: &str,
    token: Option<&str>,
    repositories: &[serde_json::Value],
) -> serde_json::Value {
    let mut publication = serde_json::json!({
        "index_url": format!("{origin}/feeds.xml"),
        "opml_url": format!("{origin}/feeds.opml"),
        "repositories": repositories,
    });
    if let (Some(token), Some(object)) = (token, publication.as_object_mut()) {
        object.insert(
            "index_subscribe_url".into(),
            serde_json::json!(format!("{origin}/feeds.xml?token={token}")),
        );
        object.insert(
            "opml_subscribe_url".into(),
            serde_json::json!(format!("{origin}/feeds.opml?token={token}")),
        );
    }
    publication
}

// r[impl kiln.web.feeds.security.scenario.conditional]
// r[impl kiln.web.feeds.bounds.scenario.body]
// r[impl kiln.web.feeds.subscriptions.scenario.background]
pub(super) fn refreshed_candidate(
    existing: crate::feeds::FeedSubscription,
    fetched: Result<crate::feeds::FetchOutcome, String>,
    now_ms: u64,
) -> crate::feeds::FeedSubscription {
    let mut candidate = existing;
    match fetched {
        Ok(crate::feeds::FetchOutcome::Modified {
            feed,
            etag,
            last_modified,
        }) => {
            candidate.title = feed.title;
            candidate.entries = feed.entries;
            candidate.error = None;
            candidate.etag = etag;
            candidate.last_modified = last_modified;
            candidate.failures = 0;
            candidate.fetched_at_ms = Some(now_ms);
            candidate.last_success_ms = Some(now_ms);
        }
        Ok(crate::feeds::FetchOutcome::NotModified {
            etag,
            last_modified,
        }) => {
            candidate.error = None;
            candidate.etag = etag.or(candidate.etag);
            candidate.last_modified = last_modified.or(candidate.last_modified);
            candidate.failures = 0;
            candidate.fetched_at_ms = Some(now_ms);
            candidate.last_success_ms = Some(now_ms);
        }
        Err(message) => {
            candidate.error = Some(message.chars().take(256).collect());
            candidate.failures = candidate.failures.saturating_add(1);
            candidate.fetched_at_ms = Some(now_ms);
        }
    }
    candidate
}

pub(super) fn run_updated(run: &crate::engine::model::RunRecord) -> u64 {
    run.completed_at_ms
        .or(run.started_at_ms)
        .or(run.created_at_ms)
        .unwrap_or(0)
}

pub(super) fn outcome_label(outcome: kiln_ci_core::domain::Outcome) -> &'static str {
    match outcome {
        kiln_ci_core::domain::Outcome::Success => "Success",
        kiln_ci_core::domain::Outcome::DomainFailure => "Domain failure",
        kiln_ci_core::domain::Outcome::Denied => "Denied",
        kiln_ci_core::domain::Outcome::Cancelled => "Cancelled",
        kiln_ci_core::domain::Outcome::TimedOut => "Timed out",
        kiln_ci_core::domain::Outcome::ProviderError => "Provider error",
        kiln_ci_core::domain::Outcome::Pending => "Pending",
        kiln_ci_core::domain::Outcome::Unknown => "Unknown",
    }
}
