//! Error, secret credential, sender role, stream routing, and topic formatting sections.

/// Configuration validation error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigError {
    pub field: &'static str,
    pub message: String,
}

impl ConfigError {
    #[must_use]
    pub fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid {}: {}", self.field, self.message)
    }
}

impl std::error::Error for ConfigError {}

/// Secret API key or bearer token loaded from a file on disk.
///
/// Zeroized on drop, never serialized, and always redacted in `Debug`/`Display`.
#[derive(Clone, Eq, PartialEq)]
pub struct ApiKey(zeroize::Zeroizing<String>);

impl ApiKey {
    /// Validate and wrap raw secret text read from disk (trimmed of trailing newlines).
    ///
    /// # Errors
    /// Returns [`ConfigError`] when empty, multi-line, containing control
    /// characters, or exceeding [`super::MAX_API_KEY_BYTES`].
    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::new("api_key", "secret must not be empty"));
        }
        if trimmed.len() > super::values::MAX_API_KEY_BYTES {
            return Err(ConfigError::new(
                "api_key",
                format!(
                    "secret exceeds maximum length of {} bytes",
                    super::values::MAX_API_KEY_BYTES
                ),
            ));
        }
        if trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(ConfigError::new(
                "api_key",
                "secret must be a single token free of whitespace and control characters",
            ));
        }
        Ok(Self(zeroize::Zeroizing::new(trimmed.to_owned())))
    }

    /// Expose the raw secret strictly for outbound HTTP header construction.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl std::fmt::Display for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Sender authorization tier evaluated fail-closed against allowlists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SenderRole {
    /// The bridge's own bot email — always ignored to prevent reply loops.
    SelfBot,
    /// Explicitly listed in `admin_senders` — read and write commands permitted.
    Admin,
    /// Explicitly listed in `allowed_senders` — read commands and intake permitted.
    AllowedReader,
    /// Not listed in any allowlist — denied fail-closed.
    Unauthorized,
}

/// Zulip stream routing table for mirrored Kiln domains.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamRoutingConfig {
    #[serde(default = "super::values::default_claims_stream")]
    pub claims_stream: String,
    #[serde(default = "super::values::default_announce_stream")]
    pub announce_stream: String,
    #[serde(default = "super::values::default_general_stream")]
    pub general_stream: String,
    #[serde(default = "super::values::default_swarms_stream")]
    pub swarms_stream: String,
    #[serde(default = "super::values::default_merge_train_stream")]
    pub merge_train_stream: String,
    #[serde(default = "super::values::default_intake_stream")]
    pub intake_stream: String,
}

impl Default for StreamRoutingConfig {
    fn default() -> Self {
        Self {
            claims_stream: super::values::default_claims_stream(),
            announce_stream: super::values::default_announce_stream(),
            general_stream: super::values::default_general_stream(),
            swarms_stream: super::values::default_swarms_stream(),
            merge_train_stream: super::values::default_merge_train_stream(),
            intake_stream: super::values::default_intake_stream(),
        }
    }
}

impl StreamRoutingConfig {
    /// Validate every configured stream name.
    ///
    /// # Errors
    /// Returns [`ConfigError`] when any stream name is empty, oversized, or
    /// contains control characters.
    pub fn validate(&self) -> Result<(), ConfigError> {
        for (field, name) in [
            ("streams.claims_stream", self.claims_stream.as_str()),
            ("streams.announce_stream", self.announce_stream.as_str()),
            ("streams.general_stream", self.general_stream.as_str()),
            ("streams.swarms_stream", self.swarms_stream.as_str()),
            (
                "streams.merge_train_stream",
                self.merge_train_stream.as_str(),
            ),
            ("streams.intake_stream", self.intake_stream.as_str()),
        ] {
            super::checks::validate_stream_name(field, name)?;
        }
        Ok(())
    }
}

/// Deterministic topic formatting and intake defaults.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicFormattingConfig {
    #[serde(default = "super::values::default_max_topic_bytes")]
    pub max_topic_bytes: u16,
    #[serde(default = "super::values::default_announce_topic")]
    pub announce_topic: String,
    #[serde(
        default = "super::values::default_none_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_intake_repo: Option<String>,
}

impl Default for TopicFormattingConfig {
    fn default() -> Self {
        Self {
            max_topic_bytes: super::values::default_max_topic_bytes(),
            announce_topic: super::values::default_announce_topic(),
            default_intake_repo: None,
        }
    }
}

impl TopicFormattingConfig {
    /// Validate topic limits and optional default intake repository.
    ///
    /// # Errors
    /// Returns [`ConfigError`] on out-of-range topic bounds or invalid repo slug.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(super::values::MIN_TOPIC_BYTES..=super::values::MAX_TOPIC_BYTES_LIMIT)
            .contains(&self.max_topic_bytes)
        {
            return Err(ConfigError::new(
                "topics.max_topic_bytes",
                format!(
                    "must be within {}..={}",
                    super::values::MIN_TOPIC_BYTES,
                    super::values::MAX_TOPIC_BYTES_LIMIT
                ),
            ));
        }
        super::checks::validate_bounded_line(
            "topics.announce_topic",
            &self.announce_topic,
            usize::from(self.max_topic_bytes),
        )?;
        if let Some(repo) = &self.default_intake_repo {
            kiln_fleet_core::wire_types::RepoSlug::parse(repo)
                .map_err(|msg| ConfigError::new("topics.default_intake_repo", msg))?;
        }
        Ok(())
    }
}
