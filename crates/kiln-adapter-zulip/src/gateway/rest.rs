//! Bounded `ureq` HTTP client for Zulip REST API v1.

/// Bounded HTTP client for Zulip REST API v1 backed by `ureq`.
#[derive(Clone)]
pub struct ZulipHttpClient {
    config: crate::settings::ZulipAdapterConfig,
    base_url: String,
    auth: crate::protocol::AuthHeader,
    agent: ureq::Agent,
    long_poll_agent: ureq::Agent,
}

impl std::fmt::Debug for ZulipHttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZulipHttpClient")
            .field("base_url", &self.base_url)
            .field("bot_email", &self.config.bot_email)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

impl ZulipHttpClient {
    /// Construct a client by validating `config` and loading `config.api_key_file`.
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] if configuration validation or secret-file load fails.
    pub fn from_config(
        config: crate::settings::ZulipAdapterConfig,
    ) -> Result<Self, crate::protocol::ZulipError> {
        config
            .validate()
            .map_err(|err| crate::protocol::ZulipError::InvalidInput {
                field: err.field,
                detail: err.message,
            })?;
        let api_key = super::io::load_secret_file(&config.api_key_file)?;
        Self::with_api_key(config, &api_key)
    }

    /// Construct a client with an already-loaded [`crate::settings::ApiKey`].
    ///
    /// # Errors
    /// Returns [`crate::protocol::ZulipError`] if `config.validate()` fails.
    pub fn with_api_key(
        config: crate::settings::ZulipAdapterConfig,
        api_key: &crate::settings::ApiKey,
    ) -> Result<Self, crate::protocol::ZulipError> {
        config
            .validate()
            .map_err(|err| crate::protocol::ZulipError::InvalidInput {
                field: err.field,
                detail: err.message,
            })?;
        let base_url = config.normalized_site_url();
        let auth = crate::protocol::AuthHeader::from_basic(&config.bot_email, api_key);
        let request_timeout = std::time::Duration::from_millis(config.limits.request_timeout_ms);
        let long_poll_timeout =
            std::time::Duration::from_millis(config.limits.long_poll_timeout_ms);

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(request_timeout)
            .timeout_read(request_timeout)
            .timeout_write(request_timeout)
            .redirects(0)
            .build();
        let long_poll_agent = ureq::AgentBuilder::new()
            .timeout_connect(request_timeout)
            .timeout_read(long_poll_timeout)
            .timeout_write(request_timeout)
            .redirects(0)
            .build();

        Ok(Self {
            config,
            base_url,
            auth,
            agent,
            long_poll_agent,
        })
    }

    #[must_use]
    pub fn config(&self) -> &crate::settings::ZulipAdapterConfig {
        &self.config
    }

    fn execute_with_retry(
        &self,
        req: &crate::protocol::EncodedZulipRequest,
        use_long_poll: bool,
    ) -> Result<serde_json::Value, crate::protocol::ZulipError> {
        let max_attempts = self.config.retry.max_retries.saturating_add(1);
        for attempt in 0..max_attempts {
            match self.execute_once(req, use_long_poll) {
                Ok(value) => return Ok(value),
                Err(error) => {
                    match crate::protocol::classify_retry(&error, attempt, &self.config.retry) {
                        crate::protocol::RetryDecision::RetryAfter { delay_ms } => {
                            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                        }
                        crate::protocol::RetryDecision::ReregisterQueue
                        | crate::protocol::RetryDecision::GiveUp => return Err(error),
                    }
                }
            }
        }
        Err(crate::protocol::ZulipError::Transport {
            detail: "retry budget exhausted".to_owned(),
        })
    }

    fn execute_once(
        &self,
        req: &crate::protocol::EncodedZulipRequest,
        use_long_poll: bool,
    ) -> Result<serde_json::Value, crate::protocol::ZulipError> {
        let url = format!("{}{}", self.base_url, req.path_and_query);
        let agent = if use_long_poll {
            &self.long_poll_agent
        } else {
            &self.agent
        };
        let mut http_req = agent
            .request(req.method.as_str(), &url)
            .set("Authorization", self.auth.expose())
            .set("Accept", "application/json")
            .set("User-Agent", "kiln-adapter-zulip/0.1.0");

        let response = match req.method {
            crate::protocol::HttpVerb::Get => http_req.call(),
            crate::protocol::HttpVerb::Post
            | crate::protocol::HttpVerb::Patch
            | crate::protocol::HttpVerb::Delete => {
                http_req = http_req.set("Content-Type", "application/x-www-form-urlencoded");
                http_req.send_string(&req.encoded_form_body())
            }
        };

        let (status, resp) = match response {
            Ok(resp) => (resp.status(), resp),
            Err(ureq::Error::Status(status, resp)) => (status, resp),
            Err(ureq::Error::Transport(transport)) => {
                return Err(crate::protocol::ZulipError::Transport {
                    detail: transport.to_string(),
                });
            }
        };

        let retry_after = resp.header("retry-after").map(str::to_owned);
        let body = super::io::read_bounded_body(resp, self.config.limits.max_response_bytes)?;
        crate::protocol::classify_http_response(status, retry_after.as_deref(), &body)
    }
}

impl super::traits::ZulipMessageTransport for ZulipHttpClient {
    fn send_stream_message(
        &self,
        stream: &str,
        topic: &str,
        content: &str,
    ) -> Result<crate::protocol::SendMessageResponse, crate::protocol::ZulipError> {
        let req = crate::protocol::encode_send_stream_message(
            stream,
            topic,
            content,
            &self.config.limits,
            &self.config.topics,
        )?;
        let value = self.execute_with_retry(&req, false)?;
        crate::protocol::decode_send_message_response(&value)
    }

    fn send_direct_message(
        &self,
        to_emails: &[String],
        content: &str,
    ) -> Result<crate::protocol::SendMessageResponse, crate::protocol::ZulipError> {
        let req =
            crate::protocol::encode_send_direct_message(to_emails, content, &self.config.limits)?;
        let value = self.execute_with_retry(&req, false)?;
        crate::protocol::decode_send_message_response(&value)
    }

    fn edit_message(
        &self,
        message_id: u64,
        new_content: Option<&str>,
        new_topic: Option<&str>,
    ) -> Result<(), crate::protocol::ZulipError> {
        let req = crate::protocol::encode_edit_message(
            message_id,
            new_content,
            new_topic,
            &self.config.limits,
            &self.config.topics,
        )?;
        self.execute_with_retry(&req, false).map(|_val| ())
    }

    fn fetch_messages(
        &self,
        anchor: &str,
        num_before: u32,
        num_after: u32,
        narrow: &[crate::protocol::NarrowTerm],
    ) -> Result<crate::protocol::FetchMessagesResponse, crate::protocol::ZulipError> {
        let req = crate::protocol::encode_fetch_messages(
            anchor,
            num_before,
            num_after,
            narrow,
            &self.config.limits,
        )?;
        let value = self.execute_with_retry(&req, false)?;
        let max_batch = u32::from(self.config.limits.max_event_batch);
        crate::protocol::decode_fetch_messages_response(&value, max_batch)
    }

    fn add_reaction(
        &self,
        message_id: u64,
        emoji_name: &str,
    ) -> Result<(), crate::protocol::ZulipError> {
        self.execute_unit(crate::protocol::encode_add_reaction(
            message_id, emoji_name,
        )?)
    }

    fn remove_reaction(
        &self,
        message_id: u64,
        emoji_name: &str,
    ) -> Result<(), crate::protocol::ZulipError> {
        self.execute_unit(crate::protocol::encode_remove_reaction(
            message_id, emoji_name,
        )?)
    }
}

impl ZulipHttpClient {
    fn execute_unit(
        &self,
        req: crate::protocol::EncodedZulipRequest,
    ) -> Result<(), crate::protocol::ZulipError> {
        self.execute_with_retry(&req, false).map(|_val| ())
    }
}

impl super::traits::ZulipEventTransport for ZulipHttpClient {
    fn register_queue(
        &self,
        event_types: &[&str],
        narrow: &[crate::protocol::NarrowTerm],
    ) -> Result<crate::protocol::RegisterQueueResponse, crate::protocol::ZulipError> {
        let req = crate::protocol::encode_register_queue(event_types, narrow)?;
        let value = self.execute_with_retry(&req, false)?;
        crate::protocol::decode_register_queue_response(&value)
    }

    fn get_events(
        &self,
        queue_id: &str,
        last_event_id: i64,
        dont_block: bool,
    ) -> Result<crate::protocol::EventsResponse, crate::protocol::ZulipError> {
        let req = crate::protocol::encode_get_events(queue_id, last_event_id, dont_block)?;
        let value = self.execute_with_retry(&req, !dont_block)?;
        let max_batch = u32::from(self.config.limits.max_event_batch);
        crate::protocol::decode_events_response(&value, max_batch)
    }
}
