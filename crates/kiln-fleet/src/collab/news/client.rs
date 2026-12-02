//! Configured swarm client link, cached article window, and article posting.

/// A window younger than this is reused instead of read again.
pub const WINDOW_REFRESH_MS: u64 = 30_000;
/// A window older than this is not trusted for conflicts.
pub const WINDOW_MAX_AGE_MS: u64 = 10 * 60_000;
/// Clock skew allowed between Kiln and the swarm server when matching our
/// own articles to claims.
pub const ARTICLE_CLOCK_SKEW_MS: u64 = 5 * 60_000;
/// Bytes of a decision article body.
pub const MAX_DECISION_BODY_BYTES: usize = 4_096;

/// One configured swarm.
#[derive(Debug)]
pub struct SwarmLink {
    client: kiln_adapter_swarm::SwarmClient,
    own_address: String,
    window: std::sync::Mutex<Option<(u64, std::sync::Arc<[kiln_adapter_swarm::Article]>)>>,
}

impl SwarmLink {
    /// # Errors
    /// Returns the swarm configuration diagnostic.
    pub fn new(config: &kiln_adapter_swarm::SwarmConfig) -> Result<Self, String> {
        Ok(Self {
            client: kiln_adapter_swarm::SwarmClient::new(config.clone())?,
            own_address: kiln_impl_core::swarm::from_address(&config.from).to_ascii_lowercase(),
            window: std::sync::Mutex::new(None),
        })
    }

    #[must_use]
    pub fn own_address(&self) -> &str {
        &self.own_address
    }

    /// Read the newest window now.
    ///
    /// # Errors
    /// Returns the read failure; a failed read is never an empty window.
    pub fn refresh(
        &self,
        now_ms: u64,
    ) -> Result<std::sync::Arc<[kiln_adapter_swarm::Article]>, String> {
        let limit = self.client.config().read_limit;
        let articles: std::sync::Arc<[kiln_adapter_swarm::Article]> = self
            .client
            .read_recent(limit)
            .map_err(|failure| format!("swarm read failed: {}", failure.detail))?
            .into();
        if let Ok(mut window) = self.window.lock() {
            *window = Some((now_ms, articles.clone()));
        }
        Ok(articles)
    }

    /// The newest window: reused while fresh, re-read otherwise, and the last
    /// good window while it is younger than [`WINDOW_MAX_AGE_MS`].
    ///
    /// # Errors
    /// Returns the read failure when no window is recent enough.
    pub fn articles(
        &self,
        now_ms: u64,
    ) -> Result<std::sync::Arc<[kiln_adapter_swarm::Article]>, String> {
        let cached = self.window.lock().ok().and_then(|window| window.clone());
        if let Some((read_ms, articles)) = &cached
            && now_ms.saturating_sub(*read_ms) < WINDOW_REFRESH_MS
        {
            return Ok(articles.clone());
        }
        match self.refresh(now_ms) {
            Ok(articles) => Ok(articles),
            Err(error) => match cached {
                Some((read_ms, articles)) if now_ms.saturating_sub(read_ms) < WINDOW_MAX_AGE_MS => {
                    Ok(articles)
                }
                Some(_) | None => Err(error),
            },
        }
    }

    /// Open claims of other authors in the newest window.
    ///
    /// # Errors
    /// Returns the read failure.
    pub fn foreign(&self, now_ms: u64) -> Result<Vec<kiln_fleet_core::ForeignClaim>, String> {
        Ok(self.foreign_in(&self.articles(now_ms)?, now_ms))
    }

    pub(crate) fn foreign_in(
        &self,
        articles: &[kiln_adapter_swarm::Article],
        now_ms: u64,
    ) -> Vec<kiln_fleet_core::ForeignClaim> {
        super::filter::foreign_claims(articles, &self.own_address, now_ms)
    }

    /// Post one fleet article.
    #[must_use]
    pub fn post(&self, effect: &kiln_fleet_core::ClaimEffect) -> kiln_adapter_swarm::PostReceipt {
        let (subject, references, body) = match effect {
            kiln_fleet_core::ClaimEffect::PostClaim { subject, body, .. } => (subject, None, body),
            kiln_fleet_core::ClaimEffect::PostRelease {
                subject,
                references,
                body,
                ..
            } => (subject, references.as_deref(), body),
            kiln_fleet_core::ClaimEffect::CarveNotice { .. }
            | kiln_fleet_core::ClaimEffect::WaiterPing { .. } => {
                return kiln_adapter_swarm::PostReceipt {
                    outcome: kiln_adapter_swarm::PostOutcome::Rejected,
                    detail: Some(
                        "carve and waiter notices are not claim mirror articles".to_owned(),
                    ),
                    message_id: None,
                };
            }
        };
        self.client.post(subject, references, body)
    }

    /// Post a free-form article to `group`. The swarm client admits claim
    /// subjects only, so decisions run the same pinned client, environment
    /// and bounds directly.
    ///
    /// # Errors
    /// Returns a bounded diagnostic; an unknown outcome is not retried.
    pub fn post_article(&self, group: &str, subject: &str, body: &str) -> Result<(), String> {
        if body.len() > MAX_DECISION_BODY_BYTES
            || subject.bytes().any(|byte| byte.is_ascii_control())
            || body
                .bytes()
                .any(|byte| byte.is_ascii_control() && byte != b'\n')
        {
            return Err("decision article is oversized or has control characters".to_owned());
        }
        let config = self.client.config();
        let mut args: Vec<std::ffi::OsString> =
            vec!["--state-dir".into(), config.state_dir.clone().into()];
        if let Some(file) = &config.config_file {
            args.extend(["--config".into(), file.clone().into_os_string()]);
        }
        if let Some(server) = &config.server {
            args.extend(["--server".into(), server.into()]);
        }
        if config.no_relays {
            args.push("--no-relays".into());
        }
        args.extend([
            "post".into(),
            "--group".into(),
            group.into(),
            "--subject".into(),
            subject.into(),
        ]);
        let mut child = crate::exec::Child::new(
            &config.executable,
            &config.state_dir,
            config.timeout_ms,
            config.max_output_bytes,
        )
        .args(args)
        .input(body.as_bytes().to_vec());
        for (name, value) in config.child_environment() {
            child = child.env(name, value);
        }
        child.run()?.require_success().map(|_| ())
    }
}
