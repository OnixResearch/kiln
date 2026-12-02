//! Configuration for opt-in Linear claim mirroring.

const fn default_mirror_timeout_ms() -> u64 {
    super::DEFAULT_MIRROR_TIMEOUT_MS
}

/// Opt-in configuration for mirroring Kiln claims into Linear.
///
/// Disabled (`enabled: false`) by default.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearMirrorConfig {
    #[serde(default = "crate::defaults::false_value")]
    pub enabled: bool,
    /// Linear GraphQL API endpoint (defaults to `https://api.linear.app/graphql`).
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub endpoint: Option<String>,
    /// Absolute path to the Linear API key file (never logged or serialized into state).
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_file: Option<std::path::PathBuf>,
    /// HTTP timeout per GraphQL call in milliseconds (`1..=60_000`).
    #[serde(default = "default_mirror_timeout_ms")]
    pub timeout_ms: u64,
    /// Linear workflow state ID or exact state name for claimed issues (e.g., `"In Progress"`).
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub in_progress_state: Option<String>,
    /// Linear workflow state ID or exact state name for handed-off issues (e.g., `"In Review"`).
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub in_review_state: Option<String>,
    /// Linear workflow state ID or exact state name when a claim is released/expired without handoff (e.g., `"Todo"`).
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub todo_state: Option<String>,
    /// Optional Linear label ID (UUID) attached when a claim is granted.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub claim_label_id: Option<String>,
    /// Optional uppercase team key allowlist (e.g., `["ENG"]`). Empty mirrors all valid identifiers.
    #[serde(
        default = "crate::defaults::empty_set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub team_keys: std::collections::BTreeSet<String>,
}

impl Default for LinearMirrorConfig {
    fn default() -> Self {
        Self::disabled()
    }
}

impl LinearMirrorConfig {
    /// Construct a disabled mirror configuration with explicit defaults.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            endpoint: None,
            secret_file: None,
            timeout_ms: super::DEFAULT_MIRROR_TIMEOUT_MS,
            in_progress_state: None,
            in_review_state: None,
            todo_state: None,
            claim_label_id: None,
            team_keys: std::collections::BTreeSet::new(),
        }
    }

    /// Effective endpoint URL (defaults to [`crate::DEFAULT_LINEAR_ENDPOINT`]).
    #[must_use]
    pub fn effective_endpoint(&self) -> &str {
        self.endpoint
            .as_deref()
            .unwrap_or(crate::DEFAULT_LINEAR_ENDPOINT)
    }

    /// Validate the mirror config. Disabled configs always succeed.
    pub fn validate(&self) -> kiln_provider_api::PortResult<()> {
        if !self.enabled {
            return Ok(());
        }
        self.validate_secret_and_endpoint()?;
        self.validate_states_and_filters()
    }

    fn validate_secret_and_endpoint(&self) -> kiln_provider_api::PortResult<()> {
        let secret_file = self.secret_file.as_ref().ok_or_else(|| {
            crate::domain(
                "linear_mirror_secret_file",
                "linear_mirror.secret_file",
                "enabled Linear claim mirror requires an absolute secret_file path",
            )
        })?;
        if !secret_file.is_absolute()
            || secret_file
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || secret_file.to_string_lossy().chars().any(char::is_control)
        {
            return Err(crate::domain(
                "linear_mirror_secret_file",
                "linear_mirror.secret_file",
                "Linear mirror secret_file must be a clean absolute path",
            ));
        }
        crate::validate_endpoint_url(self.effective_endpoint())?;
        if self.timeout_ms == 0 || self.timeout_ms > super::MAX_MIRROR_TIMEOUT_MS {
            return Err(crate::domain(
                "linear_mirror_timeout",
                "linear_mirror.timeout_ms",
                "Linear mirror timeout_ms must be in 1..=60000",
            ));
        }
        Ok(())
    }

    fn validate_states_and_filters(&self) -> kiln_provider_api::PortResult<()> {
        for (field, value) in [
            ("linear_mirror.in_progress_state", &self.in_progress_state),
            ("linear_mirror.in_review_state", &self.in_review_state),
            ("linear_mirror.todo_state", &self.todo_state),
        ] {
            let Some(state) = value.as_deref() else {
                return Err(crate::domain(
                    "linear_mirror_state_missing",
                    field,
                    &format!("enabled Linear claim mirror requires {field}"),
                ));
            };
            if !crate::rules::verify::valid_filter_value(state)
                || state.len() > super::MAX_MIRROR_STATE_BYTES
            {
                return Err(crate::domain(
                    "linear_mirror_state_invalid",
                    field,
                    &format!("{field} is empty, oversized, or malformed"),
                ));
            }
        }
        if let Some(label_id) = &self.claim_label_id
            && !crate::rules::verify::bounded_id(label_id, super::MAX_MIRROR_STATE_BYTES)
        {
            return Err(crate::domain(
                "linear_mirror_label_id",
                "linear_mirror.claim_label_id",
                "Linear mirror claim_label_id is empty, oversized, or malformed",
            ));
        }
        if self.team_keys.len() > crate::policy::MAX_FILTER_ENTRIES
            || self.team_keys.iter().any(|key| !crate::valid_team_key(key))
        {
            return Err(crate::domain(
                "linear_mirror_team_keys",
                "linear_mirror.team_keys",
                "Linear mirror team_keys contains malformed entries or exceeds bound",
            ));
        }
        Ok(())
    }
}
