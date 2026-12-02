//! Limits, retry policy, and root operator configuration profile.

/// Named transport, payload, and deduplication limits.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    #[serde(default = "super::values::default_max_message_bytes")]
    pub max_message_bytes: u16,
    #[serde(default = "super::values::default_max_event_batch")]
    pub max_event_batch: u16,
    #[serde(default = "super::values::default_max_response_bytes")]
    pub max_response_bytes: u32,
    #[serde(default = "super::values::default_request_timeout_ms")]
    pub request_timeout_ms: u64,
    #[serde(default = "super::values::default_long_poll_timeout_ms")]
    pub long_poll_timeout_ms: u64,
    #[serde(default = "super::values::default_watch_wait_ms")]
    pub watch_wait_ms: u64,
    #[serde(default = "super::values::default_dedup_capacity")]
    pub dedup_capacity: u16,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: super::values::default_max_message_bytes(),
            max_event_batch: super::values::default_max_event_batch(),
            max_response_bytes: super::values::default_max_response_bytes(),
            request_timeout_ms: super::values::default_request_timeout_ms(),
            long_poll_timeout_ms: super::values::default_long_poll_timeout_ms(),
            watch_wait_ms: super::values::default_watch_wait_ms(),
            dedup_capacity: super::values::default_dedup_capacity(),
        }
    }
}

impl LimitsConfig {
    /// Validate every numeric limit against named bounds.
    ///
    /// # Errors
    /// Returns [`super::ConfigError`] when any bound is out of range.
    pub fn validate(&self) -> Result<(), super::sections::ConfigError> {
        check_u64_range(
            "limits.max_message_bytes",
            u64::from(self.max_message_bytes),
            u64::from(super::values::MIN_MESSAGE_BYTES),
            u64::from(super::values::MAX_MESSAGE_BYTES_LIMIT),
        )?;
        check_u64_range(
            "limits.max_event_batch",
            u64::from(self.max_event_batch),
            1,
            u64::from(super::values::MAX_EVENT_BATCH_LIMIT),
        )?;
        check_u64_range(
            "limits.max_response_bytes",
            u64::from(self.max_response_bytes),
            u64::from(super::values::MIN_RESPONSE_BYTES),
            u64::from(super::values::MAX_RESPONSE_BYTES_LIMIT),
        )?;
        check_u64_range(
            "limits.request_timeout_ms",
            self.request_timeout_ms,
            super::values::MIN_REQUEST_TIMEOUT_MS,
            super::values::MAX_REQUEST_TIMEOUT_MS,
        )?;
        check_u64_range(
            "limits.long_poll_timeout_ms",
            self.long_poll_timeout_ms,
            super::values::MIN_LONG_POLL_TIMEOUT_MS,
            super::values::MAX_LONG_POLL_TIMEOUT_MS,
        )?;
        check_u64_range(
            "limits.watch_wait_ms",
            self.watch_wait_ms,
            super::values::MIN_WATCH_WAIT_MS,
            super::values::MAX_WATCH_WAIT_MS,
        )?;
        check_u64_range(
            "limits.dedup_capacity",
            u64::from(self.dedup_capacity),
            u64::from(super::values::MIN_DEDUP_CAPACITY),
            u64::from(super::values::MAX_DEDUP_CAPACITY),
        )?;
        Ok(())
    }
}

/// Bounded retry and rate-limit backoff policy.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicyConfig {
    #[serde(default = "super::values::default_max_retries")]
    pub max_retries: u32,
    #[serde(default = "super::values::default_base_backoff_ms")]
    pub base_backoff_ms: u64,
    #[serde(default = "super::values::default_max_backoff_ms")]
    pub max_backoff_ms: u64,
    #[serde(default = "super::values::default_true")]
    pub respect_retry_after: bool,
}

impl Default for RetryPolicyConfig {
    fn default() -> Self {
        Self {
            max_retries: super::values::default_max_retries(),
            base_backoff_ms: super::values::default_base_backoff_ms(),
            max_backoff_ms: super::values::default_max_backoff_ms(),
            respect_retry_after: true,
        }
    }
}

impl RetryPolicyConfig {
    /// Validate retry count and backoff window invariants.
    ///
    /// # Errors
    /// Returns [`super::ConfigError`] on out-of-range retry/backoff settings.
    pub fn validate(&self) -> Result<(), super::sections::ConfigError> {
        if self.max_retries > super::values::MAX_RETRIES_LIMIT {
            return Err(super::sections::ConfigError::new(
                "retry.max_retries",
                format!("must be at most {}", super::values::MAX_RETRIES_LIMIT),
            ));
        }
        check_u64_range(
            "retry.base_backoff_ms",
            self.base_backoff_ms,
            super::values::MIN_BASE_BACKOFF_MS,
            super::values::MAX_BASE_BACKOFF_MS,
        )?;
        check_u64_range(
            "retry.max_backoff_ms",
            self.max_backoff_ms,
            super::values::MIN_MAX_BACKOFF_MS,
            super::values::MAX_MAX_BACKOFF_MS,
        )?;
        if self.base_backoff_ms > self.max_backoff_ms {
            return Err(super::sections::ConfigError::new(
                "retry.base_backoff_ms",
                "base_backoff_ms must not exceed max_backoff_ms",
            ));
        }
        Ok(())
    }
}

/// Complete operator configuration for `kiln-adapter-zulip`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZulipAdapterConfig {
    #[serde(default = "super::values::default_schema")]
    pub schema: String,
    #[serde(default = "super::values::default_true")]
    pub enabled: bool,
    /// Zulip server base URL (e.g. `https://chat.onix.dev`).
    pub site_url: String,
    /// Permit plain HTTP strictly for loopback hosts (`localhost`, `127.0.0.1`, `[::1]`).
    #[serde(default = "super::values::default_false")]
    pub allow_insecure_local_http: bool,
    /// Bot account email used for HTTP Basic auth and self-message loop suppression.
    pub bot_email: String,
    /// Absolute path to the file containing the Zulip bot API key.
    pub api_key_file: std::path::PathBuf,
    #[serde(default)]
    pub streams: super::sections::StreamRoutingConfig,
    #[serde(default)]
    pub topics: super::sections::TopicFormattingConfig,
    /// Fail-closed read-access sender allowlist (emails normalized case-insensitively).
    #[serde(default = "super::values::default_empty_string_set")]
    pub allowed_senders: std::collections::BTreeSet<String>,
    /// Fail-closed admin write-access sender allowlist (implicitly also permitted read commands).
    #[serde(default = "super::values::default_empty_string_set")]
    pub admin_senders: std::collections::BTreeSet<String>,
    #[serde(default = "super::values::default_command_prefix")]
    pub command_prefix: String,
    #[serde(default = "super::values::default_mention_trigger")]
    pub mention_trigger: String,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub retry: RetryPolicyConfig,
}

impl ZulipAdapterConfig {
    /// Parse a JSON byte slice and validate the configuration without performing I/O.
    ///
    /// # Errors
    /// Returns [`super::ConfigError`] for malformed JSON, unknown fields, or invalid values.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, super::sections::ConfigError> {
        let config: Self = serde_json::from_slice(bytes).map_err(|err| {
            super::sections::ConfigError::new("config", format!("JSON decode failed: {err}"))
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Validate every configuration field without contacting Zulip or reading secret files.
    ///
    /// # Errors
    /// Returns [`super::ConfigError`] for any policy or bound violation.
    pub fn validate(&self) -> Result<(), super::sections::ConfigError> {
        if self.schema != super::values::ZULIP_CONFIG_SCHEMA {
            return Err(super::sections::ConfigError::new(
                "schema",
                format!(
                    "expected `{}`, got `{}`",
                    super::values::ZULIP_CONFIG_SCHEMA,
                    self.schema
                ),
            ));
        }
        super::checks::validate_site_url(&self.site_url, self.allow_insecure_local_http)?;
        super::checks::validate_email("bot_email", &self.bot_email)?;
        if !self.api_key_file.is_absolute() {
            return Err(super::sections::ConfigError::new(
                "api_key_file",
                "must be an absolute filesystem path",
            ));
        }
        self.streams.validate()?;
        self.topics.validate()?;
        self.limits.validate()?;
        self.retry.validate()?;
        super::checks::validate_trigger("command_prefix", &self.command_prefix)?;
        super::checks::validate_trigger("mention_trigger", &self.mention_trigger)?;
        super::checks::validate_allowlist("allowed_senders", &self.allowed_senders)?;
        super::checks::validate_allowlist("admin_senders", &self.admin_senders)?;
        Ok(())
    }

    /// Return the normalized site URL without trailing slashes.
    #[must_use]
    pub fn normalized_site_url(&self) -> String {
        self.site_url.trim_end_matches('/').to_owned()
    }

    /// Return `true` when `sender_email` matches this bridge's own `bot_email`.
    #[must_use]
    pub fn is_self_sender(&self, sender_email: &str) -> bool {
        self.bot_email.eq_ignore_ascii_case(sender_email.trim())
    }

    /// Classify `sender_email` into its effective [`super::SenderRole`] (fail-closed).
    #[must_use]
    pub fn sender_role(&self, sender_email: &str) -> super::sections::SenderRole {
        let normalized = sender_email.trim();
        if normalized.is_empty() {
            return super::sections::SenderRole::Unauthorized;
        }
        if self.is_self_sender(normalized) {
            return super::sections::SenderRole::SelfBot;
        }
        if self
            .admin_senders
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
        {
            return super::sections::SenderRole::Admin;
        }
        if self
            .allowed_senders
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
        {
            return super::sections::SenderRole::AllowedReader;
        }
        super::sections::SenderRole::Unauthorized
    }
}

fn check_u64_range(
    field: &'static str,
    value: u64,
    min: u64,
    max: u64,
) -> Result<(), super::sections::ConfigError> {
    if !(min..=max).contains(&value) {
        return Err(super::sections::ConfigError::new(
            field,
            format!("must be within {min}..={max}"),
        ));
    }
    Ok(())
}
