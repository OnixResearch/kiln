//! Declarative trigger configuration (`ci-triggers.json`): typed scheduler
//! definitions plus the remote refs the pollers watch.

use kiln_ci_core::ci_scheduler::{SchedulerDefinition, SchedulerRule};
use kiln_ci_core::types::ExternalRef;

/// Smallest accepted poll interval.
pub const MIN_POLL_INTERVAL_MS: u64 = 1_000;
/// Largest accepted poll interval (one day).
pub const MAX_POLL_INTERVAL_MS: u64 = 86_400_000;
/// Bound on configured poll targets.
pub const MAX_POLL_TARGETS: usize = 64;
const MAX_REMOTE_BYTES: usize = 2_048;
const MAX_REPOSITORY_BYTES: usize = 256;
const MAX_REF_BYTES: usize = 256;
/// Bound on configured work targets (one per scheduler).
pub const MAX_WORK_TARGETS: usize = 256;
const DEFAULT_WORK_PRIORITY: u16 = 100;
const MAX_WORK_PRIORITY: u16 = 255;
const DEFAULT_WORK_BUDGET_ATTEMPTS: u32 = 3;
const MAX_WORK_BUDGET_ATTEMPTS: u32 = 10;
const MAX_WORK_PATHS: usize = 64;
const MAX_WORK_PATH_BYTES: usize = 512;
/// Bound on a configuration file.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// One remote ref a poller watches on behalf of ref schedulers.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollTarget {
    /// Repository identity, for example `OnixResearch/kiln`.
    pub repository: String,
    /// Git remote URL or path passed to `git ls-remote`.
    pub remote: String,
    /// Full ref, for example `refs/heads/main`.
    pub ref_name: String,
    pub interval_ms: u64,
    /// Ref schedulers fed by this target; empty feeds every ref scheduler.
    #[serde(default)]
    pub schedulers: Vec<String>,
}

impl PollTarget {
    /// Typed repository identity used as the cursor key.
    ///
    /// # Errors
    /// Returns a diagnostic when the repository text is not a valid identity.
    pub fn external_ref(&self) -> Result<ExternalRef, String> {
        ExternalRef::new("git", "repository", &self.repository)
            .map_err(|diagnostic| format!("repository `{}`: {}", self.repository, diagnostic.code))
    }

    fn validate(&self) -> Result<(), String> {
        let text_ok = |value: &str, max: usize| {
            !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
        };
        if !text_ok(&self.repository, MAX_REPOSITORY_BYTES) {
            return Err("poller repository must be non-empty control-free text".to_owned());
        }
        self.external_ref()?;
        if !text_ok(&self.remote, MAX_REMOTE_BYTES) || self.remote.starts_with('-') {
            return Err(format!(
                "poller remote for `{}` must be control-free text that does not start with `-`",
                self.repository
            ));
        }
        if !text_ok(&self.ref_name, MAX_REF_BYTES)
            || !self.ref_name.starts_with("refs/")
            || self.ref_name.chars().any(char::is_whitespace)
        {
            return Err(format!(
                "poller ref for `{}` must be a whitespace-free `refs/...` name",
                self.repository
            ));
        }
        if !(MIN_POLL_INTERVAL_MS..=MAX_POLL_INTERVAL_MS).contains(&self.interval_ms) {
            return Err(format!(
                "poller interval for `{}` must be within {MIN_POLL_INTERVAL_MS}..={MAX_POLL_INTERVAL_MS} ms",
                self.repository
            ));
        }
        Ok(())
    }
}

const fn default_work_priority() -> u16 {
    DEFAULT_WORK_PRIORITY
}

const fn default_work_budget_attempts() -> u32 {
    DEFAULT_WORK_BUDGET_ATTEMPTS
}

/// Where a scheduler's admitted starts become durable fleet work.
///
/// Poller and webhook deliveries name their repository themselves; ticks,
/// forces and dependent starts do not, so those schedulers MUST declare a
/// target (validation enforces it). A declared target also overrides the
/// repository of a delivery for its scheduler.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkTarget {
    /// Scheduler id this target serves.
    pub scheduler: String,
    /// Repository enrolled for implementation, for example `OnixResearch/kiln`.
    pub repository: String,
    /// Work queue priority, `1..=255`.
    #[serde(default = "default_work_priority")]
    pub priority: u16,
    /// Attempt budget, `1..=10`.
    #[serde(default = "default_work_budget_attempts")]
    pub budget_attempts: u32,
    /// Paths the work may touch; empty permits the repository's default scope.
    #[serde(default)]
    pub permitted_paths: Vec<String>,
}

impl WorkTarget {
    /// Default-priority target for a delivery that names its own `repository`.
    #[must_use]
    pub fn for_repository(scheduler: &str, repository: &str) -> Self {
        Self {
            scheduler: scheduler.to_owned(),
            repository: repository.to_owned(),
            priority: DEFAULT_WORK_PRIORITY,
            budget_attempts: DEFAULT_WORK_BUDGET_ATTEMPTS,
            permitted_paths: Vec::new(),
        }
    }

    fn validate(&self) -> Result<(), String> {
        let text_ok = |value: &str, max: usize| {
            !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
        };
        if !text_ok(&self.repository, MAX_REPOSITORY_BYTES) {
            return Err(format!(
                "work target for `{}` needs a non-empty control-free repository",
                self.scheduler
            ));
        }
        if !(1..=MAX_WORK_PRIORITY).contains(&self.priority) {
            return Err(format!(
                "work target priority for `{}` must be within 1..={MAX_WORK_PRIORITY}",
                self.scheduler
            ));
        }
        if !(1..=MAX_WORK_BUDGET_ATTEMPTS).contains(&self.budget_attempts) {
            return Err(format!(
                "work target budget for `{}` must be within 1..={MAX_WORK_BUDGET_ATTEMPTS}",
                self.scheduler
            ));
        }
        if self.permitted_paths.len() > MAX_WORK_PATHS
            || self
                .permitted_paths
                .iter()
                .any(|path| !text_ok(path, MAX_WORK_PATH_BYTES))
        {
            return Err(format!(
                "work target paths for `{}` exceed their bounds",
                self.scheduler
            ));
        }
        Ok(())
    }
}

/// Parsed and validated `ci-triggers.json`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerRuntimeConfig {
    #[serde(default)]
    pub schedulers: Vec<SchedulerDefinition>,
    #[serde(default)]
    pub pollers: Vec<PollTarget>,
    /// Durable work destination per scheduler; see [`WorkTarget`].
    #[serde(default)]
    pub work_targets: Vec<WorkTarget>,
}

impl TriggerRuntimeConfig {
    /// Load `path`; a missing file means the CI trigger component is not
    /// configured (`Ok(None)`), anything else unusable is an error.
    ///
    /// # Errors
    /// Returns a diagnostic for unreadable, oversized, malformed or invalid files.
    pub fn load(path: &std::path::Path) -> Result<Option<Self>, String> {
        use std::io::Read as _;
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("cannot open {}: {error}", path.display())),
        };
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_CONFIG_BYTES) {
            return Err(format!(
                "{} exceeds {MAX_CONFIG_BYTES} bytes",
                path.display()
            ));
        }
        Self::from_json(&bytes)
            .map(Some)
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    /// Parse and validate a configuration document.
    ///
    /// # Errors
    /// Returns a diagnostic for malformed JSON or an invalid declaration.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let config: Self = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        for definition in &self.schedulers {
            definition.admit().map_err(|diagnostic| {
                format!(
                    "scheduler `{}`: {}",
                    definition.id.as_str(),
                    diagnostic.code
                )
            })?;
        }
        if self.pollers.len() > MAX_POLL_TARGETS {
            return Err(format!(
                "at most {MAX_POLL_TARGETS} pollers may be configured"
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for target in &self.pollers {
            target.validate()?;
            if !seen.insert((target.repository.as_str(), target.ref_name.as_str())) {
                return Err(format!(
                    "poller for `{}` {} is declared twice",
                    target.repository, target.ref_name
                ));
            }
            for id in &target.schedulers {
                let is_ref_scheduler = self.schedulers.iter().any(|definition| {
                    definition.id.as_str() == id
                        && matches!(
                            definition.rule,
                            SchedulerRule::SingleBranch { .. }
                                | SchedulerRule::AnyBranch { .. }
                                | SchedulerRule::ChangeFilter { .. }
                        )
                });
                if !is_ref_scheduler {
                    return Err(format!(
                        "poller for `{}` names `{id}`, which is not a configured ref scheduler",
                        target.repository
                    ));
                }
            }
        }
        self.validate_work_targets()?;
        Ok(())
    }

    fn validate_work_targets(&self) -> Result<(), String> {
        if self.work_targets.len() > MAX_WORK_TARGETS {
            return Err(format!(
                "at most {MAX_WORK_TARGETS} work targets may be configured"
            ));
        }
        let mut targeted = std::collections::BTreeSet::new();
        for target in &self.work_targets {
            target.validate()?;
            if !self
                .schedulers
                .iter()
                .any(|definition| definition.id.as_str() == target.scheduler)
            {
                return Err(format!(
                    "work target names `{}`, which is not a configured scheduler",
                    target.scheduler
                ));
            }
            if !targeted.insert(target.scheduler.as_str()) {
                return Err(format!(
                    "work target for `{}` is declared twice",
                    target.scheduler
                ));
            }
        }
        for definition in &self.schedulers {
            let names_no_repository = matches!(
                definition.rule,
                SchedulerRule::Periodic { .. }
                    | SchedulerRule::Nightly { .. }
                    | SchedulerRule::Force { .. }
                    | SchedulerRule::Dependent { .. }
            );
            if names_no_repository && !targeted.contains(definition.id.as_str()) {
                return Err(format!(
                    "scheduler `{}` carries no repository, so it needs a `work_targets` entry",
                    definition.id.as_str()
                ));
            }
        }
        Ok(())
    }
}
