impl crate::engine::Engine {
    /// Render a repository Atom feed. The caller has already verified the
    /// dedicated feed token and passes the path without its query string.
    // r[impl kiln.web.feeds.subscriptions.scenario.export]
    pub(crate) fn feeds_opml(&self) -> Result<crate::engine::ApiResponse, String> {
        if self.profile.feeds.is_none() {
            return crate::engine::api::error(404, "feeds_disabled");
        }
        let feeds: Vec<(String, String)> = self
            .state
            .feeds
            .subscriptions
            .values()
            .map(|subscription| (subscription.label.clone(), subscription.url.clone()))
            .collect();
        let borrowed: Vec<(&str, &str)> = feeds
            .iter()
            .map(|(label, url)| (label.as_str(), url.as_str()))
            .collect();
        Ok(crate::engine::ApiResponse {
            status: 200,
            content_type: "text/x-opml; charset=utf-8",
            body: crate::feeds::render_opml("Kiln external feeds", &borrowed).into_bytes(),
            download_name: Some("kiln-external-feeds.opml".to_string()),
            headers: vec![("Cache-Control", "no-store".to_string())],
        })
    }

    fn repository_feed(&self, key: &str) -> Option<(String, Vec<crate::feeds::FeedRun>)> {
        let projects: std::collections::BTreeMap<String, &crate::profile::ProjectProfile> = self
            .profile
            .projects
            .iter()
            .filter(|project| project.repository_key() == key)
            .map(|project| (project.id.clone(), project))
            .collect();
        if projects.is_empty() {
            return None;
        }
        let runs = self
            .state
            .runs
            .values()
            .filter(|run| projects.contains_key(&run.project_id))
            .map(|run| crate::feeds::FeedRun {
                id: run.id.clone(),
                project_id: run.project_id.clone(),
                project_label: projects
                    .get(&run.project_id)
                    .map(|project| project.label.clone())
                    .unwrap_or_else(|| "unknown project".to_string()),
                ordinal: run.ordinal,
                updated_ms: super::schema::run_updated(run),
                outcome: super::schema::outcome_label(run.outcome()).to_string(),
                revision: run.source.exact_revision.native_id.as_str().to_string(),
            })
            .collect();
        let label = projects
            .values()
            .next()
            .map(|project| project.label.clone())
            .unwrap_or_else(|| "Repository".to_string());
        Some((label, runs))
    }

    // r[impl kiln.web.feeds.publish.scenario.rendered]
    // r[impl kiln.web.feeds.publish.scenario.missing]
    // r[impl kiln.web.feeds.config.scenario.disabled]
    // r[impl kiln.web.feeds.publish.scenario.opml]
    // r[impl kiln.web.feeds.publish.scenario.rss]
    pub(crate) fn render_feed(&self, path: &str) -> Option<crate::engine::ApiResponse> {
        let profile = self.profile.feeds.as_ref()?;
        let token = self.feeds_token.as_ref()?;
        if path == "/feeds.opml" {
            return Some(self.render_opml_index(token.as_str()));
        }
        if path == "/feeds.xml" {
            return Some(self.render_atom_index(token.as_str()));
        }
        if path == "/feeds.rss" {
            return Some(self.render_rss_index(token.as_str()));
        }
        let rest = path.strip_prefix("/feeds/")?;
        self.render_repo_feed(rest, token.as_str(), profile.max_entries_per_feed)
    }

    fn render_opml_index(&self, token: &str) -> crate::engine::ApiResponse {
        let origin = &self.profile.origin;
        let mut seen = std::collections::BTreeSet::new();
        let feeds: Vec<(String, String)> = self
            .profile
            .projects
            .iter()
            .filter_map(|project| {
                let key = project.repository_key();
                seen.insert(key.clone()).then(|| {
                    (
                        project.label.clone(),
                        format!("{origin}/feeds/{key}.xml?token={token}"),
                    )
                })
            })
            .collect();
        let borrowed: Vec<(&str, &str)> = feeds
            .iter()
            .map(|(label, url)| (label.as_str(), url.as_str()))
            .collect();
        crate::engine::ApiResponse {
            status: 200,
            content_type: "text/x-opml; charset=utf-8",
            body: crate::feeds::render_opml("Kiln repositories", &borrowed).into_bytes(),
            download_name: None,
            headers: Vec::new(),
        }
    }

    fn collect_repo_index(&self) -> std::collections::BTreeMap<String, (String, usize, u64)> {
        self.profile.projects.iter().fold(
            std::collections::BTreeMap::new(),
            |mut repositories, project| {
                let key = project.repository_key();
                let runs: Vec<&crate::engine::model::RunRecord> = self
                    .state
                    .runs
                    .values()
                    .filter(|run| run.project_id == project.id)
                    .collect();
                let newest = runs
                    .iter()
                    .map(|run| super::schema::run_updated(run))
                    .max()
                    .unwrap_or(0);
                repositories
                    .entry(key)
                    .and_modify(|entry| {
                        entry.1 = entry.1.saturating_add(runs.len());
                        entry.2 = entry.2.max(newest);
                    })
                    .or_insert((project.label.clone(), runs.len(), newest));
                repositories
            },
        )
    }

    fn render_atom_index(&self, token: &str) -> crate::engine::ApiResponse {
        let origin = &self.profile.origin;
        let items: Vec<crate::feeds::AtomItem> = self
            .collect_repo_index()
            .into_iter()
            .map(|(key, (label, runs, newest))| crate::feeds::AtomItem {
                id: format!("urn:kiln:repository:{key}"),
                title: format!("{label} CI runs"),
                link: format!("{origin}/feeds/{key}.xml?token={token}"),
                updated_ms: newest,
                summary: format!("{runs} retained runs for this repository"),
            })
            .collect();
        let newest = items.iter().map(|item| item.updated_ms).max().unwrap_or(0);
        let xml = crate::feeds::render_atom(
            "urn:kiln:feeds:index",
            "Kiln repositories",
            &format!("{origin}/feeds.xml?token={token}"),
            newest,
            &items,
        );
        crate::engine::ApiResponse {
            status: 200,
            content_type: "application/atom+xml; charset=utf-8",
            body: xml.into_bytes(),
            download_name: None,
            headers: Vec::new(),
        }
    }

    fn render_rss_index(&self, token: &str) -> crate::engine::ApiResponse {
        let origin = &self.profile.origin;
        let items: Vec<crate::feeds::AtomItem> = self
            .collect_repo_index()
            .into_iter()
            .map(|(key, (label, runs, newest))| crate::feeds::AtomItem {
                id: format!("urn:kiln:repository:{key}"),
                title: format!("{label} CI runs"),
                link: format!("{origin}/feeds/{key}.rss?token={token}"),
                updated_ms: newest,
                summary: format!("{runs} retained runs for this repository"),
            })
            .collect();
        let xml = crate::feeds::render_rss(
            "Kiln repositories",
            &format!("{origin}/feeds.rss?token={token}"),
            "Retained CI runs by repository",
            &items,
        );
        crate::engine::ApiResponse {
            status: 200,
            content_type: "application/rss+xml; charset=utf-8",
            body: xml.into_bytes(),
            download_name: None,
            headers: Vec::new(),
        }
    }

    fn render_repo_feed(
        &self,
        rest: &str,
        token: &str,
        max_entries_per_feed: usize,
    ) -> Option<crate::engine::ApiResponse> {
        let (key, is_rss) = if let Some(key) = rest.strip_suffix(".xml") {
            (key, false)
        } else {
            let key = rest.strip_suffix(".rss")?;
            (key, true)
        };
        if key.len() != 64 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let origin = &self.profile.origin;
        let (label, mut runs) = self.repository_feed(key)?;
        let xml = if is_rss {
            let items = crate::feeds::repository_items(origin, &mut runs, max_entries_per_feed);
            crate::feeds::render_rss(
                &format!("{label} CI runs"),
                &format!("{origin}/feeds/{key}.rss?token={token}"),
                &format!("Retained CI runs for {label}"),
                &items,
            )
        } else {
            let title = format!("{label} CI runs");
            crate::feeds::repository_atom(
                &crate::feeds::RepositoryAtom {
                    origin,
                    repository_key: key,
                    title: &title,
                    token,
                },
                &mut runs,
                max_entries_per_feed,
            )
        };
        Some(crate::engine::ApiResponse {
            status: 200,
            content_type: if is_rss {
                "application/rss+xml; charset=utf-8"
            } else {
                "application/atom+xml; charset=utf-8"
            },
            body: xml.into_bytes(),
            download_name: None,
            headers: Vec::new(),
        })
    }
}
