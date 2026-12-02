//! Thin imperative HTTP client for Kiln Fleet `/v1/*` endpoints.

/// Bounded HTTP client for Kiln Fleet backed by `ureq`.
#[derive(Clone)]
pub struct KilnFleetHttpClient {
    base_url: String,
    bearer_token: Option<crate::settings::ApiKey>,
    max_response_bytes: u32,
    agent: ureq::Agent,
    watch_agent: ureq::Agent,
}

impl std::fmt::Debug for KilnFleetHttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KilnFleetHttpClient")
            .field("base_url", &self.base_url)
            .field("has_token", &self.bearer_token.is_some())
            .finish_non_exhaustive()
    }
}

impl KilnFleetHttpClient {
    /// Construct a bounded Kiln Fleet HTTP client.
    ///
    /// Loopback plain HTTP is permitted for local/tailnet sidecar setups;
    /// remote non-loopback hosts require HTTPS.
    ///
    /// # Errors
    /// Returns a diagnostic if `server_url` is invalid or `token_file` cannot be read.
    pub fn new(
        server_url: &str,
        token_file: Option<&std::path::Path>,
        request_timeout_ms: u64,
        watch_wait_ms: u64,
        max_response_bytes: u64,
    ) -> Result<Self, String> {
        crate::settings::validate_site_url(server_url, true)
            .map(|_url| ())
            .map_err(|err| err.to_string())?;
        let bearer_token = match token_file {
            Some(path) => Some(super::io::load_secret_file(path).map_err(|err| err.to_string())?),
            None => None,
        };
        let req_timeout = std::time::Duration::from_millis(request_timeout_ms);
        let watch_timeout =
            std::time::Duration::from_millis(watch_wait_ms.saturating_add(request_timeout_ms));
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(req_timeout)
            .timeout_read(req_timeout)
            .timeout_write(req_timeout)
            .redirects(0)
            .build();
        let watch_agent = ureq::AgentBuilder::new()
            .timeout_connect(req_timeout)
            .timeout_read(watch_timeout)
            .timeout_write(req_timeout)
            .redirects(0)
            .build();

        let max_response_bytes = u32::try_from(max_response_bytes)
            .map_err(|_| "max_response_bytes exceeds supported u32 bound".to_owned())?;
        Ok(Self {
            base_url: server_url.trim_end_matches('/').to_owned(),
            bearer_token,
            max_response_bytes,
            agent,
            watch_agent,
        })
    }

    fn execute(
        &self,
        agent: &ureq::Agent,
        method: &str,
        path_and_query: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, serde_json::Value), String> {
        let url = format!("{}{}", self.base_url, path_and_query);
        let mut req = agent
            .request(method, &url)
            .set("Accept", "application/json")
            .set("User-Agent", "kiln-zulip-bridge/0.1.0");
        if let Some(token) = &self.bearer_token {
            req = req.set("Authorization", &format!("Bearer {}", token.expose()));
        }
        let response = match body {
            Some(payload) => req
                .set("Content-Type", "application/json")
                .send_json(payload.clone()),
            None => req.call(),
        };
        let (status, resp) = match response {
            Ok(resp) => (resp.status(), resp),
            Err(ureq::Error::Status(status, resp)) => (status, resp),
            Err(ureq::Error::Transport(err)) => {
                return Err(format!("kiln fleet transport error: {err}"));
            }
        };
        let raw = super::io::read_bounded_body(resp, self.max_response_bytes)
            .map_err(|e| e.to_string())?;
        let json_val = serde_json::from_slice(&raw)
            .unwrap_or_else(|_| serde_json::json!({ "raw": String::from_utf8_lossy(&raw) }));
        Ok((status, json_val))
    }
}

impl super::traits::KilnFleetTransport for KilnFleetHttpClient {
    fn call_json(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<(u16, serde_json::Value), String> {
        self.execute(&self.agent, method, path_and_query, body)
    }

    fn watch_since(
        &self,
        since_rv: u64,
        wait_ms: u64,
    ) -> Result<super::traits::WatchPollOutcome, String> {
        let path = format!("/v1/watch?since={since_rv}&format=json&wait_ms={wait_ms}");
        let (status, body) = self.execute(&self.watch_agent, "GET", &path, None)?;
        if status == 410 {
            let current_head_rv = body
                .get("current_head_rv")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(since_rv);
            return Ok(super::traits::WatchPollOutcome::ResyncRequired { current_head_rv });
        }
        if !(200..=299).contains(&status) {
            return Err(format!("kiln fleet /v1/watch returned HTTP {status}"));
        }
        let head_rv = body
            .get("head_rv")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(since_rv);
        let events_val = body
            .get("events")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        let events: Vec<kiln_fleet_core::watch::WatchEvent> = serde_json::from_value(events_val)
            .map_err(|err| format!("invalid /v1/watch events payload: {err}"))?;
        Ok(super::traits::WatchPollOutcome::Events { head_rv, events })
    }
}
