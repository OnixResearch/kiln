//! Explicit offline feed simulator using Kiln's real bounded feed parsers/renderers.
//! The live fetch boundary is intentionally never called by this example.

pub(crate) mod mutate;
pub(crate) mod publish;

#[cfg(test)]
mod tests;

pub(crate) const MAX_SUBSCRIPTIONS: usize = 16;
pub(crate) const MAX_ENTRIES: usize = 8;
pub(crate) const READ_TOKEN: &str =
    "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
pub(crate) const CATALOG_ROWS: [(&str, &str); 5] = [
    ("releases", "Example releases"),
    ("paused", "Paused upstream"),
    ("outage", "Unavailable upstream, retained entries"),
    ("pending", "Pending first observation"),
    ("new", "New sample subscription"),
];

pub(crate) struct Catalog {
    pub(crate) origin: String,
    pub(crate) subscriptions:
        std::collections::BTreeMap<String, kiln_web_service::feeds::FeedSubscription>,
}

pub(crate) fn is_valid_label(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

pub(crate) fn catalog_url(url: &str) -> crate::app::Result<(String, &'static str)> {
    let parsed = kiln_web_service::feeds::admit_url(url, false)?;
    if parsed.host_str() != Some("examples.invalid")
        || parsed.query().is_some()
        || parsed.port().is_some()
    {
        return Err("Offline examples only admit catalog URLs under https://examples.invalid; no external destination is fetched".into());
    }
    for (name, title) in CATALOG_ROWS {
        if parsed.path() == format!("/{name}.atom") {
            return Ok((parsed.to_string(), title));
        }
    }
    Err("Use https://examples.invalid/new.atom (or another named example feed); arbitrary feeds require the live service".into())
}

impl Catalog {
    // r[impl kiln.web.exploration.scenario.coverage]
    pub(crate) fn seed(origin: &str) -> crate::app::Result<Self> {
        let mut catalog = Self {
            origin: origin.into(),
            subscriptions: std::collections::BTreeMap::new(),
        };
        let initial = CATALOG_ROWS
            .into_iter()
            .take(4)
            .map(|(name, title)| {
                let url = format!("https://examples.invalid/{name}.atom");
                let mut sub = catalog.subscription(&url, title)?;
                if name == "paused" {
                    sub.enabled = false;
                }
                if name == "outage" {
                    sub.error = Some("Simulated upstream outage. Retained entries are preserved; no request was sent.".into());
                    sub.failures = 2;
                }
                if name == "pending" {
                    sub.fetched_at_ms = None;
                    sub.last_success_ms = None;
                    sub.entries.clear();
                }
                Ok((sub.id.clone(), sub))
            })
            .collect::<crate::app::Result<std::collections::BTreeMap<_, _>>>()?;
        catalog.subscriptions = initial;
        Ok(catalog)
    }

    pub(crate) fn subscription(
        &self,
        url: &str,
        label: &str,
    ) -> crate::app::Result<kiln_web_service::feeds::FeedSubscription> {
        let now = crate::app::now_ms()?;
        let items = vec![
            kiln_web_service::feeds::AtomItem {
                id: format!("{url}#one"),
                title: "Synthetic release: exact source retained".into(),
                link: format!("{}/?page=projects", self.origin),
                updated_ms: now,
                summary: "An illustrative upstream entry. Follow the local CI projects without leaving the exploration workspace.".into(),
            },
            kiln_web_service::feeds::AtomItem {
                id: format!("{url}#two"),
                title: "Synthetic maintenance note: investigate failures".into(),
                link: format!("{}/?page=runs&outcome=DomainFailure", self.origin),
                updated_ms: now.saturating_sub(3_600_000),
                summary: "A second parsed Atom entry for filtering and safe text rendering. No upstream fetch occurred.".into(),
            },
        ];
        let xml =
            kiln_web_service::feeds::render_atom(url, "Synthetic upstream feed", url, now, &items);
        let parsed = kiln_web_service::feeds::parse(xml.as_bytes(), MAX_ENTRIES)?;
        Ok(kiln_web_service::feeds::FeedSubscription {
            id: kiln_web_service::feeds::subscription_id(url),
            url: url.into(),
            label: label.into(),
            title: parsed.title,
            fetched_at_ms: Some(now),
            last_success_ms: Some(now),
            error: None,
            etag: Some("synthetic-local-observation".into()),
            last_modified: None,
            failures: 0,
            enabled: true,
            entries: parsed.entries,
        })
    }

    pub(crate) fn examples(&self) -> Vec<crate::app::cases::Example> {
        vec![
            crate::app::cases::Example::new(
                "Feeds: repository publication and offline upstream entries",
                "/?page=feeds",
                "Inspect observed, paused, failing and pending subscriptions; filter entry text, pause/resume/rename, export OPML and open local Atom/RSS. No remote feed is fetched.",
            ),
            crate::app::cases::Example::new(
                "Feed subscription rehearsal",
                "/?page=feeds&feed_q=Example",
                "Subscribe to https://examples.invalid/new.atom, then rename or pause it. Only the named offline catalog is admitted; arbitrary URLs fail explicitly.",
            ),
            crate::app::cases::Example::new(
                "Feed outage preserves retained entries",
                "/?page=feeds&feed_q=Unavailable",
                "Refresh the outage example to inspect a failure that preserves earlier entries. Other catalog feeds refresh from locally parsed sample bytes.",
            ),
            crate::app::cases::Example::new(
                "Feed OPML import/export and local publication",
                "/?page=feeds",
                "Export subscriptions, remove a local sample and import the OPML again. Repository feed links project the current retained synthetic runs.",
            ),
        ]
    }

    // Catalog refreshes are simulations, not a fallback for failed live requests.
    pub(crate) fn response(
        &mut self,
        method: &str,
        target: &str,
        body: &[u8],
        engine: &mut kiln_web_service::engine::Engine,
    ) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
        let url = reqwest::Url::parse(&format!("{}{target}", self.origin))?;
        if method == "GET" {
            return publish::handle_get(self, &url, engine);
        }
        if method != "POST" {
            return Ok(crate::app::error(405, "Unsupported offline feed operation"));
        }
        mutate::handle_post(self, url.path(), body)
    }
}
